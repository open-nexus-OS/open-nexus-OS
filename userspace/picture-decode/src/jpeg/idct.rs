// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the inverse transforms of a JPEG block (RFC-0123 §1). At full size it is the
//! reference's accurate integer transform (Loeffler, Ligtenberg and Moschytz; 13-bit constants)
//! — the conformance corpus pins it byte for byte. At a half, a quarter and an eighth a block
//! yields 4x4, 2x2 or one sample: the **mean** of the 2x2, 4x4 or 8x8 samples the full transform
//! would give, computed from the coefficients directly (the mean of a cosine over a run of
//! samples is a cosine again). A decode at a reduced scale is therefore the area average of
//! the full decode, and costs a fraction of it.
//!
//! All arithmetic wraps: a coefficient a file invents may be anything, and the result of
//! nonsense is nonsense, never a panic. Samples leave clamped to 0..=255.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (flat blocks, against a floating-point transform, the
//!   reduced sizes against the mean of the full size); the JPEG conformance corpus

use core::num::Wrapping;

type W = Wrapping<i32>;

const CONST_BITS: usize = 13;
const PASS1_BITS: usize = 2;

const fn w(value: i32) -> W {
    Wrapping(value)
}

#[inline]
fn descale(x: W, bits: usize) -> W {
    (x + w(1 << (bits - 1))) >> bits
}

/// A sample: centred on 128, clamped.
#[inline]
fn sample(x: W) -> u8 {
    x.0.wrapping_add(128).clamp(0, 255) as u8
}

/// The 8-point transform of one row or column of dequantized values.
#[inline]
fn eight(v: [W; 8], shift: usize) -> [W; 8] {
    // Even part.
    let z1 = (v[2] + v[6]) * w(4433);
    let tmp2 = z1 + v[6] * w(-15137);
    let tmp3 = z1 + v[2] * w(6270);
    let tmp0 = (v[0] + v[4]) << CONST_BITS;
    let tmp1 = (v[0] - v[4]) << CONST_BITS;
    let (tmp10, tmp13) = (tmp0 + tmp3, tmp0 - tmp3);
    let (tmp11, tmp12) = (tmp1 + tmp2, tmp1 - tmp2);
    // Odd part.
    let (t0, t1, t2, t3) = (v[7], v[5], v[3], v[1]);
    let z5 = (t0 + t2 + t1 + t3) * w(9633);
    let z1 = (t0 + t3) * w(-7373);
    let z2 = (t1 + t2) * w(-20995);
    let z3 = (t0 + t2) * w(-16069) + z5;
    let z4 = (t1 + t3) * w(-3196) + z5;
    let t0 = t0 * w(2446) + z1 + z3;
    let t1 = t1 * w(16819) + z2 + z4;
    let t2 = t2 * w(25172) + z2 + z3;
    let t3 = t3 * w(12299) + z1 + z4;
    [
        descale(tmp10 + t3, shift),
        descale(tmp11 + t2, shift),
        descale(tmp12 + t1, shift),
        descale(tmp13 + t0, shift),
        descale(tmp13 - t0, shift),
        descale(tmp12 - t1, shift),
        descale(tmp11 - t2, shift),
        descale(tmp10 - t3, shift),
    ]
}

/// A full block: `coefs` in natural order, `quant` beside them, 8 rows of 8 samples to `out`.
pub(crate) fn full(coefs: &[i16], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    let coefs = &coefs[..64];
    let mut ws = [w(0); 64];
    for col in 0..8 {
        let at =
            |row: usize| w(i32::from(coefs[row * 8 + col])) * w(i32::from(quant[row * 8 + col]));
        if (1..8).all(|row| coefs[row * 8 + col] == 0) {
            let dc = at(0) << PASS1_BITS;
            for row in 0..8 {
                ws[row * 8 + col] = dc;
            }
            continue;
        }
        let column = eight(core::array::from_fn(at), CONST_BITS - PASS1_BITS);
        for row in 0..8 {
            ws[row * 8 + col] = column[row];
        }
    }
    for (row, line) in ws.as_chunks::<8>().0.iter().enumerate() {
        let values = eight(core::array::from_fn(|i| line[i]), CONST_BITS + PASS1_BITS + 3);
        let to = &mut out[row * stride..row * stride + 8];
        for (sample_out, value) in to.iter_mut().zip(values) {
            *sample_out = sample(value);
        }
    }
}

/// The means of two neighbours: four values from the eight of a row or column (the fifth —
/// index 4 — has no part in them).
#[inline]
fn four(v: [W; 8], shift: usize) -> [W; 4] {
    let tmp0 = v[0] << (CONST_BITS + 1);
    let tmp2 = v[2] * w(15137) + v[6] * w(-6270);
    let (tmp10, tmp12) = (tmp0 + tmp2, tmp0 - tmp2);
    let odd0 = v[7] * w(-1730) + v[5] * w(11893) + v[3] * w(-17799) + v[1] * w(8697);
    let odd2 = v[7] * w(-4176) + v[5] * w(-4926) + v[3] * w(7373) + v[1] * w(20995);
    [
        descale(tmp10 + odd2, shift),
        descale(tmp12 + odd0, shift),
        descale(tmp12 - odd0, shift),
        descale(tmp10 - odd2, shift),
    ]
}

/// A block at a half: 4 rows of 4 samples, each the mean of 2x2 of the full block.
pub(crate) fn half(coefs: &[i16], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    let coefs = &coefs[..64];
    let mut ws = [w(0); 32];
    for col in [0, 1, 2, 3, 5, 6, 7] {
        let at =
            |row: usize| w(i32::from(coefs[row * 8 + col])) * w(i32::from(quant[row * 8 + col]));
        let column = four(core::array::from_fn(at), CONST_BITS - PASS1_BITS + 1);
        for row in 0..4 {
            ws[row * 8 + col] = column[row];
        }
    }
    for (row, line) in ws.as_chunks::<8>().0.iter().enumerate() {
        let values = four(core::array::from_fn(|i| line[i]), CONST_BITS + PASS1_BITS + 3 + 1);
        let to = &mut out[row * stride..row * stride + 4];
        for (sample_out, value) in to.iter_mut().zip(values) {
            *sample_out = sample(value);
        }
    }
}

/// The rows and columns a quarter-size block is made of.
pub(crate) const QUARTER_LINES: [usize; 5] = [0, 1, 3, 5, 7];

/// The means of four neighbours: two values from `[v0, v1, v3, v5, v7]`.
#[inline]
fn two(v: [W; 5], shift: usize) -> [W; 2] {
    let tmp10 = v[0] << (CONST_BITS + 2);
    let odd = v[4] * w(-5906) + v[3] * w(6967) + v[2] * w(-10426) + v[1] * w(29692);
    [descale(tmp10 + odd, shift), descale(tmp10 - odd, shift)]
}

/// A block at a quarter: 2 rows of 2 samples, each the mean of 4x4 of the full block. `coefs`
/// holds the 5x5 coefficients of [`QUARTER_LINES`], row by row.
pub(crate) fn quarter(coefs: &[i16], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    let coefs = &coefs[..25];
    let mut ws = [[w(0); 5]; 2];
    for (c, &col) in QUARTER_LINES.iter().enumerate() {
        let at = |r: usize| {
            w(i32::from(coefs[r * 5 + c])) * w(i32::from(quant[QUARTER_LINES[r] * 8 + col]))
        };
        let column = two(core::array::from_fn(at), CONST_BITS - PASS1_BITS + 2);
        ws[0][c] = column[0];
        ws[1][c] = column[1];
    }
    for (row, line) in ws.iter().enumerate() {
        let values = two(*line, CONST_BITS + PASS1_BITS + 3 + 2);
        out[row * stride] = sample(values[0]);
        out[row * stride + 1] = sample(values[1]);
    }
}

/// A block at an eighth: the mean of the full block, from its first coefficient.
pub(crate) fn eighth(coefs: &[i16], quant: &[u16; 64], out: &mut [u8]) {
    out[0] = sample(descale(w(i32::from(coefs[0])) * w(i32::from(quant[0])), 3));
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    const ONES: [u16; 64] = [1; 64];

    fn reference(coefs: &[i16; 64]) -> [f64; 64] {
        let mut out = [0.0; 64];
        for y in 0..8 {
            for x in 0..8 {
                let mut sum = 0.0;
                for v in 0..8 {
                    for u in 0..8 {
                        let cu = if u == 0 { 0.5f64.sqrt() } else { 1.0 };
                        let cv = if v == 0 { 0.5f64.sqrt() } else { 1.0 };
                        let pi = core::f64::consts::PI;
                        sum += cu
                            * cv
                            * f64::from(coefs[v * 8 + u])
                            * ((2 * x + 1) as f64 * u as f64 * pi / 16.0).cos()
                            * ((2 * y + 1) as f64 * v as f64 * pi / 16.0).cos();
                    }
                }
                out[y * 8 + x] = sum / 4.0 + 128.0;
            }
        }
        out
    }

    /// Blocks of plausible coefficients: large at low frequencies, small at high ones.
    fn blocks() -> Vec<[i16; 64]> {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        (0..200)
            .map(|_| {
                core::array::from_fn(|i| {
                    let range = 600 / (1 + (i / 8 + i % 8) as i64 * 3);
                    ((next() % (2 * range as u64 + 1)) as i64 - range) as i16
                })
            })
            .collect()
    }

    #[test]
    fn a_flat_block_is_its_first_coefficient_over_eight() {
        let mut coefs = [0i16; 64];
        coefs[0] = 400;
        let mut out = [0u8; 64];
        full(&coefs, &ONES, &mut out, 8);
        assert!(out.iter().all(|&v| v == 178));
        let mut small = [0u8; 16];
        half(&coefs, &ONES, &mut small, 4);
        assert!(small.iter().all(|&v| v == 178));
        let mut compact = [0i16; 25];
        compact[0] = 400;
        quarter(&compact, &ONES, &mut small, 2);
        assert_eq!(&small[..4], &[178; 4]);
        eighth(&coefs, &ONES, &mut small);
        assert_eq!(small[0], 178);
    }

    #[test]
    fn the_full_transform_is_within_one_level_of_the_real_one() {
        for coefs in blocks() {
            let mut out = [0u8; 64];
            full(&coefs, &ONES, &mut out, 8);
            let want = reference(&coefs);
            for (got, want) in out.iter().zip(want) {
                let want = want.clamp(0.0, 255.0);
                assert!((f64::from(*got) - want).abs() <= 1.0, "{got} against {want}");
            }
        }
    }

    #[test]
    fn a_reduced_block_is_the_mean_of_the_full_one() {
        for coefs in blocks() {
            let want = reference(&coefs);
            let mean = |x0: usize, y0: usize, n: usize| {
                let mut sum = 0.0;
                for y in y0..y0 + n {
                    for x in x0..x0 + n {
                        sum += want[y * 8 + x];
                    }
                }
                (sum / (n * n) as f64).clamp(0.0, 255.0)
            };
            let mut out = [0u8; 16];
            half(&coefs, &ONES, &mut out, 4);
            for (i, got) in out.iter().enumerate() {
                let want = mean(i % 4 * 2, i / 4 * 2, 2);
                assert!((f64::from(*got) - want).abs() <= 1.0, "half {got} against {want}");
            }
            let mut compact = [0i16; 25];
            for (r, &row) in QUARTER_LINES.iter().enumerate() {
                for (c, &col) in QUARTER_LINES.iter().enumerate() {
                    compact[r * 5 + c] = coefs[row * 8 + col];
                }
            }
            quarter(&compact, &ONES, &mut out, 2);
            for (i, got) in out.iter().take(4).enumerate() {
                let want = mean(i % 2 * 4, i / 2 * 4, 4);
                assert!((f64::from(*got) - want).abs() <= 1.0, "quarter {got} against {want}");
            }
            eighth(&coefs, &ONES, &mut out);
            assert!((f64::from(out[0]) - mean(0, 0, 8)).abs() <= 1.0);
        }
    }
}
