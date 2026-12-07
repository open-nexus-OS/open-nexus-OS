// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The decoders' cost table (RFC-0123, "Proof"): the reference sizes decoded the ways the
//! runtime asks — fitted into the Images window, as a thumbnail, whole, one tile at full
//! size — on one thread and on eight. The pictures are written by
//! `tests/corpus/make.py --bench <dir>`.
//!
//! ```bash
//! cargo run -p picture-decode --example bench --release -- <dir>
//! ```

use picture_decode::{probe, Bands, Decode, Limits, Rect, Serial, Step, Want};
use std::time::Instant;

/// Bands on scoped threads: what the worker's pool does, with a thread start per band.
struct Threads(usize);

impl Bands for Threads {
    fn run(
        &self,
        rows: &mut [u8],
        stride: usize,
        band_rows: usize,
        band: &(dyn Fn(usize, &mut [u8]) + Sync),
    ) {
        let band_rows = band_rows.max(1);
        let mut chunks: Vec<(usize, &mut [u8])> = rows
            .chunks_mut(stride * band_rows)
            .enumerate()
            .map(|(i, c)| (i * band_rows, c))
            .collect();
        while !chunks.is_empty() {
            let take = chunks.len().min(self.0);
            let wave: Vec<(usize, &mut [u8])> = chunks.drain(..take).collect();
            std::thread::scope(|scope| {
                for (first, chunk) in wave {
                    scope.spawn(move || band(first, chunk));
                }
            });
        }
    }
}

/// The best of three: milliseconds, and the decoder's peak memory in kB.
fn time(bytes: &[u8], want: &Want, bands: &dyn Bands) -> Option<(f64, usize)> {
    let limits = Limits { max_work_bytes: 256 << 20, ..Limits::default() };
    let mut best = f64::MAX;
    let mut peak = 0;
    for _ in 0..3 {
        let began = Instant::now();
        let mut decode = Decode::new(bytes, want, &limits).ok()?;
        let (w, h) = decode.out_size();
        let mut out = vec![0u8; w as usize * h as usize * 4];
        while decode.step(&mut out, w as usize * 4, bands).ok()? != Step::Done {}
        best = best.min(began.elapsed().as_secs_f64() * 1000.0);
        peak = decode.peak_work_bytes() / 1024;
    }
    Some((best, peak))
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: bench <dir of pictures>");
    let mut paths: Vec<_> =
        std::fs::read_dir(&dir).expect("dir").map(|e| e.expect("entry").path()).collect();
    paths.sort();
    println!("| picture | size | file kB | request | out | 1 thread ms | 8 threads ms | work kB |");
    println!("| --- | --- | --- | --- | --- | --- | --- | --- |");
    for path in paths {
        let bytes = std::fs::read(&path).expect("file");
        let Ok(info) = probe(&bytes, &Limits::default()) else { continue };
        let (w, h) = (info.width, info.height);
        let tile = Rect { x: w / 2 - 256, y: h / 2 - 256, w: 512, h: 512 };
        let requests = [
            ("an eighth", Want::exact(w.div_ceil(8), h.div_ceil(8))),
            ("a quarter", Want::exact(w.div_ceil(4), h.div_ceil(4))),
            ("a half", Want::exact(w.div_ceil(2), h.div_ceil(2))),
            ("fit 870x580", Want::fit(870, 580)),
            ("thumbnail 160", Want::fit(160, 160)),
            ("whole", Want::fit(u32::MAX, u32::MAX)),
            ("tile 512 at 1:1", Want::tile(w, h, tile)),
            (
                "tile 512 at 1:2",
                Want::tile(w / 2, h / 2, Rect { x: w / 4 - 256, y: h / 4 - 256, ..tile }),
            ),
        ];
        for (label, want) in requests {
            let Some((one, peak)) = time(&bytes, &want, &Serial) else {
                println!(
                    "| {} | {w}x{h} | {} | {label} | refused | | | |",
                    name(&path),
                    bytes.len() / 1024
                );
                continue;
            };
            let eight = time(&bytes, &want, &Threads(8)).map_or(0.0, |t| t.0);
            let out = Decode::new(&bytes, &want, &Limits::default())
                .map(|d| d.out_size())
                .unwrap_or((0, 0));
            println!(
                "| {} | {w}x{h} | {} | {label} | {}x{} | {one:.1} | {eight:.1} | {peak} |",
                name(&path),
                bytes.len() / 1024,
                out.0,
                out.1,
            );
        }
    }
}

fn name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}
