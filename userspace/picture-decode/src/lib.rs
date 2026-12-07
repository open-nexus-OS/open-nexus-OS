// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the picture decoders of the OS (RFC-0123 §1): PNG and JPEG, written here, without
//! `unsafe` and without a dependency. A decode states the size the picture is shown at and the
//! window of it that is wanted; the decoder picks the coarsest native scale that covers the
//! size, resamples to it exactly and writes the window as premultiplied BGRA — the surface
//! format — in steps a caller may stop between. Its memory is bounded by the caller's [`Limits`] and does not grow with the
//! picture's height (the two exceptions — a progressive JPEG, an interlaced PNG — are counted
//! and refused beyond the limit). Whatever a file claims is bounded before it is used; a
//! malformed, truncated or oversized file is refused whole.
//!
//! These decoders parse untrusted bytes. They are linked by the broker's worker image only
//! (ADR-0074) — a process that holds a job's bytes and nothing else.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests per module; tests/conformance.rs (the corpus, byte-equal to its
//!   reference decodes), tests/reject.rs (`test_reject_*`), tests/fidelity.rs (scaled decodes,
//!   regions, bands equal serial); examples/fuzz.rs, examples/bench.rs
//!
//! PUBLIC API:
//!   - [`probe`]: the headers only — format, size as shown, alpha, orientation
//!   - [`Decode::new`] / [`Decode::step`] / [`decode`]: a window of the scaled picture, in steps
//!   - [`Want`]: the size (`fit` into a box, or exact) and the window (`tile`)
//!   - [`Limits`]: the caller's bounds; [`Bands`]: how a batch's rows are spread over threads
//!   - [`Error`]: one value per cause a caller acts on
//!
//! ADR: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod budget;
mod checksum;
mod error;
mod inflate;
mod jpeg;
mod orient;
mod png;
mod scale;

pub use error::Error;

use alloc::vec::Vec;
use budget::Budget;

/// The picture formats decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

/// What a picture's headers say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub format: Format,
    /// Width as shown (after the orientation's turn).
    pub width: u32,
    /// Height as shown.
    pub height: u32,
    /// Whether any pixel may be less than opaque.
    pub alpha: bool,
    /// The EXIF orientation, 1 to 8 (1: stored as shown).
    pub orientation: u8,
    /// A progressive JPEG or an interlaced PNG: its decode keeps more than rows.
    pub progressive: bool,
}

/// The caller's bounds, checked before anything is allocated.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The longest side, at most [`Limits::HARD_MAX_DIM`].
    pub max_dim: u32,
    pub max_pixels: u64,
    /// The decoder's own memory (its output is the caller's).
    pub max_work_bytes: usize,
}

impl Limits {
    /// No picture wider or higher than this is decoded, whatever the caller allows.
    pub const HARD_MAX_DIM: u32 = 32_768;

    pub(crate) fn admit(&self, width: u32, height: u32) -> Result<(), Error> {
        let max_dim = self.max_dim.min(Self::HARD_MAX_DIM);
        if width > max_dim
            || height > max_dim
            || u64::from(width) * u64::from(height) > self.max_pixels
        {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_dim: Self::HARD_MAX_DIM, max_pixels: 128_000_000, max_work_bytes: 64 << 20 }
    }
}

/// A rectangle of pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// What to decode: the size the whole picture is brought to, and the window of that scaled
/// picture to write. Windows of one size meet without a seam: they are cut from one picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    pub width: u32,
    pub height: u32,
    /// `false`: the largest size inside `width` x `height` that keeps the picture's shape.
    /// `true`: exactly `width` x `height`. Either is at most the picture's own size.
    pub exact: bool,
    /// `None`: the whole scaled picture.
    pub window: Option<Rect>,
}

impl Want {
    /// The whole picture, fitted into a box.
    #[must_use]
    pub const fn fit(width: u32, height: u32) -> Self {
        Self { width, height, exact: false, window: None }
    }

    /// The whole picture at exactly `width` x `height`.
    #[must_use]
    pub const fn exact(width: u32, height: u32) -> Self {
        Self { width, height, exact: true, window: None }
    }

    /// `window` of the picture brought to exactly `width` x `height`.
    #[must_use]
    pub const fn tile(width: u32, height: u32, window: Rect) -> Self {
        Self { width, height, exact: true, window: Some(window) }
    }
}

/// How a batch's rows are spread over threads. `run` calls `band(first_row, rows)` for
/// disjoint bands of whole rows covering `rows` (`stride` bytes a row), `band_rows` rows each
/// but the last — on as many threads as it has. The result does not depend on the cut.
pub trait Bands: Sync {
    fn run(
        &self,
        rows: &mut [u8],
        stride: usize,
        band_rows: usize,
        band: &(dyn Fn(usize, &mut [u8]) + Sync),
    );
}

/// One thread: the bands one after the other.
#[derive(Debug, Clone, Copy, Default)]
pub struct Serial;

impl Bands for Serial {
    fn run(
        &self,
        rows: &mut [u8],
        stride: usize,
        band_rows: usize,
        band: &(dyn Fn(usize, &mut [u8]) + Sync),
    ) {
        for (i, chunk) in rows.chunks_mut(stride * band_rows.max(1)).enumerate() {
            band(i * band_rows.max(1), chunk);
        }
    }
}

/// How far a decode is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// `rows` rows of the output are final; call [`Decode::step`] again.
    More {
        rows: u32,
    },
    Done,
}

/// The headers only: nothing is decoded.
pub fn probe(bytes: &[u8], limits: &Limits) -> Result<Info, Error> {
    let stored = if bytes.starts_with(&png::SIGNATURE) {
        png::probe(bytes, limits)?
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        jpeg::probe(bytes, limits)?
    } else {
        return Err(Error::NotAPicture);
    };
    Ok(shown(stored))
}

/// `stored` with its sizes as shown.
const fn shown(stored: Info) -> Info {
    if orient::transposes(stored.orientation) {
        Info { width: stored.height, height: stored.width, ..stored }
    } else {
        stored
    }
}

enum Kind<'a> {
    Png(png::Png<'a>),
    Jpeg(jpeg::Jpeg<'a>),
}

/// A decode in progress.
pub struct Decode<'a> {
    kind: Kind<'a>,
    info: Info,
    /// The window's size as shown.
    out: (u32, u32),
    /// The window's size as stored.
    stored_out: (u32, u32),
    /// The stored rows of a turned picture, until the last step turns them.
    turned: Vec<u8>,
    budget: Budget,
    done: bool,
}

impl<'a> Decode<'a> {
    /// States a decode of `bytes`; nothing is decoded yet.
    pub fn new(bytes: &'a [u8], want: &Want, limits: &Limits) -> Result<Self, Error> {
        let info = probe(bytes, limits)?;
        if want.width == 0 || want.height == 0 {
            return Err(Error::BadRequest);
        }
        let (sw, sh) = scaled_size(&info, want);
        let window = want.window.unwrap_or(Rect { x: 0, y: 0, w: sw, h: sh });
        let inside = window.w != 0
            && window.h != 0
            && window.x.checked_add(window.w).is_some_and(|right| right <= sw)
            && window.y.checked_add(window.h).is_some_and(|bottom| bottom <= sh);
        if !inside {
            return Err(Error::BadRequest);
        }
        let out = (window.w, window.h);
        let o = info.orientation;
        let stored_window = orient::to_stored(o, window, sw, sh);
        let stored_scaled = if orient::transposes(o) { (sh, sw) } else { (sw, sh) };
        let stored_out = (stored_window.w, stored_window.h);
        let mut budget = Budget::new(limits.max_work_bytes);
        let turned = if o == 1 {
            Vec::new()
        } else {
            budget.vec(stored_out.0 as usize * stored_out.1 as usize * 4)?
        };
        let kind = match info.format {
            Format::Png => {
                Kind::Png(png::Png::new(bytes, stored_scaled, stored_window, limits, &mut budget)?)
            }
            Format::Jpeg => Kind::Jpeg(jpeg::Jpeg::new(
                bytes,
                stored_scaled,
                stored_window,
                limits,
                &mut budget,
            )?),
        };
        Ok(Self { kind, info, out, stored_out, turned, budget, done: false })
    }

    /// The picture's headers.
    #[must_use]
    pub const fn info(&self) -> Info {
        self.info
    }

    /// The output's width and height.
    #[must_use]
    pub const fn out_size(&self) -> (u32, u32) {
        self.out
    }

    /// The most of its own memory the decode has held.
    #[must_use]
    pub const fn peak_work_bytes(&self) -> usize {
        self.budget.peak()
    }

    /// Decodes the next chunk into `out` (rows of `stride` bytes, premultiplied BGRA, top
    /// down). A turned picture's rows appear with the last step.
    pub fn step(
        &mut self,
        out: &mut [u8],
        stride: usize,
        bands: &dyn Bands,
    ) -> Result<Step, Error> {
        let (w, h) = (self.out.0 as usize, self.out.1 as usize);
        if stride < w * 4 || out.len() < stride * (h - 1) + w * 4 {
            return Err(Error::BadRequest);
        }
        if self.done {
            return Ok(Step::Done);
        }
        let turn = self.info.orientation != 1;
        let (sw, sh) = (self.stored_out.0 as usize, self.stored_out.1 as usize);
        let (target, target_stride): (&mut [u8], usize) =
            if turn { (&mut self.turned, sw * 4) } else { (&mut *out, stride) };
        let step = match &mut self.kind {
            Kind::Png(png) => png.step(target, target_stride, &mut self.budget)?,
            Kind::Jpeg(jpeg) => jpeg.step(target, target_stride, bands, &mut self.budget)?,
        };
        match step {
            Step::More { rows } => Ok(Step::More { rows: if turn { 0 } else { rows } }),
            Step::Done => {
                if turn {
                    orient::turn(self.info.orientation, &self.turned, sw, sh, out, stride);
                }
                self.done = true;
                Ok(Step::Done)
            }
        }
    }
}

/// The size `want` brings the whole picture to: never larger than the picture.
fn scaled_size(info: &Info, want: &Want) -> (u32, u32) {
    let (bw, bh) = (want.width.min(info.width), want.height.min(info.height));
    if want.exact {
        return (bw, bh);
    }
    let (pw, ph) = (u64::from(info.width), u64::from(info.height));
    let (bw, bh) = (u64::from(bw), u64::from(bh));
    // The side that limits keeps its box size, the other follows the shape.
    if pw * bh <= bw * ph {
        (((pw * bh + ph / 2) / ph).clamp(1, bw) as u32, bh as u32)
    } else {
        (bw as u32, ((ph * bw + pw / 2) / pw).clamp(1, bh) as u32)
    }
}

/// A whole decode in one call: the output's size and the rows in a new buffer (tight rows).
pub fn decode(
    bytes: &[u8],
    want: &Want,
    limits: &Limits,
    bands: &dyn Bands,
) -> Result<(u32, u32, Vec<u8>), Error> {
    let mut decode = Decode::new(bytes, want, limits)?;
    let (w, h) = decode.out_size();
    let len = (w as usize).checked_mul(h as usize * 4).ok_or(Error::TooLarge)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    out.resize(len, 0);
    while decode.step(&mut out, w as usize * 4, bands)? != Step::Done {}
    Ok((w, h, out))
}
