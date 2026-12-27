//! `LSF` sprite tables (layered character and background art).
//!
//! `bg.bin`, `ev.bin` and `st.bin` store one `*.lsf` next to the `*.png`
//! members of the same image. The header is
//!
//! ```text
//! offset 0  : "LSF\0"
//! offset 4  : u32 version (2)
//! offset 8  : u16 reserved
//! offset 10 : u16 part count
//! offset 12 : u32 canvas width
//! offset 16 : u32 canvas height
//! offset 20 : u32 anchor x   screen position of the canvas centre
//! offset 24 : u32 anchor y
//! ```
//!
//! followed by `part count` fixed 164-byte records:
//!
//! ```text
//! offset 0   : name[0x80]  PNG member stem, e.g. "bg_01_001"
//! offset 0x80: u32 x       left edge inside the canvas
//! offset 0x84: u32 y       top edge inside the canvas
//! offset 0x88: u32 x2      right edge
//! offset 0x8c: u32 y2      bottom edge
//! offset 0x90: u32         unused (0)
//! offset 0x94: u32         unused (0)
//! offset 0x98: u8 group    part slot: one variant per group is drawn
//! offset 0x99: u8 state    variant number inside the group
//! offset 0x9a: u8         unused (0)
//! offset 0x9b: u8 alpha
//! offset 0x9c: 8 bytes     unused (0)
//! ```
//!
//! Verified against `bg_01.lsf`, `bg_02.lsf`, `bg_black.lsf` and the standing
//! art of this install: `x2 - x` is the PNG width, and the canvas of a
//! background maps onto the screen at `anchor - canvas / 2`.
//!
//! The group/state pair is how the layered art changes expression: for one
//! image id the selected state per group comes from the sheet `オプション`
//! column (`p<group>:<state>`) and from `proc_lsf_set` / the `@` suffix of
//! `proc_cg`, and every part whose state matches is composited.

/// Size of one part record.
pub const PART_RECORD_SIZE: usize = 164;
/// Size of the file header.
pub const HEADER_SIZE: usize = 28;
/// Length of the name field of a part record.
const NAME_SIZE: usize = 0x80;

/// One drawable piece of an `LSF` image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsfPart {
    /// PNG member stem (without directory and extension).
    pub name: String,
    /// Placement inside the sprite canvas.
    pub x: i32,
    pub y: i32,
    /// Variant slot of the part.
    pub group: u8,
    /// Variant number inside `group`.
    pub state: u8,
    /// Per-part alpha (`0` hides the part).
    pub alpha: u8,
}

/// A decoded `LSF` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lsf {
    pub width: u32,
    pub height: u32,
    /// Screen position of the canvas centre when the layer sits at 0,0.
    pub anchor_x: i32,
    pub anchor_y: i32,
    pub parts: Vec<LsfPart>,
}

impl Lsf {
    /// Lowest state number of a group, used when the selected state names no
    /// part (`lsf_stat` starts at 0 for a freshly loaded image).
    pub fn first_state(&self, group: u8) -> Option<u8> {
        self.parts
            .iter()
            .filter(|part| part.group == group)
            .map(|part| part.state)
            .min()
    }

    /// States to draw: the requested one when the group has such a part,
    /// otherwise the group's first variant.
    pub fn effective_state(&self, group: u8, requested: u8) -> Option<u8> {
        if self
            .parts
            .iter()
            .any(|part| part.group == group && part.state == requested)
        {
            return Some(requested);
        }
        self.first_state(group)
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
}

/// Parse an `LSF` member. Returns `None` when the member is not an `LSF`
/// table or is truncated.
pub fn parse(bytes: &[u8]) -> Option<Lsf> {
    if bytes.len() < HEADER_SIZE || &bytes[..4] != b"LSF\0" {
        return None;
    }
    let count = read_u16(bytes, 10)? as usize;
    let width = read_u32(bytes, 12)?;
    let height = read_u32(bytes, 16)?;
    let anchor_x = read_u32(bytes, 20)? as i32;
    let anchor_y = read_u32(bytes, 24)? as i32;
    if count == 0 {
        return None;
    }
    let stride = (bytes.len() - HEADER_SIZE).checked_div(count)?;
    if stride < PART_RECORD_SIZE {
        return None;
    }
    let mut parts = Vec::with_capacity(count);
    for index in 0..count {
        let base = HEADER_SIZE + index * stride;
        let record = bytes.get(base..base + PART_RECORD_SIZE)?;
        let name_end = record[..NAME_SIZE]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(NAME_SIZE);
        let name = String::from_utf8_lossy(&record[..name_end]).to_string();
        parts.push(LsfPart {
            name,
            x: read_u32(record, 0x80)? as i32,
            y: read_u32(record, 0x84)? as i32,
            group: record[0x98],
            state: record[0x99],
            alpha: record[0x9b],
        });
    }
    Some(Lsf {
        width,
        height,
        anchor_x,
        anchor_y,
        parts,
    })
}

/// Parse a sheet `オプション` value such as `p0:1 p10:2` into part states.
pub fn parse_option(option: &str) -> Vec<(u8, u8)> {
    let mut states = Vec::new();
    for token in option.split_whitespace() {
        let Some(rest) = token.strip_prefix('p') else {
            continue;
        };
        let Some((group, state)) = rest.split_once(':') else {
            continue;
        };
        if let (Ok(group), Ok(state)) = (group.parse::<u16>(), state.parse::<u16>()) {
            if group < 256 && state < 256 {
                states.push((group as u8, state as u8));
            }
        }
    }
    states
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, x: u32, y: u32, group: u8, state: u8) -> Vec<u8> {
        let mut bytes = vec![0u8; PART_RECORD_SIZE];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        bytes[0x80..0x84].copy_from_slice(&x.to_le_bytes());
        bytes[0x84..0x88].copy_from_slice(&y.to_le_bytes());
        bytes[0x88..0x8c].copy_from_slice(&(x + 10).to_le_bytes());
        bytes[0x8c..0x90].copy_from_slice(&(y + 20).to_le_bytes());
        bytes[0x98] = group;
        bytes[0x99] = state;
        bytes[0x9b] = 255;
        bytes
    }

    fn sample(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"LSF\0");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&(parts.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&640u32.to_le_bytes());
        bytes.extend_from_slice(&480u32.to_le_bytes());
        bytes.extend_from_slice(&320u32.to_le_bytes());
        bytes.extend_from_slice(&240u32.to_le_bytes());
        for part in parts {
            bytes.extend_from_slice(part);
        }
        bytes
    }

    #[test]
    fn parses_header_and_parts() {
        let bytes = sample(&[record("a_001", 4, 8, 0, 1), record("a_002", 2, 3, 3, 2)]);
        let lsf = parse(&bytes).expect("lsf");
        assert_eq!((lsf.width, lsf.height), (640, 480));
        assert_eq!((lsf.anchor_x, lsf.anchor_y), (320, 240));
        assert_eq!(lsf.parts.len(), 2);
        assert_eq!(
            lsf.parts[0],
            LsfPart {
                name: "a_001".to_string(),
                x: 4,
                y: 8,
                group: 0,
                state: 1,
                alpha: 255,
            }
        );
        assert_eq!(lsf.parts[1].group, 3);
    }

    #[test]
    fn falls_back_to_the_first_state_of_a_group() {
        let bytes = sample(&[record("a_001", 0, 0, 3, 2), record("a_002", 0, 0, 3, 5)]);
        let lsf = parse(&bytes).expect("lsf");
        assert_eq!(lsf.first_state(3), Some(2));
        assert_eq!(lsf.effective_state(3, 0), Some(2));
        assert_eq!(lsf.effective_state(3, 5), Some(5));
        assert_eq!(lsf.effective_state(9, 1), None);
    }

    #[test]
    fn rejects_other_members() {
        assert!(parse(b"LSF\0").is_none());
        assert!(parse(b"not an lsf table").is_none());
        let mut bytes = sample(&[record("a_001", 0, 0, 0, 1)]);
        bytes.truncate(bytes.len() - 4);
        assert!(parse(&bytes).is_none());
    }

    #[test]
    fn parses_sheet_options() {
        assert_eq!(parse_option("p0:1"), vec![(0, 1)]);
        assert_eq!(parse_option("p0:1 p10:2 p11:1"), vec![(0, 1), (10, 2), (11, 1)]);
        assert_eq!(parse_option("mot"), Vec::new());
        assert_eq!(parse_option(""), Vec::new());
    }
}
