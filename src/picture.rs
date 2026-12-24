use std::io::Cursor;
use std::num::NonZeroU32;

use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::codecs::png::{PngDecoder, PngEncoder};
use image::codecs::tiff::{TiffDecoder, TiffEncoder};
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::metadata::LoopCount;
use image::{
    AnimationDecoder, DynamicImage, ImageBuffer, ImageDecoder, ImageEncoder, ImageFormat,
    ImageReader, Luma, Pixel, Rgb, RgbImage, Rgba, RgbaImage,
};
use turbojpeg::{Compressor, PixelFormat, Subsamp};

use crate::convert::{Error, Format, Quality};
use crate::{avif, exif, jpeg};

const WEBP_MAX_SIDE: u32 = 16383;
const ICO_MAX_SIDE: u32 = 256;
/// From 1, the slowest and most accurate, to 30.
const GIF_SPEED: i32 = 10;
/// A damaged header can claim any size, and a failed allocation ends the whole program.
const MAX_DECODED_BYTES: u64 = 2 << 30;

pub fn is_animated(data: &[u8], format: ImageFormat) -> Result<bool, Error> {
    let data = Cursor::new(data);
    Ok(match format {
        ImageFormat::WebP => WebPDecoder::new(data)?.has_animation(),
        ImageFormat::Png => PngDecoder::new(data)?.is_apng()?,
        ImageFormat::Gif => check_size(GifDecoder::new(data)?)?
            .into_frames()
            .nth(1)
            .is_some_and(|frame| frame.is_ok()),
        _ => false,
    })
}

pub fn animation_to_gif(data: &[u8], format: ImageFormat) -> Result<Vec<u8>, Error> {
    let data = Cursor::new(data);
    match format {
        ImageFormat::WebP => encode_animation(check_size(WebPDecoder::new(data)?)?),
        ImageFormat::Png => encode_animation(check_size(PngDecoder::new(data)?)?.apng()?),
        _ => Err("animation not supported".into()),
    }
}

fn check_size<D: ImageDecoder>(decoder: D) -> Result<D, Error> {
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        return Err("too large or damaged".into());
    }
    Ok(decoder)
}

fn encode_animation<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut encoder = GifEncoder::new_with_speed(&mut out, GIF_SPEED);
    match decoder.loop_count() {
        LoopCount::Infinite => encoder.set_repeat(Repeat::Infinite)?,
        // GIF stores the repeats after the first play, and plays once without the setting.
        LoopCount::Finite(NonZeroU32::MIN) => {}
        LoopCount::Finite(plays) => {
            let repeats = u16::try_from(plays.get() - 1).unwrap_or(u16::MAX);
            encoder.set_repeat(Repeat::Finite(repeats))?;
        }
    }
    encoder.try_encode_frames(decoder.into_frames())?;
    drop(encoder);
    Ok(out)
}

pub struct Picture {
    pub pixels: DynamicImage,
    pub icc: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
}

impl Picture {
    pub fn decode(data: &[u8], format: ImageFormat) -> Result<Self, Error> {
        let (mut pixels, orientation, icc, exif) = if format == ImageFormat::Avif {
            let properties = avif::properties(data);
            let pixels = decode_avif(data)?;
            (pixels, properties.orientation, properties.icc, None)
        } else {
            let reader = ImageReader::with_format(Cursor::new(data), format);
            let mut decoder = check_size(reader.into_decoder()?)?;
            let exif = decoder.exif_metadata()?.and_then(|raw| exif::clean(&raw));
            let orientation = decoder.orientation()?;
            let icc = if format == ImageFormat::Tiff {
                // ImageReader's limits drop the profile of small TIFFs.
                TiffDecoder::new(Cursor::new(data))?.icc_profile()?
            } else {
                decoder.icc_profile()?
            };
            let pixels = if format == ImageFormat::WebP {
                decode_webp(data)?
            } else {
                DynamicImage::from_decoder(decoder)?
            };
            (pixels, orientation, icc, exif)
        };
        pixels.apply_orientation(orientation);
        // Only TIFF stores float pixels, no other encoder here takes them.
        pixels = match pixels {
            DynamicImage::ImageRgb32F(_) => pixels.into_rgb16().into(),
            DynamicImage::ImageRgba32F(_) => pixels.into_rgba16().into(),
            pixels => pixels,
        };
        let icc = icc.filter(|profile| pixels.color().has_color() && is_rgb_profile(profile));
        Ok(Self { pixels, icc, exif })
    }

    pub fn encode(mut self, target: Format, quality: Quality) -> Result<Vec<u8>, Error> {
        let mut out = Cursor::new(Vec::new());
        match target {
            Format::Jpg => {
                let encoded = encode_jpg(flatten(self.pixels), quality)?;
                return Ok(jpeg::add_metadata(
                    &encoded,
                    self.exif.as_deref(),
                    self.icc.as_deref(),
                ));
            }
            Format::Webp => return self.encode_webp(quality),
            Format::Png => {
                let mut encoder = PngEncoder::new(&mut out);
                if let Some(exif) = self.exif.take() {
                    encoder.set_exif_metadata(exif)?;
                }
                self.write(encoder)?
            }
            Format::Tiff => {
                // The TIFF encoder has no gray with alpha.
                self.pixels = match self.pixels {
                    DynamicImage::ImageLumaA8(_) => self.pixels.into_rgba8().into(),
                    DynamicImage::ImageLumaA16(_) => self.pixels.into_rgba16().into(),
                    pixels => pixels,
                };
                self.write(TiffEncoder::new(&mut out))?
            }
            Format::Gif => {
                let rgba = DynamicImage::from(self.pixels.into_rgba8());
                rgba.write_with_encoder(GifEncoder::new_with_speed(&mut out, GIF_SPEED))?
            }
            Format::Bmp => {
                DynamicImage::from(flatten(self.pixels)).write_to(&mut out, ImageFormat::Bmp)?
            }
            Format::Ico => {
                // Icon readers only accept embedded PNGs in RGBA.
                let icon = DynamicImage::from(fit_icon(self.pixels).into_rgba8());
                icon.write_to(&mut out, ImageFormat::Ico)?
            }
        }
        Ok(out.into_inner())
    }

    fn write(self, mut encoder: impl ImageEncoder) -> Result<(), Error> {
        if let Some(icc) = self.icc {
            encoder.set_icc_profile(icc)?;
        }
        Ok(self.pixels.write_with_encoder(encoder)?)
    }

    fn encode_webp(self, quality: Quality) -> Result<Vec<u8>, Error> {
        let (width, height) = (self.pixels.width(), self.pixels.height());
        if width.max(height) > WEBP_MAX_SIDE {
            return Err("too large for WEBP".into());
        }
        let mut config = webp::WebPConfig::new().map_err(|()| "WEBP setup failed")?;
        match quality {
            Quality::Best => {
                // Lossless, where quality and method only trade speed for file size.
                config.lossless = 1;
                config.quality = 20.0;
                config.method = 0;
            }
            Quality::High => {
                config.quality = 90.0;
                // Twice as fast as method 4, for 0.3 dB less detail and 14% larger files.
                config.method = 1;
            }
            Quality::Small => config.quality = 75.0,
        }
        let encoded = if self.pixels.color().has_alpha() {
            let rgba = self.pixels.into_rgba8();
            webp::Encoder::from_rgba(&rgba, width, height).encode_advanced(&config)
        } else {
            let rgb = self.pixels.into_rgb8();
            webp::Encoder::from_rgb(&rgb, width, height).encode_advanced(&config)
        }
        .map_err(|error| format!("{error:?}"))?;
        if self.icc.is_none() && self.exif.is_none() {
            return Ok(encoded.to_vec());
        }
        Ok(add_webp_metadata(
            &encoded,
            (width, height),
            self.icc.as_deref(),
            self.exif.as_deref(),
        ))
    }
}

/// Reports whether a profile fits decoded pixels. CMYK images are decoded to RGB, so theirs doesn't.
pub fn is_rgb_profile(profile: &[u8]) -> bool {
    profile.get(16..20) == Some(b"RGB ")
}

fn decode_webp(data: &[u8]) -> Result<DynamicImage, Error> {
    let features = webp::BitstreamFeatures::new(data).ok_or("damaged WEBP")?;
    let (width, height) = (features.width(), features.height());
    let (decode_into, channels): (unsafe extern "C" fn(_, _, _, _, _) -> _, usize) =
        if features.has_alpha() {
            (libwebp_sys::WebPDecodeRGBAInto, 4)
        } else {
            (libwebp_sys::WebPDecodeRGBInto, 3)
        };
    let stride = width as usize * channels;
    let mut pixels = vec![0; stride * height as usize];
    // SAFETY: the pointers and lengths describe live slices, and libwebp checks that rows of
    // `stride` bytes fit the output before writing.
    let decoded = unsafe {
        decode_into(
            data.as_ptr(),
            data.len(),
            pixels.as_mut_ptr(),
            pixels.len(),
            stride as i32,
        )
    };
    if decoded.is_null() {
        return Err("damaged WEBP".into());
    }
    let image = if channels == 4 {
        RgbaImage::from_raw(width, height, pixels).map(DynamicImage::from)
    } else {
        RgbImage::from_raw(width, height, pixels).map(DynamicImage::from)
    };
    Ok(image.expect("the buffer holds width * height pixels"))
}

fn decode_avif(data: &[u8]) -> Result<DynamicImage, Error> {
    use avif_decode::Image;
    Ok(match avif_decode::Decoder::from_avif(data)?.to_image()? {
        Image::Rgb8(image) => {
            let pixels = image.pixels().map(|p| Rgb([p.r, p.g, p.b]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
        Image::Rgb16(image) => {
            let pixels = image.pixels().map(|p| Rgb([p.r, p.g, p.b]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
        Image::Rgba8(image) => {
            let pixels = image.pixels().map(|p| Rgba([p.r, p.g, p.b, p.a]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
        Image::Rgba16(image) => {
            let pixels = image.pixels().map(|p| Rgba([p.r, p.g, p.b, p.a]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
        Image::Gray8(image) => {
            let pixels = image.pixels().map(|p| Luma([p.value()]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
        Image::Gray16(image) => {
            let pixels = image.pixels().map(|p| Luma([p.value()]));
            collect_pixels(image.width(), image.height(), pixels).into()
        }
    })
}

fn collect_pixels<P: Pixel>(
    width: usize,
    height: usize,
    pixels: impl Iterator<Item = P>,
) -> ImageBuffer<P, Vec<P::Subpixel>> {
    let mut data = Vec::with_capacity(width * height * usize::from(P::CHANNEL_COUNT));
    for pixel in pixels {
        data.extend_from_slice(pixel.channels());
    }
    ImageBuffer::from_raw(width as u32, height as u32, data).expect("one pixel per position")
}

pub fn encode_jpg(rgb: RgbImage, quality: Quality) -> Result<Vec<u8>, Error> {
    let (width, height) = (rgb.width() as usize, rgb.height() as usize);
    if width.max(height) > usize::from(u16::MAX) {
        return Err("too large for JPG".into());
    }
    let (level, subsampling) = match quality {
        Quality::Best => (98, Subsamp::None),
        Quality::High => (92, Subsamp::None),
        Quality::Small => (80, Subsamp::Sub2x2),
    };
    let mut compressor = Compressor::new()?;
    compressor.set_quality(level)?;
    compressor.set_subsamp(subsampling)?;
    Ok(compressor.compress_to_vec(turbojpeg::Image {
        pixels: rgb.as_raw().as_slice(),
        width,
        pitch: width * 3,
        height,
        format: PixelFormat::RGB,
    })?)
}

/// Puts transparent images on white.
pub fn flatten(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let rgba = image.into_rgba8();
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (out, pixel) in rgb.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, alpha] = pixel.0.map(u32::from);
        out.0 = [r, g, b].map(|channel| ((channel * alpha + 255 * (255 - alpha)) / 255) as u8);
    }
    rgb
}

fn fit_icon(image: DynamicImage) -> DynamicImage {
    if image.width().max(image.height()) <= ICO_MAX_SIDE {
        return image;
    }
    image.resize(ICO_MAX_SIDE, ICO_MAX_SIDE, FilterType::Lanczos3)
}

/// Rebuilds the file with an extended header, since libwebp's encoder writes no metadata.
/// Layout: https://developers.google.com/speed/webp/docs/riff_container
fn add_webp_metadata(
    webp: &[u8],
    (width, height): (u32, u32),
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Vec<u8> {
    const ICC_FLAG: u8 = 0x20;
    const EXIF_FLAG: u8 = 0x08;
    let (mut flags, image_chunks) = if &webp[12..16] == b"VP8X" {
        (webp[20], &webp[30..])
    } else {
        (0, &webp[12..])
    };
    flags |= if icc.is_some() { ICC_FLAG } else { 0 };
    flags |= if exif.is_some() { EXIF_FLAG } else { 0 };

    let mut header = vec![flags, 0, 0, 0];
    header.extend(&(width - 1).to_le_bytes()[..3]);
    header.extend(&(height - 1).to_le_bytes()[..3]);

    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    push_chunk(&mut out, b"VP8X", &header);
    if let Some(icc) = icc {
        push_chunk(&mut out, b"ICCP", icc);
    }
    out.extend(image_chunks);
    if let Some(exif) = exif {
        push_chunk(&mut out, b"EXIF", exif);
    }
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out
}

fn push_chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend(name);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}
