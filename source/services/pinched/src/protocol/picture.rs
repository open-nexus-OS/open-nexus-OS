// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the picture kinds on the broker's wire (RFC-0123 §3): what a probe answers, why
//! a picture is refused, and the parameters of a decode — the size the whole picture is
//! brought to and the window of it to write.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `protocol::tests`; pinched-worker tests/jobs.rs

use super::{u32_at, PIXELS_OFFSET};

/// The flags a picture probe answers in `c`.
pub mod picture_flags {
    /// Bits 0..4: the format (1 PNG, 2 JPEG).
    pub const FORMAT_MASK: u32 = 0xF;
    pub const FORMAT_PNG: u32 = 1;
    pub const FORMAT_JPEG: u32 = 2;
    /// The picture has an alpha channel.
    pub const ALPHA: u32 = 1 << 4;
    /// The file decodes in several passes (its working set grows with the picture).
    pub const PROGRESSIVE: u32 = 1 << 5;
    /// Bits 8..12: the orientation the file states (1..=8), already applied to `a, b`.
    pub const ORIENTATION_SHIFT: u32 = 8;
}

/// Why a picture was refused (`a` of [`STATUS_BAD_INPUT`]).
pub mod picture_reason {
    pub const NOT_A_PICTURE: u32 = 1;
    pub const MALFORMED: u32 = 2;
    pub const TOO_LARGE: u32 = 3;
    pub const UNSUPPORTED: u32 = 4;
    /// The request names a size or a window the picture does not have.
    pub const BAD_REQUEST: u32 = 5;
    /// The job's object is smaller than the pixels asked for.
    pub const NO_ROOM: u32 = 6;
}

/// The parameters of [`JOB_PICTURE_DECODE`]: the size the WHOLE picture is brought to and the
/// window of that scaled picture to write — a fitted picture is the whole window, a tile a
/// part of it, cut from one scaled picture so tiles meet without a seam.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PictureDecode {
    pub source: u32,
    /// The box the picture is fitted into, or with `exact` the scaled picture's very size.
    pub width: u32,
    pub height: u32,
    pub exact: bool,
    /// `(x, y, w, h)` in the scaled picture; `None`: all of it.
    pub window: Option<(u32, u32, u32, u32)>,
}

impl PictureDecode {
    pub const LEN: usize = 32;
    const FLAG_EXACT: u32 = 1;
    const FLAG_WINDOW: u32 = 2;

    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let (x, y, w, h) = self.window.unwrap_or((0, 0, 0, 0));
        let flags = if self.exact { Self::FLAG_EXACT } else { 0 }
            | if self.window.is_some() { Self::FLAG_WINDOW } else { 0 };
        let mut out = [0u8; Self::LEN];
        for (i, value) in
            [self.source, self.width, self.height, flags, x, y, w, h].iter().enumerate()
        {
            out[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    #[must_use]
    pub fn decode(params: &[u8]) -> Option<Self> {
        if params.len() != Self::LEN {
            return None;
        }
        let flags = u32_at(params, 12)?;
        if flags & !(Self::FLAG_EXACT | Self::FLAG_WINDOW) != 0 {
            return None;
        }
        let window =
            (u32_at(params, 16)?, u32_at(params, 20)?, u32_at(params, 24)?, u32_at(params, 28)?);
        Some(Self {
            source: u32_at(params, 0)?,
            width: u32_at(params, 4)?,
            height: u32_at(params, 8)?,
            exact: flags & Self::FLAG_EXACT != 0,
            window: (flags & Self::FLAG_WINDOW != 0).then_some(window),
        })
    }

    /// The bytes the job's object needs for an output of `width` by `height` pixels.
    #[must_use]
    pub fn object_len(width: u32, height: u32) -> Option<usize> {
        (width as usize).checked_mul(height as usize)?.checked_mul(4)?.checked_add(PIXELS_OFFSET)
    }
}
