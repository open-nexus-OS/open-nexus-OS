// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the one EXIF field the decoder reads — how the camera was held (tag 0x0112 of the
//! first image directory). Every offset the block states is bounded by the block; anything
//! else than a clean answer is "as stored".
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; the corpus (`exif1.jpg` .. `exif8.jpg`)

const TAG_ORIENTATION: u16 = 0x0112;
const TYPE_SHORT: u16 = 3;
/// A directory with more entries than this is not searched further.
const MAX_ENTRIES: usize = 512;

/// The orientation (1 to 8) a TIFF block states; 1 where it states none.
pub(crate) fn orientation(tiff: &[u8]) -> u8 {
    read(tiff).filter(|value| (1..=8).contains(value)).unwrap_or(1)
}

fn read(tiff: &[u8]) -> Option<u8> {
    let little = match tiff.get(..4)? {
        [b'I', b'I', 42, 0] => true,
        [b'M', b'M', 0, 42] => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b = tiff.get(at..at.checked_add(2)?)?;
        Some(if little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let u32_at = |at: usize| {
        let b = tiff.get(at..at.checked_add(4)?)?;
        let bytes = [b[0], b[1], b[2], b[3]];
        Some(if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
    };
    let dir = u32_at(4)? as usize;
    let entries = usize::from(u16_at(dir)?).min(MAX_ENTRIES);
    for i in 0..entries {
        let entry = dir.checked_add(2 + i * 12)?;
        if u16_at(entry)? == TAG_ORIENTATION {
            if u16_at(entry + 2)? != TYPE_SHORT || u32_at(entry + 4)? != 1 {
                return None;
            }
            return u8::try_from(u16_at(entry + 8)?).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(little: bool, value: u16) -> [u8; 26] {
        let mut b = [0u8; 26];
        let w16 = |v: u16| if little { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if little { v.to_le_bytes() } else { v.to_be_bytes() };
        b[..2].copy_from_slice(if little { b"II" } else { b"MM" });
        b[2..4].copy_from_slice(&w16(42));
        b[4..8].copy_from_slice(&w32(8));
        b[8..10].copy_from_slice(&w16(1));
        b[10..12].copy_from_slice(&w16(TAG_ORIENTATION));
        b[12..14].copy_from_slice(&w16(TYPE_SHORT));
        b[14..18].copy_from_slice(&w32(1));
        b[18..20].copy_from_slice(&w16(value));
        b
    }

    #[test]
    fn the_orientation_is_read_in_both_byte_orders() {
        assert_eq!(orientation(&block(true, 6)), 6);
        assert_eq!(orientation(&block(false, 8)), 8);
    }

    #[test]
    fn test_reject_exif_that_points_outside_its_block() {
        assert_eq!(orientation(&block(true, 9)), 1);
        assert_eq!(orientation(&block(true, 6)[..17]), 1);
        let mut far = block(true, 6);
        far[4..8].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert_eq!(orientation(&far), 1);
        assert_eq!(orientation(b"no"), 1);
    }
}
