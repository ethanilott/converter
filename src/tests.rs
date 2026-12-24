use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use image::codecs::gif::{GifDecoder, GifEncoder};
use image::metadata::{LoopCount, Orientation};
use image::{
    AnimationDecoder, Delay, DynamicImage, Frame, ImageBuffer, ImageFormat, Luma, LumaA, Rgb,
    RgbImage, Rgba, RgbaImage,
};

use crate::convert::{self, Error, Failure, Format, OUTPUT_DIR, Output, Quality, Scan};
use crate::picture::{self, Picture};
use crate::{exif, jpeg};

const CAMERA_JPG: &[u8] = include_bytes!("../tests/data/camera.jpg");

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("converter-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn photo(width: u32, height: u32) -> DynamicImage {
    RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 90])
    })
    .into()
}

fn picture(pixels: DynamicImage) -> Picture {
    Picture {
        pixels,
        icc: None,
        exif: None,
    }
}

fn encoded(pixels: DynamicImage, format: Format) -> Vec<u8> {
    picture(pixels).encode(format, Quality::Best).unwrap()
}

fn decoded(data: &[u8]) -> Picture {
    Picture::decode(data, convert::detect(data).unwrap()).unwrap()
}

fn convert_best(source: &Path, target: Format) -> Result<PathBuf, Error> {
    convert::convert(source, target, Quality::Best)
}

fn icc(space: &[u8; 4], len: usize) -> Vec<u8> {
    let mut profile = vec![7; len];
    profile[16..20].copy_from_slice(space);
    profile
}

fn mean_difference(a: &DynamicImage, b: &DynamicImage) -> f64 {
    let (a, b) = (a.to_rgb8(), b.to_rgb8());
    assert_eq!(a.dimensions(), b.dimensions());
    let total: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(a, b)| a.abs_diff(*b) as u64)
        .sum();
    total as f64 / a.len() as f64
}

fn animated_gif() -> Vec<u8> {
    let frames = [0u8, 255].map(|shade| RgbaImage::from_pixel(8, 8, Rgba([shade, 0, 0, 255])));
    let mut gif = Vec::new();
    GifEncoder::new(&mut gif)
        .encode_frames(
            frames.map(|frame| Frame::from_parts(frame, 0, 0, Delay::from_numer_denom_ms(100, 1))),
        )
        .unwrap();
    gif
}

fn noisy_photo(width: u32, height: u32) -> DynamicImage {
    let mut image = photo(width, height).to_rgb8();
    let mut state = 7u32;
    for value in image.iter_mut() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *value = value.saturating_add((state >> 28) as u8);
    }
    image.into()
}

fn run(
    files: &[PathBuf],
    output: Output,
    quality: Quality,
) -> (Option<PathBuf>, usize, Vec<Failure>) {
    let results = Mutex::new((0, Vec::new()));
    let report = |result| {
        let mut results = results.lock().unwrap();
        match result {
            Ok(()) => results.0 += 1,
            Err(failure) => results.1.push(failure),
        }
    };
    let stop = AtomicBool::new(false);
    let saved = convert::convert_all(files, output, quality, &stop, &report)
        .unwrap_or_else(|failure| panic!("{}", failure.reason));
    let (converted, failures) = results.into_inner().unwrap();
    (saved, converted, failures)
}

#[test]
fn converts_between_every_pair_of_formats() {
    let dir = TempDir::new();
    let original = photo(120, 80);
    for from in Format::ALL {
        let source = dir.write(from.label(), &encoded(original.clone(), from));
        for to in Format::ALL {
            let output = convert_best(&source, to).unwrap();
            let data = fs::read(&output).unwrap();
            assert_eq!(
                convert::detect(&data),
                Some(to.image_format()),
                "{from:?} to {to:?}"
            );
            let result = decoded(&data).pixels;
            let difference = mean_difference(&original, &result);
            assert!(
                difference < 8.0,
                "{from:?} to {to:?} differs by {difference}"
            );
        }
    }
}

#[test]
fn encodes_every_pixel_type() {
    let images: [DynamicImage; 7] = [
        ImageBuffer::from_pixel(9, 7, Luma([200u8])).into(),
        ImageBuffer::from_pixel(9, 7, LumaA([200u8, 255])).into(),
        ImageBuffer::from_pixel(9, 7, Rgba([200u8, 200, 200, 255])).into(),
        ImageBuffer::from_pixel(9, 7, Luma([200u16 * 257])).into(),
        ImageBuffer::from_pixel(9, 7, LumaA([200u16 * 257, u16::MAX])).into(),
        ImageBuffer::from_pixel(9, 7, Rgb([200u16 * 257; 3])).into(),
        ImageBuffer::from_pixel(9, 7, Rgba([200u16 * 257, 200 * 257, 200 * 257, u16::MAX])).into(),
    ];
    for image in images {
        for format in Format::ALL {
            let color = image.color();
            let data = picture(image.clone())
                .encode(format, Quality::Best)
                .unwrap_or_else(|error| panic!("{color:?} to {format:?}: {error}"));
            let result = decoded(&data).pixels;
            let difference = mean_difference(&image, &result);
            assert!(
                difference < 4.0,
                "{color:?} to {format:?} differs by {difference}"
            );
        }
    }
}

#[test]
fn converts_float_tiffs() {
    let gray = 200f32 / 255.0;
    let images: [DynamicImage; 2] = [
        ImageBuffer::from_pixel(9, 7, Rgb([gray; 3])).into(),
        ImageBuffer::from_pixel(9, 7, Rgba([gray, gray, gray, 1.0])).into(),
    ];
    for image in images {
        let tiff = encoded(image.clone(), Format::Tiff);
        for format in Format::ALL {
            let source = decoded(&tiff);
            let data = source.encode(format, Quality::Best).unwrap();
            let result = decoded(&data).pixels;
            assert!(mean_difference(&image, &result) < 4.0, "{format:?}");
        }
    }
}

#[test]
fn detects_the_real_format_of_misnamed_files() {
    let dir = TempDir::new();
    let source = dir.write("photo.jpg", &encoded(photo(20, 20), Format::Webp));
    let output = convert_best(&source, Format::Jpg).unwrap();
    assert_eq!(output, dir.0.join("converted").join("photo.jpg"));
    assert_eq!(
        convert::detect(&fs::read(output).unwrap()),
        Some(ImageFormat::Jpeg)
    );
}

#[test]
fn copies_files_already_in_the_target_format() {
    let dir = TempDir::new();
    let data = encoded(photo(20, 20), Format::Jpg);
    let source = dir.write("photo.jpg", &data);
    let output = convert_best(&source, Format::Jpg).unwrap();
    assert_eq!(fs::read(output).unwrap(), data);
}

#[test]
fn keeps_originals_and_never_overwrites() {
    let dir = TempDir::new();
    let webp = encoded(photo(20, 20), Format::Webp);
    let first = dir.write("a.webp", &webp);
    let second = dir.write("a.png", &encoded(photo(30, 30), Format::Png));
    let first_output = convert_best(&first, Format::Jpg).unwrap();
    let first_data = fs::read(&first_output).unwrap();
    let second_output = convert_best(&second, Format::Jpg).unwrap();
    assert_eq!(first_output.file_name().unwrap(), "a.jpg");
    assert_eq!(second_output.file_name().unwrap(), "a (1).jpg");
    assert_eq!(fs::read(&first_output).unwrap(), first_data);
    assert_eq!(fs::read(&first).unwrap(), webp);
}

#[test]
fn transparency_becomes_white_in_jpg_and_bmp_and_survives_elsewhere() {
    let clear: DynamicImage = RgbaImage::from_pixel(16, 16, Rgba([10, 20, 30, 0])).into();
    for format in [Format::Jpg, Format::Bmp] {
        let result = decoded(&encoded(clear.clone(), format));
        assert_eq!(result.pixels.to_rgb8().get_pixel(8, 8).0, [255; 3]);
    }
    for format in [
        Format::Png,
        Format::Webp,
        Format::Gif,
        Format::Tiff,
        Format::Ico,
    ] {
        let result = decoded(&encoded(clear.clone(), format));
        assert_eq!(
            result.pixels.to_rgba8().get_pixel(8, 8).0[3],
            0,
            "{format:?}"
        );
    }
    let half: DynamicImage = RgbaImage::from_pixel(1, 1, Rgba([0, 100, 255, 128])).into();
    assert_eq!(picture::flatten(half).get_pixel(0, 0).0, [127, 177, 255]);
}

#[test]
fn turns_animations_into_gifs() {
    let webp = include_bytes!("../tests/data/animated.webp").as_slice();
    let png = include_bytes!("../tests/data/animated.png").as_slice();
    for (data, plays_forever) in [(webp, true), (png, false)] {
        let gif = convert::encode(data, Format::Gif, Quality::Best).unwrap();
        let decoder = GifDecoder::new(Cursor::new(gif)).unwrap();
        match decoder.loop_count() {
            LoopCount::Infinite => assert!(plays_forever),
            // Two plays are stored as one repeat.
            LoopCount::Finite(repeats) => assert_eq!((plays_forever, repeats.get()), (false, 1)),
        }
        let frames = decoder.into_frames().collect_frames().unwrap();
        let delays: Vec<u32> = frames
            .iter()
            .map(|frame| frame.delay().numer_denom_ms().0)
            .collect();
        assert_eq!(delays, [100, 200, 300]);
        for (index, frame) in frames.iter().enumerate() {
            for column in 0..3 {
                let pixel = frame.buffer().get_pixel(column * 8 + 4, 12);
                let expected = if column as usize == index { 255 } else { 0 };
                assert_eq!(pixel.0[3], expected, "frame {index} column {column}");
            }
        }
    }
}

#[test]
fn skips_animations_for_other_formats() {
    let dir = TempDir::new();
    let webp = include_bytes!("../tests/data/animated.webp").as_slice();
    for (name, data) in [("a.gif", animated_gif().as_slice()), ("a.webp", webp)] {
        let source = dir.write(name, data);
        let error = convert_best(&source, Format::Png).unwrap_err();
        assert_eq!(error.to_string(), "animated, only converts to GIF");
    }
    assert!(!dir.0.join(OUTPUT_DIR).exists());
}

#[test]
fn copies_animations_already_in_the_target_format() {
    let webp = include_bytes!("../tests/data/animated.webp").as_slice();
    let gif = animated_gif();
    for quality in Quality::ALL {
        assert_eq!(convert::encode(webp, Format::Webp, quality).unwrap(), webp);
        assert_eq!(convert::encode(&gif, Format::Gif, quality).unwrap(), gif);
    }
}

#[test]
fn reads_avif_with_rotation_profile_and_transparency() {
    let upright = decoded(include_bytes!("../tests/data/orientation-1.avif"));
    assert_eq!(upright.pixels.to_rgb8().dimensions(), (32, 16));
    assert!(upright.icc.is_some());
    let red = upright.pixels.to_rgb8().get_pixel(4, 4).0;
    assert!(red[0] > 200 && red[1] < 60 && red[2] < 60, "{red:?}");

    let clear = decoded(include_bytes!("../tests/data/transparent.avif"));
    assert_eq!(clear.pixels.to_rgba8().get_pixel(8, 8).0[3], 0);

    let turned: [&[u8]; 7] = [
        include_bytes!("../tests/data/orientation-2.avif"),
        include_bytes!("../tests/data/orientation-3.avif"),
        include_bytes!("../tests/data/orientation-4.avif"),
        include_bytes!("../tests/data/orientation-5.avif"),
        include_bytes!("../tests/data/orientation-6.avif"),
        include_bytes!("../tests/data/orientation-7.avif"),
        include_bytes!("../tests/data/orientation-8.avif"),
    ];
    for (number, data) in (2..).zip(turned) {
        let mut expected = upright.pixels.clone();
        expected.apply_orientation(Orientation::from_exif(number).unwrap());
        let difference = mean_difference(&expected, &decoded(data).pixels);
        assert!(
            difference < 6.0,
            "orientation {number} differs by {difference}"
        );
    }
}

#[test]
fn applies_photo_rotation() {
    let pixels = decoded(CAMERA_JPG).pixels.to_rgb8();
    assert_eq!(pixels.dimensions(), (16, 32));
    // The stored top left corner is red, and a quarter turn clockwise moves it to the top right.
    let red = pixels.get_pixel(12, 4).0;
    assert!(red[0] > 180 && red[1] < 90 && red[2] < 90, "{red:?}");
}

#[test]
fn keeps_camera_info_without_location() {
    let contains = |data: &[u8], text: &str| {
        data.windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    assert!(contains(CAMERA_JPG, "SECRETMAKERNOTE"));
    for format in [Format::Png, Format::Webp] {
        let data = convert::encode(CAMERA_JPG, format, Quality::High).unwrap();
        let back = convert::encode(&data, Format::Jpg, Quality::High).unwrap();
        for data in [data, back] {
            let picture = decoded(&data);
            assert_eq!(picture.pixels.width(), 16, "rotated twice");
            let exif = picture.exif.unwrap();
            for kept in ["TestMaker", "Camera 1", "2025:07:01 12:29:58", "Lens 24mm"] {
                assert!(contains(&exif, kept), "{kept} missing");
            }
            assert!(!contains(&data, "SECRETMAKERNOTE"));
            // Tag 0x8825 points to the location block.
            assert!(
                !exif
                    .windows(2)
                    .any(|bytes| bytes == [0x25, 0x88] || bytes == [0x88, 0x25])
            );
            assert_eq!(exif::clean(&exif).as_ref(), Some(&exif));
        }
    }
}

#[test]
fn damaged_photo_info_is_dropped() {
    let raw = decoded(CAMERA_JPG).exif.unwrap();
    for len in 0..raw.len() {
        let _ = exif::clean(&raw[..len]);
    }
    assert!(exif::clean(b"").is_none());
    assert!(exif::clean(b"II*\0\xFF\xFF\xFF\xFF").is_none());
}

#[test]
fn repeated_photo_fields_are_kept_once() {
    let mut raw = b"II*\0\x08\0\0\0".to_vec();
    raw.extend(1000u16.to_le_bytes());
    for _ in 0..1000 {
        // Camera maker, 1000 characters stored at offset 8.
        raw.extend([0x0F, 0x01, 2, 0]);
        raw.extend(1000u32.to_le_bytes());
        raw.extend(8u32.to_le_bytes());
    }
    raw.extend([0; 4]);
    assert_eq!(
        exif::clean(&raw).unwrap().len(),
        8 + 2 + 2 * 12 + 4 + 1000 + 2 + 4
    );
}

#[test]
fn keeps_rgb_color_profiles() {
    let transparent: DynamicImage = photo(20, 10).to_rgba8().into();
    // Odd and even lengths because WEBP pads chunks to even sizes, and one too long for a
    // single JPG segment.
    for len in [501, 502, 70_000] {
        for pixels in [photo(20, 10), transparent.clone()] {
            for format in [Format::Jpg, Format::Png, Format::Webp, Format::Tiff] {
                let profile = icc(b"RGB ", len);
                let mut source = picture(pixels.clone());
                source.icc = Some(profile.clone());
                let result = decoded(&source.encode(format, Quality::High).unwrap());
                assert!(result.icc == Some(profile), "{format:?} {len}");
                assert!(mean_difference(&pixels, &result.pixels) < 8.0, "{format:?}");
            }
        }
    }
}

#[test]
fn drops_color_profiles_that_do_not_match_rgb_pixels() {
    let mut source = picture(photo(20, 10));
    source.icc = Some(icc(b"CMYK", 500));
    let png = source.encode(Format::Png, Quality::Best).unwrap();
    assert_eq!(decoded(&png).icc, None);
}

#[test]
fn quality_levels_trade_size_for_detail() {
    let original = noisy_photo(256, 256);
    let png = encoded(original.clone(), Format::Png);
    for format in [Format::Jpg, Format::Webp] {
        let results = Quality::ALL.map(|quality| {
            let data = convert::encode(&png, format, quality).unwrap();
            (
                data.len(),
                mean_difference(&original, &decoded(&data).pixels),
            )
        });
        let [best, high, small] = results;
        assert!(
            best.0 > high.0 && high.0 > small.0,
            "{format:?} {results:?}"
        );
        assert!(
            best.1 < high.1 && high.1 < small.1,
            "{format:?} {results:?}"
        );
    }
    let webp = convert::encode(&png, Format::Webp, Quality::Best).unwrap();
    assert_eq!(decoded(&webp).pixels.to_rgb8(), original.to_rgb8());
}

#[test]
fn small_quality_shrinks_files_already_in_the_format() {
    let large = encoded(noisy_photo(256, 256), Format::Jpg);
    let small = convert::encode(&large, Format::Jpg, Quality::Small).unwrap();
    assert!(small.len() < large.len());
    let again = convert::encode(&small, Format::Jpg, Quality::Small).unwrap();
    assert!(again.len() <= small.len());
    assert_eq!(
        convert::encode(&large, Format::Jpg, Quality::High).unwrap(),
        large
    );
}

#[test]
fn combines_images_into_a_pdf() {
    let dir = TempDir::new();
    let files = [
        dir.write("trip/page 10.webp", &encoded(photo(30, 20), Format::Webp)),
        dir.write("trip/page 2.jpg", CAMERA_JPG),
        dir.write("trip/page 3.png", b"\x89PNG\r\n\x1a\nbroken"),
        dir.write("trip/animated.gif", &animated_gif()),
    ];
    for quality in Quality::ALL {
        let (saved, converted, failures) = run(&files, Output::Pdf, quality);
        let saved = saved.unwrap();
        assert!(saved.starts_with(dir.0.join("trip/converted")));
        assert_eq!((converted, failures.len()), (2, 2));
        let pdf = fs::read(&saved).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 2"));
        assert!(!text.contains("SECRETMAKERNOTE"));
        let (first, second) = (text.find("/Rotate 90"), text.find("/Rotate 0"));
        assert!(first < second, "wrong page order");
        assert_eq!(text.contains("/FlateDecode"), quality == Quality::Best);

        let table = pdf
            .windows(5)
            .rposition(|window| window == b"xref\n")
            .unwrap();
        let entries = str::from_utf8(&pdf[table..]).unwrap().lines().skip(3);
        let offsets: Vec<usize> = entries
            .map_while(|line| line.strip_suffix(" 00000 n "))
            .map(|offset| offset.parse().unwrap())
            .collect();
        for (id, offset) in (1..).zip(&offsets) {
            assert!(pdf[*offset..].starts_with(format!("{id} 0 obj").as_bytes()));
        }
        assert!(text.contains(&format!("/Size {}", offsets.len() + 1)));
    }
}

#[test]
fn batches_return_a_file_from_the_topmost_folder() {
    let dir = TempDir::new();
    let png = encoded(photo(8, 8), Format::Png);
    let files = ["a/b/1.png", "a/2.png", "a/3.png", "a/c/4.png"].map(|name| dir.write(name, &png));
    let (saved, converted, _) = run(&files, Output::Image(Format::Jpg), Quality::Best);
    assert_eq!(
        (saved, converted),
        (Some(dir.0.join("a/converted/2.jpg")), 4)
    );
}

#[test]
fn pdf_without_usable_images_leaves_no_file() {
    let dir = TempDir::new();
    let files = [dir.write("a.gif", &animated_gif())];
    let (saved, converted, failures) = run(&files, Output::Pdf, Quality::Best);
    assert_eq!((saved, converted, failures.len()), (None, 0, 1));
    assert_eq!(fs::read_dir(dir.0.join(OUTPUT_DIR)).unwrap().count(), 0);
}

#[test]
fn stopping_ends_the_batch_early() {
    let dir = TempDir::new();
    let png = encoded(photo(8, 8), Format::Png);
    let files: Vec<PathBuf> = (0..200)
        .map(|index| dir.write(&format!("{index}.png"), &png))
        .collect();
    for output in [Output::Image(Format::Jpg), Output::Pdf] {
        let stop = AtomicBool::new(false);
        let count = AtomicUsize::new(0);
        let report = |_| {
            count.fetch_add(1, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
        };
        let saved = convert::convert_all(&files, output, Quality::Best, &stop, &report);
        let saved = saved.unwrap_or_else(|failure| panic!("{}", failure.reason));
        assert_eq!(saved.is_some(), output != Output::Pdf);
        assert!(count.load(Ordering::Relaxed) < 200);
    }
}

#[test]
fn orders_numbers_in_names_by_value() {
    let mut names = ["b1", "a10", "a2", "A1", "a02b", "a"].map(Path::new);
    names.sort_by(|a, b| convert::natural_order(a, b));
    assert_eq!(names, ["a", "A1", "a2", "a02b", "a10", "b1"].map(Path::new));
}

#[test]
fn stripping_jpg_metadata_keeps_the_picture() {
    let stripped = jpeg::strip_metadata(CAMERA_JPG).unwrap();
    assert!(stripped.len() < CAMERA_JPG.len());
    let mut upright = decoded(&stripped);
    assert!(upright.exif.is_none() && upright.icc.is_none());
    upright.pixels = upright.pixels.rotate90();
    assert_eq!(upright.pixels, decoded(CAMERA_JPG).pixels);
    for len in 0..200 {
        assert!(jpeg::strip_metadata(&stripped[..len]).is_err());
    }
}

#[test]
fn shrinks_large_images_to_fit_icons() {
    let result = decoded(&encoded(photo(1000, 500), Format::Ico));
    assert_eq!((result.pixels.width(), result.pixels.height()), (256, 128));
}

#[test]
fn rejects_images_too_large_for_the_format() {
    let wide = photo(16384, 1);
    assert!(picture(wide).encode(Format::Webp, Quality::Best).is_err());
    let wider = photo(65536, 1);
    assert!(picture(wider).encode(Format::Jpg, Quality::Best).is_err());
}

#[test]
fn damaged_files_fail_without_leaving_output() {
    let dir = TempDir::new();
    for format in Format::ALL {
        let data = encoded(photo(64, 64), format);
        let target = if format == Format::Png {
            Format::Bmp
        } else {
            Format::Png
        };
        // JPG headers are longer, and a cut inside the picture still shows its first rows.
        let len = if format == Format::Jpg {
            200
        } else {
            data.len() / 3
        };
        let source = dir.write(format.label(), &data[..len]);
        assert!(convert_best(&source, target).is_err(), "{format:?}");
    }
    assert!(!dir.0.join(OUTPUT_DIR).exists());
}

#[test]
fn rejects_impossible_sizes_without_allocating() {
    let mut tiff = encoded(photo(8, 8), Format::Tiff);
    // The directory entry that stores the width as one 32-bit number.
    let width = [0, 1, 4, 0, 1, 0, 0, 0];
    let entry = tiff.windows(8).position(|window| window == width).unwrap();
    tiff[entry + 8..entry + 12].copy_from_slice(&2_000_000_000u32.to_le_bytes());
    let error = convert::encode(&tiff, Format::Png, Quality::Best).unwrap_err();
    assert_eq!(error.to_string(), "too large or damaged");
}

#[test]
fn corrupt_bytes_never_panic() {
    let mut state = 1u32;
    let mut random = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % limit
    };
    let mut samples = Format::ALL
        .map(|format| encoded(photo(48, 48), format))
        .to_vec();
    samples.push(CAMERA_JPG.to_vec());
    samples.push(include_bytes!("../tests/data/transparent.avif").to_vec());
    samples.push(include_bytes!("../tests/data/animated.webp").to_vec());
    for data in samples {
        let format = convert::detect(&data).unwrap();
        for _ in 0..400 {
            let mut damaged = data.clone();
            for _ in 0..1 + random(6) {
                let index = random(damaged.len());
                damaged[index] = random(256) as u8;
            }
            let _ = picture::is_animated(&damaged, format);
            let _ = jpeg::strip_metadata(&damaged);
            let _ = Picture::decode(&damaged, format);
        }
    }
}

#[test]
fn scan_finds_images_in_nested_folders() {
    let dir = TempDir::new();
    let png = encoded(photo(8, 8), Format::Png);
    let expected = [
        dir.write("one.png", &png),
        dir.write("sub/deep/two.webp", &png),
        dir.write("sub/no extension", &png),
    ];
    dir.write("notes.txt", b"hello");
    dir.write("empty.png", b"");
    dir.write("sub/converted/old.png", &png);

    let mut scan = Scan::new(std::slice::from_ref(&dir.0));
    scan.images.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(scan.images, expected);
    assert!(scan.failures.is_empty());
}

#[test]
fn scan_reports_dropped_files_that_are_not_images() {
    let dir = TempDir::new();
    let text = dir.write("notes.txt", b"hello");
    let scan = Scan::new(&[text.clone(), dir.0.join("missing.png")]);
    assert!(scan.images.is_empty());
    assert_eq!(scan.failures.len(), 2);
    assert_eq!(scan.failures[0].path, text);
}
