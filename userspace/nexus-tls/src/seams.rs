// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The two seams everything host/OS-specific comes through (RFC-0129 §Seams): entropy and time.
//! The library never reaches for a randomness source or a clock of its own.

/// Entropy failed: the caller's source could not fill the buffer. A handshake that sees this
/// aborts; there is no fallback and no retry with weaker data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntropyError;

/// The single source of every secret scalar and every random field of a handshake.
pub trait Entropy: Send + Sync {
    /// Fill `out` completely, or fail.
    fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError>;
}

/// Trusted time, in seconds since the Unix epoch. `None` means there is no trusted time and every
/// handshake is refused before a byte reaches the network.
pub trait Clock: Send + Sync {
    fn unix_now(&self) -> Option<u64>;
}
