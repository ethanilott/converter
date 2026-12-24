const EXIF_IFD: u16 = 0x8769;
const LONG: u16 = 4;
/// Keeps the result below the 64 KB a JPG allows, even with every field in use.
const MAX_VALUE_LEN: usize = 1000;

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, data: &[u8], at: usize) -> Option<u16> {
        let bytes = *data.get(at..)?.first_chunk()?;
        Some(match self {
            Endian::Little => u16::from_le_bytes(bytes),
            Endian::Big => u16::from_be_bytes(bytes),
        })
    }

    fn u32(self, data: &[u8], at: usize) -> Option<u32> {
        let bytes = *data.get(at..)?.first_chunk()?;
        Some(match self {
            Endian::Little => u32::from_le_bytes(bytes),
            Endian::Big => u32::from_be_bytes(bytes),
        })
    }

    fn push_u16(self, out: &mut Vec<u8>, value: u16) {
        out.extend(match self {
            Endian::Little => value.to_le_bytes(),
            Endian::Big => value.to_be_bytes(),
        });
    }

    fn push_u32(self, out: &mut Vec<u8>, value: u32) {
        out.extend(match self {
            Endian::Little => value.to_le_bytes(),
            Endian::Big => value.to_be_bytes(),
        });
    }
}

struct Entry<'a> {
    tag: u16,
    kind: u16,
    count: u32,
    value: &'a [u8],
}

/// Rebuilds the EXIF block with only date, camera and author fields. This leaves out location,
/// previews, maker notes, and rotation, which is applied to the pixels instead.
pub fn clean(raw: &[u8]) -> Option<Vec<u8>> {
    let endian = match raw.get(..4)? {
        b"II*\0" => Endian::Little,
        b"MM\0*" => Endian::Big,
        _ => return None,
    };
    let main_ifd = endian.u32(raw, 4)? as usize;
    let main = read_ifd(raw, endian, main_ifd, |tag| {
        matches!(tag, 0x010E..=0x0110 | 0x0131 | 0x0132 | 0x013B | 0x8298)
    })?;
    let camera = read_ifd(raw, endian, main_ifd, |tag| tag == EXIF_IFD)?
        .first()
        .and_then(|pointer| endian.u32(pointer.value, 0))
        .and_then(|offset| read_ifd(raw, endian, offset as usize, is_camera_field))
        .unwrap_or_default();
    if main.is_empty() && camera.is_empty() {
        return None;
    }

    let mut out = raw[..4].to_vec();
    endian.push_u32(&mut out, 8);
    let camera_ifd = 8 + ifd_len(&main, 1);
    write_ifd(&mut out, endian, &main, Some(camera_ifd as u32));
    write_ifd(&mut out, endian, &camera, None);
    Some(out)
}

fn is_camera_field(tag: u16) -> bool {
    matches!(
        tag,
        0x829A | 0x829D // exposure time, aperture
            | 0x8822 | 0x8827 | 0x8830..=0x8832 // exposure program, ISO
            | 0x9000 | 0x9003 | 0x9004 | 0x9010..=0x9012 // version, dates, time zones
            | 0x9201..=0x920A // shutter, brightness, metering, flash, focal length
            | 0x9290..=0x9292 // fractions of a second
            | 0xA001 | 0xA20E..=0xA210 | 0xA217 // color space, sensor
            | 0xA401..=0xA40A // white balance, zoom, scene
            | 0xA432..=0xA434 // lens
    )
}

fn read_ifd(
    raw: &[u8],
    endian: Endian,
    start: usize,
    keep: impl Fn(u16) -> bool,
) -> Option<Vec<Entry<'_>>> {
    let count = usize::from(endian.u16(raw, start)?);
    let mut entries = Vec::new();
    for at in (0..count).map(|index| start + 2 + index * 12) {
        let tag = endian.u16(raw, at)?;
        if !keep(tag) {
            continue;
        }
        let (kind, count) = (endian.u16(raw, at + 2)?, endian.u32(raw, at + 4)?);
        let unit = match kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => continue,
        };
        let len = unit * count as usize;
        if len > MAX_VALUE_LEN {
            continue;
        }
        let value_at = if len <= 4 {
            at + 8
        } else {
            endian.u32(raw, at + 8)? as usize
        };
        let value = raw.get(value_at..)?.get(..len)?;
        entries.push(Entry {
            tag,
            kind,
            count,
            value,
        });
    }
    entries.sort_by_key(|entry| entry.tag);
    entries.dedup_by_key(|entry| entry.tag);
    Some(entries)
}

fn ifd_len(entries: &[Entry], extra_entries: usize) -> usize {
    let values = entries.iter().map(|entry| entry.value.len());
    let long_values: usize = values
        .filter(|&len| len > 4)
        .map(|len| len.next_multiple_of(2))
        .sum();
    2 + (entries.len() + extra_entries) * 12 + 4 + long_values
}

fn write_ifd(out: &mut Vec<u8>, endian: Endian, entries: &[Entry], camera_ifd: Option<u32>) {
    let count = entries.len() + usize::from(camera_ifd.is_some());
    let mut values_at = out.len() + 2 + count * 12 + 4;
    endian.push_u16(out, count as u16);
    for entry in entries {
        endian.push_u16(out, entry.tag);
        endian.push_u16(out, entry.kind);
        endian.push_u32(out, entry.count);
        if entry.value.len() <= 4 {
            out.extend(entry.value);
            out.resize(out.len() + 4 - entry.value.len(), 0);
        } else {
            endian.push_u32(out, values_at as u32);
            values_at += entry.value.len().next_multiple_of(2);
        }
    }
    // The highest tag in use here, so it goes last to keep the entries sorted.
    if let Some(offset) = camera_ifd {
        endian.push_u16(out, EXIF_IFD);
        endian.push_u16(out, LONG);
        endian.push_u32(out, 1);
        endian.push_u32(out, offset);
    }
    endian.push_u32(out, 0);
    for value in entries.iter().map(|entry| entry.value) {
        if value.len() > 4 {
            out.extend(value);
            out.resize(out.len().next_multiple_of(2), 0);
        }
    }
}
