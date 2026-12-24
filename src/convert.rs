use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{self, AtomicBool};

use image::ImageFormat;
use rayon::prelude::*;

use crate::pdf;
use crate::picture::{self, Picture};

pub const OUTPUT_DIR: &str = "converted";

const INPUTS: [ImageFormat; 8] = [
    ImageFormat::Avif,
    ImageFormat::Bmp,
    ImageFormat::Gif,
    ImageFormat::Ico,
    ImageFormat::Jpeg,
    ImageFormat::Png,
    ImageFormat::Tiff,
    ImageFormat::WebP,
];

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpg,
    Png,
    Webp,
    Gif,
    Bmp,
    Tiff,
    Ico,
}

impl Format {
    pub const ALL: [Format; 7] = [
        Format::Jpg,
        Format::Png,
        Format::Webp,
        Format::Gif,
        Format::Bmp,
        Format::Tiff,
        Format::Ico,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Jpg => "JPG",
            Format::Png => "PNG",
            Format::Webp => "WEBP",
            Format::Gif => "GIF",
            Format::Bmp => "BMP",
            Format::Tiff => "TIFF",
            Format::Ico => "ICO",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpg => "jpg",
            Format::Png => "png",
            Format::Webp => "webp",
            Format::Gif => "gif",
            Format::Bmp => "bmp",
            Format::Tiff => "tiff",
            Format::Ico => "ico",
        }
    }

    pub fn image_format(self) -> ImageFormat {
        match self {
            Format::Jpg => ImageFormat::Jpeg,
            Format::Png => ImageFormat::Png,
            Format::Webp => ImageFormat::WebP,
            Format::Gif => ImageFormat::Gif,
            Format::Bmp => ImageFormat::Bmp,
            Format::Tiff => ImageFormat::Tiff,
            Format::Ico => ImageFormat::Ico,
        }
    }

    fn is_lossy(self) -> bool {
        matches!(self, Format::Jpg | Format::Webp)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Image(Format),
    Pdf,
}

impl Output {
    pub fn label(self) -> &'static str {
        match self {
            Output::Image(format) => format.label(),
            Output::Pdf => "PDF",
        }
    }

    pub fn has_quality(self) -> bool {
        match self {
            Output::Image(format) => format.is_lossy(),
            Output::Pdf => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Best,
    High,
    Small,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Best, Quality::High, Quality::Small];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Best => "Best",
            Quality::High => "High",
            Quality::Small => "Small",
        }
    }
}

pub struct Failure {
    pub path: PathBuf,
    pub reason: String,
}

impl Failure {
    pub fn new(path: &Path, reason: impl ToString) -> Self {
        Self {
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }
}

#[derive(Default)]
pub struct Scan {
    pub images: Vec<PathBuf>,
    pub failures: Vec<Failure>,
}

impl Scan {
    pub fn new(paths: &[PathBuf]) -> Self {
        let mut scan = Scan::default();
        for path in paths {
            if path.is_dir() {
                scan.add_dir(path);
            } else {
                match has_supported_signature(path) {
                    Ok(true) => scan.images.push(path.clone()),
                    Ok(false) => scan
                        .failures
                        .push(Failure::new(path, "not a supported image")),
                    Err(error) => scan.failures.push(Failure::new(path, error)),
                }
            }
        }
        scan
    }

    fn add_dir(&mut self, dir: &Path) {
        if let Err(error) = self.read_dir(dir) {
            self.failures.push(Failure::new(dir, error));
        }
    }

    fn read_dir(&mut self, dir: &Path) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                // Results of an earlier run would be converted again.
                if entry.file_name() != OUTPUT_DIR {
                    self.add_dir(&path);
                }
            } else if kind.is_file() {
                match has_supported_signature(&path) {
                    Ok(true) => self.images.push(path),
                    Ok(false) => {}
                    Err(error) => self.failures.push(Failure::new(&path, error)),
                }
            }
        }
        Ok(())
    }
}

fn has_supported_signature(path: &Path) -> io::Result<bool> {
    let mut header = Vec::with_capacity(32);
    File::open(path)?.take(32).read_to_end(&mut header)?;
    Ok(detect(&header).is_some())
}

/// Goes by the file's signature, since downloads often have the wrong extension.
pub fn detect(data: &[u8]) -> Option<ImageFormat> {
    let format = image::guess_format(data).ok()?;
    INPUTS.contains(&format).then_some(format)
}

/// Converts every file and reports each result. Returns the saved file in the topmost folder, or
/// None if nothing was saved.
pub fn convert_all(
    files: &[PathBuf],
    output: Output,
    quality: Quality,
    stop: &AtomicBool,
    report: &(dyn Fn(Result<(), Failure>) + Sync),
) -> Result<Option<PathBuf>, Failure> {
    let format = match output {
        Output::Image(format) => format,
        Output::Pdf => return pdf::combine(files, quality, stop, report),
    };
    let depth = |path: &PathBuf| path.components().count();
    let saved = files.par_iter().filter_map(|path| {
        if stop.load(atomic::Ordering::Relaxed) {
            return None;
        }
        let result = convert(path, format, quality);
        let saved = result.as_ref().ok().cloned();
        report(
            result
                .map(|_| ())
                .map_err(|error| Failure::new(path, error)),
        );
        saved
    });
    Ok(saved.min_by(|a, b| depth(a).cmp(&depth(b)).then_with(|| a.cmp(b))))
}

/// Saves the result in a "converted" folder next to the source and returns its path.
pub fn convert(source: &Path, target: Format, quality: Quality) -> Result<PathBuf, Error> {
    let data = fs::read(source)?;
    let encoded = encode(&data, target, quality)?;
    let stem = source.file_stem().expect("source is a file");
    let dir = source.with_file_name(OUTPUT_DIR);
    let (path, mut file) = create_unique(&dir, stem.as_ref(), target.extension())?;
    write_or_remove(&path, file.write_all(&encoded))?;
    Ok(path)
}

pub fn encode(data: &[u8], target: Format, quality: Quality) -> Result<Vec<u8>, Error> {
    let format = detect(data).ok_or("not a supported image")?;
    let same_format = format == target.image_format();
    let shrink = quality == Quality::Small && target.is_lossy();
    if same_format && !shrink {
        return Ok(data.to_vec());
    }
    if picture::is_animated(data, format)? {
        return match target {
            _ if same_format => Ok(data.to_vec()),
            Format::Gif => picture::animation_to_gif(data, format),
            _ => Err("animated, only converts to GIF".into()),
        };
    }
    let encoded = Picture::decode(data, format)?.encode(target, quality)?;
    if same_format && encoded.len() >= data.len() {
        return Ok(data.to_vec());
    }
    Ok(encoded)
}

/// Creates a file in dir, adding a number if the name is taken, as when a.png and a.webp both
/// become a.jpg.
pub fn create_unique(dir: &Path, stem: &Path, extension: &str) -> io::Result<(PathBuf, File)> {
    fs::create_dir_all(dir)?;
    let mut copy = 0;
    loop {
        let mut name = stem.as_os_str().to_owned();
        if copy > 0 {
            name.push(format!(" ({copy})"));
        }
        name.push(".");
        name.push(extension);
        let path = dir.join(name);
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => copy += 1,
            Err(error) => return Err(error),
        }
    }
}

pub fn write_or_remove(path: &Path, written: io::Result<()>) -> io::Result<()> {
    if written.is_err() {
        fs::remove_file(path)?;
    }
    written
}

/// Orders "page 2" before "page 10", like file managers do.
pub fn natural_order(a: &Path, b: &Path) -> Ordering {
    let key = |path: &Path| path.to_string_lossy().to_lowercase();
    let (a, b) = (key(a), key(b));
    let (mut left, mut right) = (a.as_str(), b.as_str());
    while let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) {
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (x, y) = (take_number(&mut left), take_number(&mut right));
            x.len().cmp(&y.len()).then(x.cmp(y))
        } else {
            left = &left[x.len_utf8()..];
            right = &right[y.len_utf8()..];
            x.cmp(&y)
        };
        if order.is_ne() {
            return order;
        }
    }
    left.len().cmp(&right.len()).then(a.cmp(&b))
}

fn take_number<'a>(text: &mut &'a str) -> &'a str {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    *text = rest;
    number.trim_start_matches('0')
}
