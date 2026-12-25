// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the list of digests, every bound
// checked before a byte is read)
//
// Derived from drivers/net/wireless/realtek/rtw89/{fw.c,fw.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The firmware container, the image in it, and the one way an image is accepted.
//!
//! CONTAINER: 16 bytes (`0xFF`, the number of images, …), then 16 bytes an image: cut, kind, …,
//! offset at 4, size at 8. IMAGE: 32 bytes of words, 16 bytes a section, the rest of the header
//! (it stays here), then the sections. All little-endian.

use sha2::{Digest, Sha256};

/// The kind of image for normal operation with everything the chip does.
pub const KIND_NORMAL: u8 = 5;

const CONTAINER_SIGN: u8 = 0xFF;
const ROW: usize = 16;
const WORDS: usize = 32;
/// The most sections of an image.
pub const MAX_SECTIONS: usize = 10;
/// A section with a checksum carries it behind its bytes.
const CHECKSUM_BYTES: usize = 8;
const KIND_SECURITY: u32 = 9;
/// The most bytes of one download packet; the header tells the chip.
pub const PACKET_BYTES: usize = 2020;
/// The most header bytes that go to the chip.
pub const MAX_HEADER: usize = WORDS + MAX_SECTIONS * ROW;

/// An image this driver loads.
struct Listed {
    cut: u8,
    sha256: [u8; 32],
}

/// The provenance of each is a row in `resources/firmware/wlan/README.md`. A new version is a new
/// line here, never a file swapped in place.
const LIST: [Listed; 1] = [Listed {
    cut: 1,
    // 0.29.29.19: 9c11d7c7cf296c6deea77377211ac969f4f1478fd503051cd75e5f60e80e0fc3
    sha256: [
        0x9c, 0x11, 0xd7, 0xc7, 0xcf, 0x29, 0x6c, 0x6d, 0xee, 0xa7, 0x73, 0x77, 0x21, 0x1a, 0xc9,
        0x69, 0xf4, 0xf1, 0x47, 0x8f, 0xd5, 0x03, 0x05, 0x1c, 0xd7, 0x5e, 0x5f, 0x60, 0xe8, 0x0e,
        0x0f, 0xc3,
    ],
}];

/// Why an image is not loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a container, or no image in it for this cut and kind.
    NotFound,
    /// Its digest is not on the list.
    NotListed,
    /// It is listed for another cut of the chip.
    AnotherChip { cut: u8 },
    /// It ends inside its header or a section.
    Truncated,
    /// Its sections and its size do not agree, or its header contradicts itself.
    Shape,
    /// It carries several signatures to choose from; no image on the list does.
    Signatures,
}

fn word(bytes: &[u8], at: usize) -> Result<u32, Refused> {
    match bytes.get(at..).and_then(|rest| rest.first_chunk::<4>()) {
        Some(raw) => Ok(u32::from_le_bytes(*raw)),
        None => Err(Refused::Truncated),
    }
}

/// The image of `kind` for `cut` in a container.
pub fn find(container: &[u8], cut: u8, kind: u8) -> Result<&[u8], Refused> {
    let (Some(&CONTAINER_SIGN), Some(&count)) = (container.first(), container.get(1)) else {
        return Err(Refused::NotFound);
    };
    for i in 1..=usize::from(count) {
        let row = container.get(i * ROW..(i + 1) * ROW).ok_or(Refused::Truncated)?;
        if row[0] == cut && row[1] == kind {
            let (at, len) = (word(row, 4)? as usize, word(row, 8)? as usize);
            let end = at.checked_add(len).ok_or(Refused::Truncated)?;
            return container.get(at..end).ok_or(Refused::Truncated);
        }
    }
    Err(Refused::NotFound)
}

/// An accepted image.
#[derive(Debug)]
pub struct Image<'a> {
    bytes: &'a [u8],
    /// The header's bytes for the chip.
    sent: usize,
    header: usize,
    lens: [usize; MAX_SECTIONS],
    sections: usize,
}

impl<'a> Image<'a> {
    /// The one way in: listed, for this cut, and whole.
    pub fn admit(bytes: &'a [u8], cut: u8) -> Result<Self, Refused> {
        let digest = Sha256::digest(bytes);
        let row = LIST.iter().find(|row| row.sha256[..] == digest[..]).ok_or(Refused::NotListed)?;
        if row.cut != cut {
            return Err(Refused::AnotherChip { cut: row.cut });
        }
        Self::parse(bytes)
    }

    /// The header and where its sections lie.
    fn parse(bytes: &'a [u8]) -> Result<Self, Refused> {
        let sections = (word(bytes, 24)? >> 8 & 0xFF) as usize;
        if sections == 0 || sections > MAX_SECTIONS {
            return Err(Refused::Shape);
        }
        let sent = WORDS + sections * ROW;
        let header = match word(bytes, 28)? >> 16 & 1 {
            0 => sent,
            _ => {
                let header = (word(bytes, 12)? >> 16 & 0xFF) as usize;
                // The part that stays here begins with its own length.
                if header.checked_sub(sent) != Some(word(bytes, sent)? as usize) {
                    return Err(Refused::Shape);
                }
                header
            }
        };
        let mut lens = [0; MAX_SECTIONS];
        let mut end = header;
        for (i, len) in lens.iter_mut().enumerate().take(sections) {
            let what = word(bytes, WORDS + i * ROW + 4)?;
            if what >> 24 & 0xF == KIND_SECURITY && word(bytes, WORDS + i * ROW + 8)? != 0 {
                return Err(Refused::Signatures);
            }
            *len = (what & 0xFF_FFFF) as usize;
            if what >> 28 & 1 != 0 {
                *len += CHECKSUM_BYTES;
            }
            end += *len;
        }
        match end.cmp(&bytes.len()) {
            core::cmp::Ordering::Greater => Err(Refused::Truncated),
            core::cmp::Ordering::Less => Err(Refused::Shape),
            core::cmp::Ordering::Equal => Ok(Self { bytes, sent, header, lens, sections }),
        }
    }

    /// The header as the chip gets it, in `out`; its length.
    pub(crate) fn header<'o>(&self, out: &'o mut [u8; MAX_HEADER]) -> &'o [u8] {
        let out = &mut out[..self.sent];
        out.copy_from_slice(&self.bytes[..self.sent]);
        // How long the packets are that follow.
        out[28..30].copy_from_slice(&(PACKET_BYTES as u16).to_le_bytes());
        out
    }

    /// The sections, one after the other, in the packets of the download.
    pub fn packets(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        let mut rest = &self.bytes[self.header..];
        self.lens[..self.sections].iter().flat_map(move |len| {
            let (section, behind) = rest.split_at(*len);
            rest = behind;
            section.chunks(PACKET_BYTES)
        })
    }

    /// Major, minor, sub, index.
    pub fn version(&self) -> [u8; 4] {
        self.bytes[4..8].try_into().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Two sections of 3000 and 16 bytes (the second with a checksum), 8 more header bytes.
    fn image() -> Vec<u8> {
        let mut b = vec![0u8; WORDS + 2 * ROW + 8];
        b[14] = (WORDS + 2 * ROW + 8) as u8;
        b[25] = 2;
        b[30] = 1;
        b[WORDS + 4..WORDS + 8].copy_from_slice(&(3000u32 | 2 << 24).to_le_bytes());
        b[WORDS + 20..WORDS + 24].copy_from_slice(&(16u32 | 1 << 24 | 1 << 28).to_le_bytes());
        b[WORDS + 32] = 8;
        b.resize(b.len() + 3000 + 24, 7);
        b
    }

    #[test]
    fn sections_become_packets_that_never_cross_one() {
        let bytes = image();
        let image = Image::parse(&bytes).unwrap();
        let lens: Vec<usize> = image.packets().map(<[u8]>::len).collect();
        assert_eq!(lens, [2020, 980, 24]);
        let mut out = [0; MAX_HEADER];
        let header = image.header(&mut out);
        assert_eq!((header.len(), header[28], header[29]), (64, 0xE4, 0x07));
    }

    #[test]
    fn test_reject_an_image_that_ends_early_or_late() {
        let bytes = image();
        for len in 0..bytes.len() {
            assert!(Image::parse(&bytes[..len]).is_err(), "{len} bytes");
        }
        let mut longer = bytes;
        longer.push(0);
        assert_eq!(Image::parse(&longer).err(), Some(Refused::Shape));
    }

    #[test]
    fn test_reject_a_header_that_contradicts_itself() {
        let refused = |at: usize, value: u8| {
            let mut b = image();
            b[at] = value;
            Image::parse(&b).err()
        };
        assert_eq!(refused(25, 0), Some(Refused::Shape));
        assert_eq!(refused(25, 11), Some(Refused::Shape));
        assert_eq!(refused(14, 4), Some(Refused::Shape));
        assert_eq!(refused(WORDS + 32, 9), Some(Refused::Shape));
        assert_eq!(refused(WORDS + 6, 0xFF), Some(Refused::Truncated));
        // The first section becomes a signature section with a set to choose from.
        let mut b = image();
        b[WORDS + 7] = KIND_SECURITY as u8;
        b[WORDS + 8] = 1;
        assert_eq!(Image::parse(&b).err(), Some(Refused::Signatures));
    }

    #[test]
    fn test_reject_a_container_row_beyond_the_file() {
        let mut c = vec![0u8; 2 * ROW + 8];
        (c[0], c[1], c[ROW], c[ROW + 1]) = (CONTAINER_SIGN, 1, 1, KIND_NORMAL);
        c[ROW + 4] = 32;
        c[ROW + 8] = 8;
        assert_eq!(find(&c, 1, KIND_NORMAL).map(<[u8]>::len), Ok(8));
        assert_eq!(find(&c, 0, KIND_NORMAL), Err(Refused::NotFound));
        c[ROW + 8] = 9;
        assert_eq!(find(&c, 1, KIND_NORMAL), Err(Refused::Truncated));
        c[ROW + 4..ROW + 8].fill(0xFF);
        assert_eq!(find(&c, 1, KIND_NORMAL), Err(Refused::Truncated));
        c[1] = 9;
        assert_eq!(find(&c, 0, KIND_NORMAL), Err(Refused::Truncated));
        assert_eq!(find(&[], 1, KIND_NORMAL), Err(Refused::NotFound));
    }
}
