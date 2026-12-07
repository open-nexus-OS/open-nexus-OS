// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the picture jobs (RFC-0123 §3) as functions of bytes — a file's bytes in, a job
//! header and pixels out. `probe` reads the headers; `decode` runs the decoder's steps into
//! the job's pixel area and asks between two steps whether the job was cancelled, so a
//! cancel takes effect within one chunk. A refusal is a reason the runtime can show; the
//! decoder's own words stay in this process.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/jobs.rs

use picture_decode::{Bands, Decode, Error, Format, Limits, Rect, Step, Want};
use pinched::protocol::{
    picture_flags as flags, picture_reason as reason, Header, PictureDecode, STATUS_BAD_INPUT,
    STATUS_CANCELLED, STATUS_MALFORMED, STATUS_OK,
};

/// The worker's bounds. Its heap is 64 MiB, of which the decoder's working set may take
/// this much (a file's bytes are mapped, never copied onto it).
pub const LIMITS: Limits =
    Limits { max_dim: Limits::HARD_MAX_DIM, max_pixels: 128_000_000, max_work_bytes: 48 << 20 };

fn refused(error: &Error) -> Header {
    let why = match error {
        Error::NotAPicture => reason::NOT_A_PICTURE,
        Error::Malformed(_) | Error::Truncated | Error::BadChecksum => reason::MALFORMED,
        Error::TooLarge | Error::OutOfMemory => reason::TOO_LARGE,
        Error::Unsupported(_) => reason::UNSUPPORTED,
        Error::BadRequest => reason::BAD_REQUEST,
    };
    Header { status: STATUS_BAD_INPUT, a: why, ..Header::default() }
}

/// `JOB_PICTURE_PROBE`: the picture's size as shown and its flags.
#[must_use]
pub fn probe(file: &[u8]) -> Header {
    match picture_decode::probe(file, &LIMITS) {
        Ok(info) => {
            let format = match info.format {
                Format::Png => flags::FORMAT_PNG,
                Format::Jpeg => flags::FORMAT_JPEG,
            };
            let c = format
                | if info.alpha { flags::ALPHA } else { 0 }
                | if info.progressive { flags::PROGRESSIVE } else { 0 }
                | (u32::from(info.orientation) << flags::ORIENTATION_SHIFT);
            Header { status: STATUS_OK, a: info.width, b: info.height, c, d: 0 }
        }
        Err(error) => refused(&error),
    }
}

/// `JOB_PICTURE_DECODE`: `file` decoded as `params` ask, into `pixels` (the job object's
/// bytes from its pixel offset on). `cancelled` is asked between two chunks.
pub fn decode(
    file: &[u8],
    params: &[u8],
    pixels: &mut [u8],
    cancelled: &dyn Fn() -> bool,
    bands: &dyn Bands,
) -> Header {
    let Some(ask) = PictureDecode::decode(params) else {
        return Header::of(STATUS_MALFORMED);
    };
    let want = Want {
        width: ask.width,
        height: ask.height,
        exact: ask.exact,
        window: ask.window.map(|(x, y, w, h)| Rect { x, y, w, h }),
    };
    let mut decode = match Decode::new(file, &want, &LIMITS) {
        Ok(decode) => decode,
        Err(error) => return refused(&error),
    };
    let (width, height) = decode.out_size();
    let stride = width as usize * 4;
    if pixels.len() < stride * height as usize {
        return Header { status: STATUS_BAD_INPUT, a: reason::NO_ROOM, ..Header::default() };
    }
    loop {
        if cancelled() {
            return Header::of(STATUS_CANCELLED);
        }
        match decode.step(pixels, stride, bands) {
            Ok(Step::More { .. }) => {}
            Ok(Step::Done) => break,
            Err(error) => return refused(&error),
        }
    }
    let info = decode.info();
    Header {
        status: STATUS_OK,
        a: width,
        b: height,
        c: info.width.min(0xFFFF) | (info.height.min(0xFFFF) << 16),
        d: u32::try_from(decode.peak_work_bytes() / 1024).unwrap_or(u32::MAX),
    }
}
