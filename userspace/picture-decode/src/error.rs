// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: why a picture is refused (RFC-0123, "Failure model"). One value per cause a caller
//! acts on; the `&'static str` names the place for a log line and is never shown to a user.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/reject.rs

/// Why a decode was refused. Nothing is decoded partly: a refused picture leaves its output
/// unspecified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Neither a PNG nor a JPEG signature.
    NotAPicture,
    /// The file contradicts its format.
    Malformed(&'static str),
    /// The file ends inside its data.
    Truncated,
    /// A checksum of the file does not match its data.
    BadChecksum,
    /// The picture, or the memory its decode needs, is beyond the caller's limits.
    TooLarge,
    /// A variant of the format this decoder names and does not decode.
    Unsupported(&'static str),
    /// The allocator refused a buffer inside the limits.
    OutOfMemory,
    /// The request contradicts the picture (an empty region, an output too small).
    BadRequest,
}

impl Error {
    /// The reason's class as the open line writes it (`reason=`).
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::NotAPicture | Self::Malformed(_) | Self::Truncated | Self::BadChecksum => {
                "malformed"
            }
            Self::TooLarge | Self::OutOfMemory => "too_large",
            Self::Unsupported(_) => "unsupported",
            Self::BadRequest => "bad_request",
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotAPicture => f.write_str("not a picture"),
            Self::Malformed(what) => write!(f, "malformed: {what}"),
            Self::Truncated => f.write_str("truncated"),
            Self::BadChecksum => f.write_str("bad checksum"),
            Self::TooLarge => f.write_str("too large"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::OutOfMemory => f.write_str("out of memory"),
            Self::BadRequest => f.write_str("bad request"),
        }
    }
}
