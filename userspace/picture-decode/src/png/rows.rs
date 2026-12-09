// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a PNG scanline on its way to pixels — the filter undone against the line above
//! (PNG §9), then every colour type and bit depth expanded to BGRA with alpha premultiplied
//! (rounded to nearest). Sixteen-bit samples keep their high byte; `tRNS` makes one colour or
//! a palette's entries transparent.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (each filter, premultiply); the PNG conformance corpus

use super::{Header, Trns};
use crate::Error;

/// `value * alpha / 255`, rounded to nearest.
#[inline]
pub(crate) const fn premul(value: u8, alpha: u8) -> u8 {
    let t = value as u32 * alpha as u32 + 128;
    ((t + (t >> 8)) >> 8) as u8
}

#[inline]
fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    let (a, b, c) = (i32::from(left), i32::from(up), i32::from(up_left));
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        up_left
    }
}

/// Undoes `filter` on `cur` in place; `prev` is the unfiltered line above (zeroes above the
/// first), `unit` the bytes of one pixel (at least 1).
pub(crate) fn unfilter(filter: u8, cur: &mut [u8], prev: &[u8], unit: usize) -> Result<(), Error> {
    let len = cur.len();
    match filter {
        0 => {}
        1 => {
            for i in unit..len {
                cur[i] = cur[i].wrapping_add(cur[i - unit]);
            }
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(p);
            }
        }
        3 => {
            for i in 0..unit.min(len) {
                cur[i] = cur[i].wrapping_add(prev[i] >> 1);
            }
            for i in unit..len {
                let mean = (u16::from(cur[i - unit]) + u16::from(prev[i])) >> 1;
                cur[i] = cur[i].wrapping_add(mean as u8);
            }
        }
        4 => {
            for i in 0..unit.min(len) {
                cur[i] = cur[i].wrapping_add(prev[i]);
            }
            for i in unit..len {
                let predicted = paeth(cur[i - unit], prev[i], prev[i - unit]);
                cur[i] = cur[i].wrapping_add(predicted);
            }
        }
        _ => return Err(Error::Malformed("png: filter type")),
    }
    Ok(())
}

/// What one pass over a picture needs to turn samples into pixels.
pub(crate) struct Expand<'p> {
    pub(crate) header: &'p Header,
    /// Palette entries as premultiplied BGRA; `entries` of them are defined.
    pub(crate) palette: &'p [[u8; 4]; 256],
    pub(crate) entries: usize,
    pub(crate) trns: Trns,
}

impl Expand<'_> {
    /// Pixels `x0 .. x0 + out.len() / 4` of the unfiltered `line` as premultiplied BGRA.
    pub(crate) fn run(&self, line: &[u8], x0: usize, out: &mut [u8]) -> Result<(), Error> {
        let depth = usize::from(self.header.depth);
        let pixels = out.as_chunks_mut::<4>().0.iter_mut().enumerate().map(|(i, px)| (x0 + i, px));
        match (self.header.color, depth) {
            (0, 1 | 2 | 4) => {
                let scale = [0u8, 255, 85, 0, 17][depth];
                for (x, px) in pixels {
                    let v = packed(line, x, depth);
                    let gray = v * scale;
                    let clear = self.trns == Trns::Gray(u16::from(v));
                    px.copy_from_slice(&if clear { [0; 4] } else { [gray, gray, gray, 255] });
                }
            }
            (0, 8) => {
                for (x, px) in pixels {
                    let gray = line[x];
                    let clear = self.trns == Trns::Gray(u16::from(gray));
                    px.copy_from_slice(&if clear { [0; 4] } else { [gray, gray, gray, 255] });
                }
            }
            (0, 16) => {
                for (x, px) in pixels {
                    let gray = line[x * 2];
                    let full = u16::from_be_bytes([line[x * 2], line[x * 2 + 1]]);
                    let clear = self.trns == Trns::Gray(full);
                    px.copy_from_slice(&if clear { [0; 4] } else { [gray, gray, gray, 255] });
                }
            }
            (2, 8) => {
                for (x, px) in pixels {
                    let s = &line[x * 3..x * 3 + 3];
                    let key = Trns::Rgb(u16::from(s[0]), u16::from(s[1]), u16::from(s[2]));
                    px.copy_from_slice(&if self.trns == key {
                        [0; 4]
                    } else {
                        [s[2], s[1], s[0], 255]
                    });
                }
            }
            (2, 16) => {
                for (x, px) in pixels {
                    let s = &line[x * 6..x * 6 + 6];
                    let key = Trns::Rgb(
                        u16::from_be_bytes([s[0], s[1]]),
                        u16::from_be_bytes([s[2], s[3]]),
                        u16::from_be_bytes([s[4], s[5]]),
                    );
                    px.copy_from_slice(&if self.trns == key {
                        [0; 4]
                    } else {
                        [s[4], s[2], s[0], 255]
                    });
                }
            }
            (3, 1 | 2 | 4 | 8) => {
                for (x, px) in pixels {
                    let index = usize::from(packed(line, x, depth));
                    if index >= self.entries {
                        return Err(Error::Malformed("png: palette index"));
                    }
                    px.copy_from_slice(&self.palette[index]);
                }
            }
            (4, 8 | 16) => {
                let step = depth / 4;
                for (x, px) in pixels {
                    let (gray, a) = (line[x * step], line[x * step + step / 2]);
                    let v = premul(gray, a);
                    px.copy_from_slice(&[v, v, v, a]);
                }
            }
            (6, 8 | 16) => {
                let step = depth / 8;
                for (x, px) in pixels {
                    let s = &line[x * 4 * step..];
                    let a = s[3 * step];
                    px.copy_from_slice(&[
                        premul(s[2 * step], a),
                        premul(s[step], a),
                        premul(s[0], a),
                        a,
                    ]);
                }
            }
            _ => return Err(Error::Malformed("png: colour type and depth")),
        }
        Ok(())
    }
}

/// Sample `x` of a line of `depth`-bit samples (`depth` 1, 2, 4 or 8), high bits first.
#[inline]
fn packed(line: &[u8], x: usize, depth: usize) -> u8 {
    if depth == 8 {
        return line[x];
    }
    let bit = x * depth;
    let shift = 8 - depth - (bit & 7);
    (line[bit >> 3] >> shift) & ((1u8 << depth) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_filter_restores_its_line() {
        let prev = [10u8, 20, 30, 40, 50, 60];
        let line = [1u8, 2, 3, 4, 5, 6];
        let mut sub = line;
        unfilter(1, &mut sub, &prev, 3).unwrap();
        assert_eq!(sub, [1, 2, 3, 5, 7, 9]);
        let mut up = line;
        unfilter(2, &mut up, &prev, 3).unwrap();
        assert_eq!(up, [11, 22, 33, 44, 55, 66]);
        let mut avg = line;
        unfilter(3, &mut avg, &prev, 3).unwrap();
        assert_eq!(avg, [6, 12, 18, 4 + (6 + 40) / 2, 5 + (12 + 50) / 2, 6 + (18 + 60) / 2]);
        let mut pth = line;
        unfilter(4, &mut pth, &prev, 3).unwrap();
        // First pixel: the line above. Then Paeth of (left, up, up-left).
        assert_eq!(&pth[..3], &[11, 22, 33]);
        assert_eq!(pth[3], 4 + paeth(11, 40, 10));
    }

    #[test]
    fn test_reject_an_unknown_filter() {
        assert!(unfilter(5, &mut [0u8; 4], &[0u8; 4], 1).is_err());
    }

    #[test]
    fn premultiply_rounds_to_nearest() {
        for value in 0..=255u8 {
            for alpha in 0..=255u8 {
                let exact = (u32::from(value) * u32::from(alpha) + 127) / 255;
                assert_eq!(u32::from(premul(value, alpha)), exact);
            }
        }
    }
}
