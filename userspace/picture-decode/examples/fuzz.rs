// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The decoders' fuzz run (RFC-0123, "Invariants"): mutations of the conformance corpus,
//! decoded with random requests. A finding is a panic (an index out of bounds, an arithmetic
//! overflow — run it with overflow checks), a decode that does not end, or one that gives two
//! answers. The run is deterministic: a seed names it, a finding prints its iteration and
//! leaves its input behind.
//!
//! ```bash
//! CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true \
//!   cargo run -p picture-decode --example fuzz --release -- --minutes 10
//! ```

use picture_decode::{probe, Decode, Error, Limits, Rect, Serial, Step, Want};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ITERATION: AtomicU64 = AtomicU64::new(0);
static INPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// One to four edits of `src`: bits, bytes, lengths, cuts, copies, and a splice of `other`.
fn mutate(rng: &mut Rng, src: &[u8], other: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    for _ in 0..1 + rng.below(4) {
        if out.is_empty() {
            break;
        }
        // Half of the edits land where the headers and the tables are.
        let at =
            if rng.below(2) == 0 { rng.below(out.len().min(700)) } else { rng.below(out.len()) };
        match rng.below(9) {
            0 => out[at] ^= 1 << rng.below(8),
            1 => out[at] = [0, 0xFF, 0x7F, 0x80, 1, 0x10, 0xC4, 0xDA][rng.below(8)],
            2 => out[at] = rng.next() as u8,
            3 => out.truncate(at),
            4 => {
                let end = (at + 1 + rng.below(16)).min(out.len());
                out.drain(at..end);
            }
            5 => {
                let end = (at + 1 + rng.below(32)).min(out.len());
                let copy = out[at..end].to_vec();
                let to = rng.below(out.len());
                out.splice(to..to, copy);
            }
            6 => {
                let value = [0u16, 1, 2, 8, 64, 0x7FFF, 0xFFFF, 0x8000][rng.below(8)].to_be_bytes();
                if at + 1 < out.len() {
                    out[at..at + 2].copy_from_slice(&value);
                }
            }
            7 => {
                out.truncate(at);
                out.extend_from_slice(&other[rng.below(other.len().max(1)).min(other.len())..]);
            }
            _ => out[at] = out[at].wrapping_add(1),
        }
    }
    out
}

/// What a request gave: the pixels' checksum, or the refusal.
fn run(bytes: &[u8], want: &Want, limits: &Limits) -> Result<u64, Error> {
    let mut decode = Decode::new(bytes, want, limits)?;
    let (w, h) = decode.out_size();
    let stride = w as usize * 4;
    let mut out = vec![0u8; stride * h as usize];
    // A step reads at least one row, one scan's rows or one marker: more steps than the file
    // has bytes and the picture rows is a decode that does not end.
    let bound = bytes.len() + 2 * decode.info().height as usize + 1024;
    let mut steps = 0;
    while decode.step(&mut out, stride, &Serial)? != Step::Done {
        steps += 1;
        assert!(steps <= bound, "a decode that does not end: {steps} steps");
    }
    Ok(out
        .iter()
        .fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)))
}

fn request(rng: &mut Rng, bytes: &[u8], limits: &Limits) -> Want {
    let (w, h) = probe(bytes, limits).map_or((64, 64), |info| (info.width, info.height));
    let side = |rng: &mut Rng, full: u32| match rng.below(5) {
        0 => full,
        1 => full.div_ceil(2),
        2 => full.div_ceil(8),
        3 => 1 + rng.below(full as usize + 8) as u32,
        _ => rng.below(40) as u32,
    };
    let (sw, sh) = (side(rng, w), side(rng, h));
    match rng.below(4) {
        0 => Want::fit(sw, sh),
        1 => Want::exact(sw, sh),
        _ => {
            let (sw, sh) = (sw.clamp(1, w.max(1)), sh.clamp(1, h.max(1)));
            let x = rng.below(sw as usize) as u32;
            let y = rng.below(sh as usize) as u32;
            let window = Rect {
                x,
                y,
                w: 1 + rng.below((sw - x) as usize + 2) as u32,
                h: 1 + rng.below((sh - y) as usize + 2) as u32,
            };
            Want::tile(sw, sh, window)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse::<u64>().ok())
    };
    let seed = arg("--seed").unwrap_or(0x9E37_79B9_7F4A_7C15);
    let limit = arg("--iterations").unwrap_or(u64::MAX);
    let time = Duration::from_secs(arg("--minutes").map_or(30, |m| m * 60));
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut corpus: Vec<(String, Vec<u8>)> = Vec::new();
    for sub in [dir.clone(), dir.join("refused")] {
        let mut names: Vec<PathBuf> =
            std::fs::read_dir(&sub).expect("corpus").map(|e| e.expect("entry").path()).collect();
        names.sort();
        for path in names {
            if path.extension().is_some_and(|e| e == "png" || e == "jpg") {
                corpus.push((path.display().to_string(), std::fs::read(&path).expect("file")));
            }
        }
    }
    std::panic::set_hook(Box::new(|info| {
        let at = ITERATION.load(Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("picture-fuzz-{at}.bin"));
        let _ = std::fs::write(
            &path,
            &*INPUT.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        eprintln!("FINDING at iteration {at}: {info}\ninput: {}", path.display());
    }));

    // Small enough that a claimed size is refused before it costs time.
    let limits = Limits { max_dim: 4096, max_pixels: 1 << 20, max_work_bytes: 16 << 20 };
    let start = Instant::now();
    let mut rng = Rng(seed);
    let (mut decoded, mut refused, mut slowest) = (0u64, [0u64; 5], (Duration::ZERO, 0u64));
    let mut iteration = 0;
    while iteration < limit && start.elapsed() < time {
        ITERATION.store(iteration, Ordering::Relaxed);
        let (a, b) = (rng.below(corpus.len()), rng.below(corpus.len()));
        let bytes = mutate(&mut rng, &corpus[a].1, &corpus[b].1);
        INPUT.lock().expect("input").clone_from(&bytes);
        let want = request(&mut rng, &bytes, &limits);
        let began = Instant::now();
        let first = run(&bytes, &want, &limits);
        if began.elapsed() > slowest.0 {
            slowest = (began.elapsed(), iteration);
        }
        if iteration % 8 == 0 {
            assert_eq!(first, run(&bytes, &want, &limits), "a decode that gives two answers");
        }
        match first {
            Ok(_) => decoded += 1,
            Err(err) => {
                let class = ["malformed", "too_large", "unsupported", "bad_request"];
                let at = class.iter().position(|c| *c == err.class()).unwrap_or(4);
                refused[at] += 1;
            }
        }
        iteration += 1;
    }
    println!(
        "fuzz: seed={seed:#x} iterations={iteration} seconds={} decoded={decoded} malformed={} too_large={} unsupported={} bad_request={} other={} slowest_ms={} (iteration {})",
        start.elapsed().as_secs(),
        refused[0],
        refused[1],
        refused[2],
        refused[3],
        refused[4],
        slowest.0.as_millis(),
        slowest.1,
    );
}
