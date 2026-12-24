use std::fs::{self, File};
use std::io::{self, BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::png::PngEncoder;
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use rayon::prelude::*;

use crate::convert::{self, Error, Failure, OUTPUT_DIR, Quality};
use crate::jpeg;
use crate::picture::{self, Picture};

/// The long side of an A4 page in points.
const PAGE_LONG_SIDE: f32 = 842.0;
const CATALOG: usize = 1;
const PAGES: usize = 2;

/// Puts all images in one PDF, in the order of their names. Returns None if there is nothing to save.
pub fn combine(
    files: &[PathBuf],
    quality: Quality,
    stop: &AtomicBool,
    report: &(dyn Fn(Result<(), Failure>) + Sync),
) -> Result<Option<PathBuf>, Failure> {
    let mut files = files.to_vec();
    files.sort_by(|a, b| convert::natural_order(a, b));
    let Some(first) = files.first() else {
        return Ok(None);
    };
    let dir = first.with_file_name(OUTPUT_DIR);
    let name = match files.as_slice() {
        [only] => only.file_stem(),
        _ => first.parent().and_then(Path::file_name),
    };
    let name = Path::new(name.unwrap_or("images".as_ref()));

    let (path, file) =
        convert::create_unique(&dir, name, "pdf").map_err(|error| Failure::new(&dir, error))?;
    let written = write_pages(file, &files, quality, stop, report);
    if !matches!(written, Ok(true)) {
        fs::remove_file(&path).map_err(|error| Failure::new(&path, error))?;
    }
    match written {
        Ok(true) => Ok(Some(path)),
        Ok(false) => Ok(None),
        Err(error) => Err(Failure::new(&path, error)),
    }
}

/// Returns false if it was stopped or no image could be used.
fn write_pages(
    file: File,
    files: &[PathBuf],
    quality: Quality,
    stop: &AtomicBool,
    report: &(dyn Fn(Result<(), Failure>) + Sync),
) -> io::Result<bool> {
    let mut document = Document::new(BufWriter::new(file))?;
    // In batches, so memory use doesn't grow with the number of images.
    for batch in files.chunks(rayon::current_num_threads() * 2) {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let pages: Vec<_> = batch
            .par_iter()
            .map(|source| Page::new(source, quality).map_err(|error| Failure::new(source, error)))
            .collect();
        for page in pages {
            report(match page {
                Ok(page) => {
                    document.add(page)?;
                    Ok(())
                }
                Err(failure) => Err(failure),
            });
        }
    }
    if document.pages.is_empty() {
        return Ok(false);
    }
    document.finish()?;
    Ok(true)
}

struct Page {
    width: u32,
    height: u32,
    rotation: u16,
    colors: Colors,
    encoding: Encoding,
    data: Vec<u8>,
}

enum Colors {
    Gray,
    Rgb,
    Profile(Vec<u8>),
}

enum Encoding {
    Jpg,
    /// Rows filtered and compressed the way PNG does it, which PDF readers can decode as is.
    Png,
}

impl Page {
    fn new(source: &Path, quality: Quality) -> Result<Self, Error> {
        let data = fs::read(source)?;
        let format = convert::detect(&data).ok_or("not a supported image")?;
        if picture::is_animated(&data, format)? {
            return Err("animated, only converts to GIF".into());
        }
        let original = match format {
            ImageFormat::Jpeg => Self::from_jpg(&data)?,
            _ => None,
        };
        let original = match original {
            Some(page) if quality != Quality::Small => return Ok(page),
            original => original,
        };
        let picture = Picture::decode(&data, format)?;
        let rgb = picture::flatten(picture.pixels);
        let (width, height) = rgb.dimensions();
        let (encoding, data) = match quality {
            Quality::Best => (Encoding::Png, compress_rows(&rgb)?),
            Quality::High | Quality::Small => (Encoding::Jpg, picture::encode_jpg(rgb, quality)?),
        };
        let page = Self {
            width,
            height,
            rotation: 0,
            colors: picture.icc.map_or(Colors::Rgb, Colors::Profile),
            encoding,
            data,
        };
        Ok(match original {
            Some(original) if original.data.len() <= page.data.len() => original,
            _ => page,
        })
    }

    /// Uses the JPG data unchanged. Returns None if a PDF can't show it directly.
    fn from_jpg(data: &[u8]) -> Result<Option<Self>, Error> {
        let mut decoder =
            ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg).into_decoder()?;
        let rotation = match decoder.orientation()? {
            Orientation::NoTransforms => 0,
            Orientation::Rotate90 => 90,
            Orientation::Rotate180 => 180,
            Orientation::Rotate270 => 270,
            _ => return Ok(None),
        };
        let icc = decoder.icc_profile()?;
        let colors = match (decoder.original_color_type(), icc) {
            (ExtendedColorType::L8, _) => Colors::Gray,
            (ExtendedColorType::Rgb8, Some(icc)) if picture::is_rgb_profile(&icc) => {
                Colors::Profile(icc)
            }
            (ExtendedColorType::Rgb8, _) => Colors::Rgb,
            _ => return Ok(None),
        };
        let (width, height) = decoder.dimensions();
        Ok(Some(Self {
            width,
            height,
            rotation,
            colors,
            encoding: Encoding::Jpg,
            data: jpeg::strip_metadata(data)?,
        }))
    }
}

fn compress_rows(rgb: &RgbImage) -> Result<Vec<u8>, Error> {
    let mut png = Vec::new();
    rgb.write_with_encoder(PngEncoder::new(&mut png))?;
    let mut data = Vec::with_capacity(png.len());
    let mut rest = &png[8..];
    while let Some((len, after)) = rest.split_first_chunk::<4>() {
        let (name, after) = after.split_at(4);
        let (content, after) = after.split_at(u32::from_be_bytes(*len) as usize);
        if name == b"IDAT" {
            data.extend(content);
        }
        // Skips the checksum.
        rest = &after[4..];
    }
    Ok(data)
}

struct Document<W> {
    out: W,
    position: usize,
    /// Byte offset of each object, where object 1 is at index 0.
    offsets: Vec<usize>,
    pages: Vec<usize>,
}

impl<W: Write> Document<W> {
    fn new(out: W) -> io::Result<Self> {
        let mut document = Self {
            out,
            position: 0,
            offsets: vec![0; PAGES],
            pages: Vec::new(),
        };
        // The high bytes in the comment mark the file as binary.
        document.write(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(document)
    }

    fn add(&mut self, page: Page) -> io::Result<()> {
        let colors = match page.colors {
            Colors::Gray => "/DeviceGray".to_owned(),
            Colors::Rgb => "/DeviceRGB".to_owned(),
            Colors::Profile(icc) => {
                let id = self.add_object("/N 3 /Alternate /DeviceRGB", &icc)?;
                format!("[/ICCBased {id} 0 R]")
            }
        };
        let (width, height) = (page.width, page.height);
        let filter = match page.encoding {
            Encoding::Jpg => "/Filter /DCTDecode".to_owned(),
            Encoding::Png => format!(
                "/Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 3 /Columns {width} >>"
            ),
        };
        let image = self.add_object(
            &format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /BitsPerComponent 8 /ColorSpace {colors} {filter}"
            ),
            &page.data,
        )?;
        let scale = PAGE_LONG_SIDE / width.max(height) as f32;
        let (page_width, page_height) = (width as f32 * scale, height as f32 * scale);
        let content = format!("{page_width:.2} 0 0 {page_height:.2} 0 0 cm /Image Do");
        let content = self.add_object("", content.as_bytes())?;
        let id = self.offsets.len() + 1;
        self.offsets.push(self.position);
        self.pages.push(id);
        self.write_object(
            id,
            &format!(
                "/Type /Page /Parent {PAGES} 0 R /MediaBox [0 0 {page_width:.2} {page_height:.2}] \
                 /Rotate {} /Contents {content} 0 R /Resources << /XObject << /Image {image} 0 R >> >>",
                page.rotation
            ),
        )
    }

    fn finish(mut self) -> io::Result<()> {
        let kids: String = self.pages.iter().map(|id| format!("{id} 0 R ")).collect();
        self.offsets[PAGES - 1] = self.position;
        let count = self.pages.len();
        self.write_object(
            PAGES,
            &format!("/Type /Pages /Count {count} /Kids [{kids}]"),
        )?;
        self.offsets[CATALOG - 1] = self.position;
        self.write_object(CATALOG, &format!("/Type /Catalog /Pages {PAGES} 0 R"))?;

        let table_at = self.position;
        let size = self.offsets.len() + 1;
        let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for offset in &self.offsets {
            table.push_str(&format!("{offset:010} 00000 n \n"));
        }
        table.push_str(&format!(
            "trailer\n<< /Size {size} /Root {CATALOG} 0 R >>\nstartxref\n{table_at}\n%%EOF\n"
        ));
        self.write(table.as_bytes())?;
        self.out.flush()
    }

    fn add_object(&mut self, fields: &str, stream: &[u8]) -> io::Result<usize> {
        let id = self.offsets.len() + 1;
        self.offsets.push(self.position);
        let len = stream.len();
        self.write(format!("{id} 0 obj\n<< {fields} /Length {len} >>\nstream\n").as_bytes())?;
        self.write(stream)?;
        self.write(b"\nendstream\nendobj\n")?;
        Ok(id)
    }

    fn write_object(&mut self, id: usize, fields: &str) -> io::Result<()> {
        self.write(format!("{id} 0 obj\n<< {fields} >>\nendobj\n").as_bytes())
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.position += data.len();
        self.out.write_all(data)
    }
}
