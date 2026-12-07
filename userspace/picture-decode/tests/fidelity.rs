// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What a decode to a size is (RFC-0123 §1, §2): windows of one scaled picture meet without a
//! seam (each is the whole, cut), a scaled decode is the area average of the full one (a
//! JPEG's reduced transforms give the mean block by block), a picture is never enlarged, the steps report rows that are final, and a picture decoded in
//! one pass takes memory for a batch of rows, not for its height.

mod common;

use common::{file, Threads};
use picture_decode::{decode, Decode, Limits, Rect, Serial, Step, Want};

const PICTURES: [&str; 12] = [
    "big420.jpg",
    "big422p.jpg",
    "big444r.jpg",
    "big440.jpg",
    "biggray.jpg",
    "wide420p.jpg",
    "luma_low.jpg",
    "exif6.jpg",
    "exif7.jpg",
    "z_best.png",
    "rgba8i.png",
    "pal4n.png",
];

fn size_of(name: &str) -> (u32, u32) {
    let info = picture_decode::probe(&file(name), &Limits::default()).expect(name);
    (info.width, info.height)
}

#[test]
fn windows_of_a_scaled_picture_are_the_whole_cut_in_pieces() {
    let limits = Limits::default();
    for name in PICTURES {
        let bytes = file(name);
        let (pw, ph) = size_of(name);
        // The picture's own size, and sizes that are no simple fraction of it.
        for (num, den) in [(1, 1), (7, 10), (1, 2), (3, 10), (1, 9)] {
            let (w, h) = ((pw * num / den).max(1), (ph * num / den).max(1));
            let (_, _, whole) = decode(&bytes, &Want::exact(w, h), &limits, &Serial).expect(name);
            let (cx, cy) = ((w / 3).max(1).min(w), (h * 2 / 5).max(1).min(h));
            let windows = [
                Rect { x: 0, y: 0, w: cx, h: cy },
                Rect { x: cx, y: 0, w: w - cx, h: cy },
                Rect { x: 0, y: cy, w: cx, h: h - cy },
                Rect { x: cx, y: cy, w: w - cx, h: h - cy },
                Rect { x: w / 2, y: h / 2, w: 1, h: 1 },
            ];
            for window in windows.into_iter().filter(|r| r.w > 0 && r.h > 0) {
                let (tw, th, tile) =
                    decode(&bytes, &Want::tile(w, h, window), &limits, &Threads(2)).expect(name);
                assert_eq!((tw, th), (window.w, window.h));
                for row in 0..th {
                    let at = (((window.y + row) * w + window.x) * 4) as usize;
                    let got = &tile[(row * tw * 4) as usize..((row + 1) * tw * 4) as usize];
                    assert_eq!(
                        got,
                        &whole[at..at + got.len()],
                        "{name} {w}x{h} {window:?} row {row}"
                    );
                }
            }
        }
    }
}

/// The area average of `src` (`sw` x `sh`) at `dw` x `dh`, in floating point.
fn area_average(src: &[u8], (sw, sh): (u32, u32), (dw, dh): (u32, u32)) -> Vec<f64> {
    let mut out = vec![0.0; (dw * dh * 4) as usize];
    let (fx, fy) = (f64::from(sw) / f64::from(dw), f64::from(sh) / f64::from(dh));
    for ty in 0..dh {
        let (y0, y1) = (f64::from(ty) * fy, f64::from(ty + 1) * fy);
        for tx in 0..dw {
            let (x0, x1) = (f64::from(tx) * fx, f64::from(tx + 1) * fx);
            let mut sum = [0.0; 4];
            for sy in y0.floor() as u32..(y1.ceil() as u32).min(sh) {
                let wy = (y1.min(f64::from(sy + 1)) - y0.max(f64::from(sy))).max(0.0);
                for sx in x0.floor() as u32..(x1.ceil() as u32).min(sw) {
                    let wx = (x1.min(f64::from(sx + 1)) - x0.max(f64::from(sx))).max(0.0);
                    let at = ((sy * sw + sx) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += wx * wy * f64::from(src[at + c]);
                    }
                }
            }
            let at = ((ty * dw + tx) * 4) as usize;
            for c in 0..4 {
                out[at + c] = sum[c] / (fx * fy);
            }
        }
    }
    out
}

/// The largest difference.
fn largest(got: &[u8], want: &[f64]) -> f64 {
    got.iter().zip(want).map(|(&g, &w)| (f64::from(g) - w).abs()).fold(0.0, f64::max)
}

#[test]
fn a_scaled_png_is_the_area_average_of_the_full_decode() {
    let limits = Limits::default();
    for name in ["z_best.png", "rgba8n.png", "rgba16i.png", "pal8n.png"] {
        let bytes = file(name);
        let (pw, ph) = size_of(name);
        let (_, _, full) = decode(&bytes, &Want::exact(pw, ph), &limits, &Serial).expect(name);
        for (w, h) in [(pw / 2, ph / 2), (pw * 2 / 3, ph * 2 / 3), (7, 5), (1, 1), (pw, 3)] {
            let (w, h) = (w.max(1), h.max(1));
            let (_, _, got) = decode(&bytes, &Want::exact(w, h), &limits, &Serial).expect(name);
            let max = largest(&got, &area_average(&full, (pw, ph), (w, h)));
            assert!(max <= 1.0, "{name} at {w}x{h}: off by {max}");
        }
    }
}

#[test]
fn a_reduced_jpeg_is_the_mean_of_the_full_decode_block_by_block() {
    // At a half, a quarter and an eighth a sample is the mean of the 2x2, 4x4 or 8x8 samples
    // the full transform gives. Judged on a gray picture: with colour the mean is taken before
    // the conversion, and a chroma sampled at half the rate is transformed at the size it
    // needs instead of being brought up and averaged down again — that is the reference's
    // reduced decode, which the conformance corpus pins byte for byte.
    let limits = Limits::default();
    let bytes = file("biggray.jpg");
    let (pw, ph) = size_of("biggray.jpg");
    let (_, _, full) = decode(&bytes, &Want::exact(pw, ph), &limits, &Serial).expect("full");
    for den in [2u32, 4, 8] {
        let (w, h) = (pw.div_ceil(den), ph.div_ceil(den));
        let (_, _, got) =
            decode(&bytes, &Want::exact(w, h), &limits, &Threads(4)).expect("reduced");
        let mut all = Vec::new();
        // The last column and row hold the block's padding where the size is no multiple.
        for y in 0..ph / den {
            for x in 0..pw / den {
                let mut sum = 0u32;
                for sy in y * den..(y + 1) * den {
                    for sx in x * den..(x + 1) * den {
                        sum += u32::from(full[((sy * pw + sx) * 4) as usize]);
                    }
                }
                let mean = f64::from(sum) / f64::from(den * den);
                all.push((f64::from(got[((y * w + x) * 4) as usize]) - mean).abs());
            }
        }
        all.sort_by(f64::total_cmp);
        let (max, p99) = (all[all.len() - 1], all[all.len() * 99 / 100]);
        // A full sample is rounded and clamped before it is averaged, a reduced one after.
        assert!(p99 <= 1.0 && max <= 3.0, "1/{den}: 99 of 100 within {p99}, largest {max}");
    }
}

#[test]
fn a_picture_is_fitted_and_never_enlarged() {
    let limits = Limits::default();
    let bytes = file("big420.jpg");
    let fit = |w, h| Decode::new(&bytes, &Want::fit(w, h), &limits).expect("fit").out_size();
    assert_eq!(fit(100, 100), (48, 100));
    assert_eq!(fit(100, 1000), (100, 207));
    assert_eq!(fit(u32::MAX, u32::MAX), (300, 620));
    assert_eq!(fit(1, 1), (1, 1));
    let exact = Decode::new(&bytes, &Want::exact(5000, 10), &limits).expect("exact").out_size();
    assert_eq!(exact, (300, 10));
    // A turned picture is fitted as it is shown.
    let turned = file("exif6.jpg");
    assert_eq!(
        Decode::new(&turned, &Want::fit(12, 100), &limits).expect("fit").out_size(),
        (12, 20)
    );
}

#[test]
fn the_rows_a_step_reports_are_final() {
    let limits = Limits::default();
    for name in ["big420.jpg", "z_best.png", "big444r.jpg"] {
        let bytes = file(name);
        let want = Want::fit(200, 400);
        let (w, h, whole) = decode(&bytes, &want, &limits, &Serial).expect(name);
        let mut decode = Decode::new(&bytes, &want, &limits).expect(name);
        let mut out = vec![0u8; (w * h * 4) as usize];
        let mut steps = 0;
        let mut last = 0;
        loop {
            match decode.step(&mut out, (w * 4) as usize, &Serial).expect(name) {
                Step::More { rows } => {
                    assert!(rows >= last && rows <= h);
                    let final_bytes = (rows * w * 4) as usize;
                    assert_eq!(
                        &out[..final_bytes],
                        &whole[..final_bytes],
                        "{name} after {rows} rows"
                    );
                    last = rows;
                    steps += 1;
                }
                Step::Done => break,
            }
            assert!(steps < 10_000, "{name}: a decode ends");
        }
        assert!(steps >= 1, "{name}: a caller can stop between steps ({steps})");
        assert_eq!(out, whole);
        // A wider stride leaves the bytes between the rows alone.
        let stride = (w * 4 + 12) as usize;
        let mut padded = vec![0xA5u8; stride * h as usize];
        let mut decode = Decode::new(&bytes, &want, &limits).expect(name);
        while decode.step(&mut padded, stride, &Serial).expect(name) != Step::Done {}
        for (row, line) in padded.chunks(stride).enumerate() {
            let at = row * (w * 4) as usize;
            assert_eq!(&line[..(w * 4) as usize], &whole[at..at + (w * 4) as usize]);
            assert!(line[(w * 4) as usize..].iter().all(|&b| b == 0xA5));
        }
    }
}

#[test]
fn a_picture_decoded_in_one_pass_takes_memory_for_a_batch_not_for_its_height() {
    let limits = Limits::default();
    let peak = |name: &str, want: Want| {
        let bytes = file(name);
        let mut decode = Decode::new(&bytes, &want, &limits).expect(name);
        let (w, h) = decode.out_size();
        let mut out = vec![0u8; (w * h * 4) as usize];
        while decode.step(&mut out, (w * 4) as usize, &Serial).expect(name) != Step::Done {}
        decode.peak_work_bytes()
    };
    let all = Want::fit(u32::MAX, u32::MAX);
    // 300 x 620: the pixels alone are 744 kB.
    let baseline = peak("big420.jpg", all);
    assert!(baseline < 400 << 10, "baseline: {baseline}");
    // A window takes what its columns take.
    let tile = peak("big420.jpg", Want::tile(300, 620, Rect { x: 100, y: 300, w: 64, h: 64 }));
    assert!(tile < baseline / 2, "tile: {tile} of {baseline}");
    // At an eighth, less again.
    let eighth = peak("big420.jpg", Want::fit(38, 78));
    assert!(eighth < baseline / 8, "eighth: {eighth} of {baseline}");
    // A PNG: the inflater's window and two scanlines.
    let png = peak("z_best.png", all);
    assert!(png < 48 << 10, "png: {png}");
    // The exceptions are counted: a progressive picture keeps its coefficients.
    let progressive = peak("big422p.jpg", all);
    assert!(progressive > baseline, "progressive: {progressive}");
}
