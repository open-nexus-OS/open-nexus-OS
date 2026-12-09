// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the JPEG decoder (ITU T.81; RFC-0123 §1): baseline and progressive Huffman
//! pictures of 8 bits, gray or three components, each sampled once or twice per axis. This
//! file reads the marker segments — the frame, the tables, the scan headers — and bounds every
//! length a segment states by the segment. Named and refused: arithmetic coding, lossless and
//! hierarchical frames, 12-bit samples, four components, sampling ratios other than 1 and 2.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the JPEG conformance corpus (tests/conformance.rs), tests/reject.rs,
//!   tests/fidelity.rs; unit tests in bits.rs, huff.rs, idct.rs, exif.rs

mod bits;
mod coef;
mod decode;
mod exif;
mod huff;
mod idct;
mod render;
mod scan;

pub(crate) use decode::Jpeg;

use crate::budget::scratch;
use crate::{Error, Format, Info, Limits};
use alloc::vec::Vec;
use huff::Huff;

/// The natural (row by row) position of the coefficient at each place of the zigzag.
pub(crate) const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// A component as the frame header states it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Component {
    pub(crate) id: u8,
    /// Samples per axis relative to the other components: 1 or 2.
    pub(crate) h: usize,
    pub(crate) v: usize,
    /// Its quantization table's number.
    pub(crate) tq: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Color {
    Gray,
    YCbCr,
    Rgb,
}

/// A scan header: which components, which tables, which part of the coefficients.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScanHead {
    pub(crate) ncomp: usize,
    /// Per component: its index in the frame, its DC and its AC table.
    pub(crate) comps: [(usize, usize, usize); 3],
    pub(crate) ss: usize,
    pub(crate) se: usize,
    pub(crate) ah: u32,
    pub(crate) al: u32,
    /// Where the scan's entropy-coded data begins.
    pub(crate) data: usize,
}

pub(crate) enum Next {
    Scan(ScanHead),
    End,
}

/// What the marker segments have said so far.
pub(crate) struct Head<'a> {
    pub(crate) data: &'a [u8],
    /// The next marker segment.
    pub(crate) pos: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) progressive: bool,
    pub(crate) comps: [Component; 3],
    pub(crate) ncomp: usize,
    /// Quantization tables in natural order.
    pub(crate) quant: [[u16; 64]; 4],
    pub(crate) quant_set: [bool; 4],
    /// DC tables 0..4, AC tables 4..8.
    pub(crate) huff: Vec<Huff>,
    pub(crate) huff_set: [bool; 8],
    /// MCUs between restart markers; 0: none.
    pub(crate) restart: u32,
    pub(crate) orientation: u8,
    jfif: bool,
    adobe: Option<u8>,
    framed: bool,
}

impl<'a> Head<'a> {
    /// Reads the segments up to the first scan.
    pub(crate) fn parse(data: &'a [u8], limits: &Limits) -> Result<(Self, ScanHead), Error> {
        if !data.starts_with(&[0xFF, 0xD8]) {
            return Err(Error::NotAPicture);
        }
        let mut head = Self {
            data,
            pos: 2,
            width: 0,
            height: 0,
            progressive: false,
            comps: [Component::default(); 3],
            ncomp: 0,
            quant: [[0; 64]; 4],
            quant_set: [false; 4],
            huff: scratch(8)?,
            huff_set: [false; 8],
            restart: 0,
            orientation: 1,
            jfif: false,
            adobe: None,
            framed: false,
        };
        match head.next(limits)? {
            Next::Scan(scan) => Ok((head, scan)),
            Next::End => Err(Error::Malformed("jpeg: no scan")),
        }
    }

    /// How the three components are colours (the reference's rule).
    pub(crate) fn color(&self) -> Color {
        if self.ncomp == 1 {
            return Color::Gray;
        }
        let ids = [self.comps[0].id, self.comps[1].id, self.comps[2].id];
        match (self.jfif, self.adobe) {
            (true, _) | (false, Some(1)) => Color::YCbCr,
            (false, Some(0)) => Color::Rgb,
            _ if ids == *b"RGB" => Color::Rgb,
            _ => Color::YCbCr,
        }
    }

    /// The segment at `pos`: its marker and its payload.
    fn segment(&mut self) -> Result<(u8, &'a [u8]), Error> {
        let data = self.data;
        // A picture whose scans come one after the other ends with its end marker: without
        // it, nothing says that no scan is missing.
        if *data.get(self.pos).ok_or(Error::Truncated)? != 0xFF {
            return Err(Error::Malformed("jpeg: marker expected"));
        }
        while data.get(self.pos + 1) == Some(&0xFF) {
            self.pos += 1;
        }
        let marker = *data.get(self.pos + 1).ok_or(Error::Truncated)?;
        self.pos += 2;
        if matches!(marker, 0x01 | 0xD0..=0xD9) {
            return Ok((marker, &[]));
        }
        let len = data.get(self.pos..self.pos + 2).ok_or(Error::Truncated)?;
        let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
        if len < 2 {
            return Err(Error::Malformed("jpeg: segment length"));
        }
        let payload = data.get(self.pos + 2..self.pos + len).ok_or(Error::Truncated)?;
        self.pos += len;
        Ok((marker, payload))
    }

    /// Reads segments up to the next scan header or the end of the picture.
    pub(crate) fn next(&mut self, limits: &Limits) -> Result<Next, Error> {
        loop {
            let (marker, payload) = self.segment()?;
            match marker {
                0xD9 => return Ok(Next::End),
                0xD8 => return Err(Error::Malformed("jpeg: second start of image")),
                0xDA => return Ok(Next::Scan(self.scan(payload)?)),
                0xC0..=0xC2 => self.frame(marker, payload, limits)?,
                0xC4 => self.huffman(payload)?,
                0xDB => self.quantization(payload)?,
                0xDD => {
                    let &[hi, lo] = payload else {
                        return Err(Error::Malformed("jpeg: restart interval"));
                    };
                    self.restart = u32::from(u16::from_be_bytes([hi, lo]));
                }
                0xC3 | 0xC5..=0xC7 | 0xCD..=0xCF => {
                    return Err(Error::Unsupported("jpeg: lossless or hierarchical"))
                }
                0xC9..=0xCC => return Err(Error::Unsupported("jpeg: arithmetic coding")),
                0xDC => return Err(Error::Unsupported("jpeg: height stated after the scan")),
                0xE0 if payload.starts_with(b"JFIF\0") => self.jfif = true,
                0xE1 if payload.starts_with(b"Exif\0\0") => {
                    self.orientation = exif::orientation(&payload[6..]);
                }
                0xEE if payload.starts_with(b"Adobe") && payload.len() >= 12 => {
                    self.adobe = Some(payload[11]);
                }
                _ => {}
            }
        }
    }

    fn frame(&mut self, marker: u8, p: &[u8], limits: &Limits) -> Result<(), Error> {
        if self.framed {
            return Err(Error::Malformed("jpeg: second frame header"));
        }
        if p.len() < 6 {
            return Err(Error::Malformed("jpeg: frame header"));
        }
        if p[0] != 8 {
            return Err(Error::Unsupported("jpeg: sample precision"));
        }
        let height = u16::from_be_bytes([p[1], p[2]]);
        let width = u16::from_be_bytes([p[3], p[4]]);
        let ncomp = usize::from(p[5]);
        if height == 0 {
            return Err(Error::Unsupported("jpeg: height stated after the scan"));
        }
        if width == 0 || p.len() != 6 + 3 * ncomp {
            return Err(Error::Malformed("jpeg: frame header"));
        }
        match ncomp {
            1 | 3 => {}
            4 => return Err(Error::Unsupported("jpeg: four components")),
            _ => return Err(Error::Malformed("jpeg: components")),
        }
        limits.admit(u32::from(width), u32::from(height))?;
        for (i, c) in p[6..].as_chunks::<3>().0.iter().enumerate() {
            let (h, v, tq) = (usize::from(c[1] >> 4), usize::from(c[1] & 15), usize::from(c[2]));
            if h == 0 || v == 0 || h > 4 || v > 4 || tq > 3 {
                return Err(Error::Malformed("jpeg: frame header"));
            }
            if h > 2 || v > 2 {
                return Err(Error::Unsupported("jpeg: sampling factors"));
            }
            if self.comps[..i].iter().any(|other| other.id == c[0]) {
                return Err(Error::Malformed("jpeg: component named twice"));
            }
            self.comps[i] = Component { id: c[0], h, v, tq };
        }
        self.width = usize::from(width);
        self.height = usize::from(height);
        self.ncomp = ncomp;
        self.progressive = marker == 0xC2;
        self.framed = true;
        Ok(())
    }

    fn huffman(&mut self, mut p: &[u8]) -> Result<(), Error> {
        while !p.is_empty() {
            if p.len() < 17 {
                return Err(Error::Malformed("jpeg: huffman table"));
            }
            let (class, id) = (usize::from(p[0] >> 4), usize::from(p[0] & 15));
            let total: usize = p[1..17].iter().map(|&c| usize::from(c)).sum();
            if class > 1 || id > 3 || p.len() < 17 + total {
                return Err(Error::Malformed("jpeg: huffman table"));
            }
            let slot = class * 4 + id;
            self.huff[slot] = Huff::build(&p[1..17], &p[17..17 + total])?;
            self.huff_set[slot] = true;
            p = &p[17 + total..];
        }
        Ok(())
    }

    fn quantization(&mut self, mut p: &[u8]) -> Result<(), Error> {
        while !p.is_empty() {
            let (wide, id) = (p[0] >> 4, usize::from(p[0] & 15));
            let len = if wide == 1 { 128 } else { 64 };
            if wide > 1 || id > 3 || p.len() < 1 + len {
                return Err(Error::Malformed("jpeg: quantization table"));
            }
            for (i, &at) in ZIGZAG.iter().enumerate() {
                self.quant[id][usize::from(at)] = if wide == 1 {
                    u16::from_be_bytes([p[1 + 2 * i], p[2 + 2 * i]])
                } else {
                    u16::from(p[1 + i])
                };
            }
            self.quant_set[id] = true;
            p = &p[1 + len..];
        }
        Ok(())
    }

    fn scan(&self, p: &[u8]) -> Result<ScanHead, Error> {
        if !self.framed {
            return Err(Error::Malformed("jpeg: scan before the frame header"));
        }
        let ncomp = usize::from(*p.first().ok_or(Error::Malformed("jpeg: scan header"))?);
        if ncomp == 0 || ncomp > self.ncomp || p.len() != 4 + 2 * ncomp {
            return Err(Error::Malformed("jpeg: scan header"));
        }
        let mut comps = [(0, 0, 0); 3];
        for (i, c) in p[1..1 + 2 * ncomp].as_chunks::<2>().0.iter().enumerate() {
            let ci = self.comps[..self.ncomp]
                .iter()
                .position(|comp| comp.id == c[0])
                .ok_or(Error::Malformed("jpeg: scan names no component"))?;
            let (dc, ac) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if dc > 3 || ac > 3 || comps[..i].iter().any(|other| other.0 == ci) {
                return Err(Error::Malformed("jpeg: scan header"));
            }
            comps[i] = (ci, dc, ac);
        }
        let tail = &p[1 + 2 * ncomp..];
        Ok(ScanHead {
            ncomp,
            comps,
            ss: usize::from(tail[0]),
            se: usize::from(tail[1]),
            ah: u32::from(tail[2] >> 4),
            al: u32::from(tail[2] & 15),
            data: self.pos,
        })
    }
}

/// The headers only. The size is the stored one; the caller turns it.
pub(crate) fn probe(bytes: &[u8], limits: &Limits) -> Result<Info, Error> {
    let (head, _) = Head::parse(bytes, limits)?;
    Ok(Info {
        format: Format::Jpeg,
        width: head.width as u32,
        height: head.height as u32,
        alpha: false,
        orientation: head.orientation,
        progressive: head.progressive,
    })
}
