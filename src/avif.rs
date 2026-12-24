use image::metadata::Orientation;

pub struct Properties {
    pub orientation: Orientation,
    pub icc: Option<Vec<u8>>,
}

/// Reads the rotation and color profile, which the AVIF decoder leaves out.
pub fn properties(data: &[u8]) -> Properties {
    let mut quarter_turns = 0;
    let mut mirrored = false;
    let mut icc = None;
    // "meta" starts with 4 bytes of version and flags before its child boxes.
    let children = find(data, b"meta")
        .and_then(|meta| find(meta.get(4..)?, b"iprp"))
        .and_then(|iprp| find(iprp, b"ipco"))
        .unwrap_or_default();
    for (name, content) in boxes(children) {
        match (name, content) {
            // Stored counterclockwise.
            (b"irot", [angle, ..]) => quarter_turns += 4 - (angle & 3),
            (b"imir", [axis, ..]) => {
                mirrored = true;
                // A top to bottom flip is a left to right flip plus a half turn.
                quarter_turns += if axis & 1 == 0 { 2 } else { 0 };
            }
            (b"colr", [b'p', b'r', b'o', b'f', profile @ ..]) => icc = Some(profile.to_vec()),
            _ => {}
        }
    }
    let orientation = match (quarter_turns % 4, mirrored) {
        (0, false) => Orientation::NoTransforms,
        (1, false) => Orientation::Rotate90,
        (2, false) => Orientation::Rotate180,
        (_, false) => Orientation::Rotate270,
        (0, true) => Orientation::FlipHorizontal,
        (1, true) => Orientation::Rotate90FlipH,
        (2, true) => Orientation::FlipVertical,
        (_, true) => Orientation::Rotate270FlipH,
    };
    Properties { orientation, icc }
}

fn find<'a>(data: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).find_map(|(name, content)| (name == wanted).then_some(content))
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let (size, rest) = data.split_first_chunk::<4>()?;
        let (name, rest) = rest.split_first_chunk::<4>()?;
        let content_len = match u32::from_be_bytes(*size) {
            0 => rest.len(),
            size => (size as usize).checked_sub(8)?,
        };
        let (content, next) = rest.split_at_checked(content_len)?;
        data = next;
        Some((name, content))
    })
}
