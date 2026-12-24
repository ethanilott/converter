use crate::convert::Error;

const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
const APP14: u8 = 0xEE;
const APP15: u8 = 0xEF;
const COMMENT: u8 = 0xFE;
const START_OF_SCAN: u8 = 0xDA;
const MAX_SEGMENT: usize = 65533;

/// Adds photo info and a color profile to a file from the encoder, which starts with one APP0
/// segment.
pub fn add_metadata(jpg: &[u8], exif: Option<&[u8]>, icc: Option<&[u8]>) -> Vec<u8> {
    let (head, body) = jpg.split_at(4 + usize::from(u16::from_be_bytes([jpg[4], jpg[5]])));
    let mut out = head.to_vec();
    if let Some(exif) = exif {
        push_segment(&mut out, APP1, &[b"Exif\0\0", exif]);
    }
    if let Some(icc) = icc {
        let chunks = icc.chunks(MAX_SEGMENT - 14);
        let total = chunks.len() as u8;
        for (index, chunk) in (1..).zip(chunks) {
            push_segment(&mut out, APP2, &[b"ICC_PROFILE\0", &[index, total], chunk]);
        }
    }
    out.extend(body);
    out
}

fn push_segment(out: &mut Vec<u8>, marker: u8, parts: &[&[u8]]) {
    let len: usize = parts.iter().map(|part| part.len()).sum();
    out.extend([0xFF, marker]);
    out.extend((len as u16 + 2).to_be_bytes());
    parts.iter().for_each(|part| out.extend(*part));
}

/// Removes photo info, previews and comments without touching the image data.
pub fn strip_metadata(jpg: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = jpg.get(..2).ok_or("damaged JPG")?.to_vec();
    let mut rest = &jpg[2..];
    loop {
        // A marker can be padded with extra 0xFF bytes.
        while let [0xFF, 0xFF, ..] = rest {
            rest = &rest[1..];
        }
        let [0xFF, marker, high, low, ..] = *rest else {
            return Err("damaged JPG".into());
        };
        if marker == START_OF_SCAN {
            out.extend(rest);
            return Ok(out);
        }
        let len = 2 + usize::from(u16::from_be_bytes([high, low]));
        let (segment, next) = rest.split_at_checked(len).ok_or("damaged JPG")?;
        // APP14 says how the colors are stored.
        let removable = matches!(marker, APP1..=APP15 | COMMENT) && marker != APP14;
        if !removable {
            out.extend(segment);
        }
        rest = next;
    }
}
