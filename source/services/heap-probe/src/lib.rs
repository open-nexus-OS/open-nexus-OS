// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]
#![no_std]

//! CONTEXT: what the heap probe asks for (TASK-0111 P0, ADR-0118) — pure figures, shared by the
//! probe itself (`main.rs`) and the launcher that decides how often it runs (execd). A process
//! reads its own limit and does what that limit lets it prove: every limited process is refused
//! its whole limit in one piece, and one whose limit is [`GROW_LIMIT`] or more grows its heap by
//! [`GROW_BYTES`]. No mode is passed: the limit is the mode.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests/plan.rs`

/// What the grown heap holds at once, every byte written.
pub const GROW_BYTES: u64 = 256 << 20;
/// One block of it: below the size that gets a mapping of its own, so the blocks come off the
/// heap's growth extents — the path an app's small allocations take.
pub const BLOCK_BYTES: usize = 512 << 10;
/// Blocks held at once.
pub const BLOCKS: usize = (GROW_BYTES / BLOCK_BYTES as u64) as usize;
/// The least limit under which the growth is asked for: the heap doubles, so its extents may
/// hold up to twice what is in use.
pub const GROW_LIMIT: u64 = 2 * GROW_BYTES;
/// The need the launcher declares for the probe, in the unit of a manifest's `memory_mib`.
pub const GROW_NEED_MIB: u32 = (GROW_LIMIT >> 20) as u32;
/// A machine with less memory than this does not run the growth: it would take most of it.
pub const GROW_RAM: u64 = 3 * GROW_BYTES;

/// The one request a process with `limit` must be refused: its whole limit, while it already
/// pays for its own `.bss` and stack. `None`: it has no limit, so there is nothing to refuse.
#[must_use]
pub fn refused_request(limit: u64) -> Option<usize> {
    if limit == u64::MAX {
        return None;
    }
    usize::try_from(limit).ok().filter(|bytes| *bytes != 0 && *bytes <= isize::MAX as usize)
}

/// Whether a process with `limit` proves the growth.
#[must_use]
pub fn grows(limit: u64) -> bool {
    limit != u64::MAX && limit >= GROW_LIMIT
}

/// How the launcher runs the probe on a machine with `ram` bytes whose undeclared apps get
/// `default_limit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Growth {
    /// The machine is too small for it.
    Skipped,
    /// The undeclared app's limit already allows it: one process proves both.
    ByDefault,
    /// A second process, whose need is declared ([`GROW_NEED_MIB`]).
    Declared,
}

/// Which process proves the growth.
#[must_use]
pub fn growth(ram: u64, default_limit: u64) -> Growth {
    if ram < GROW_RAM {
        Growth::Skipped
    } else if grows(default_limit) {
        Growth::ByDefault
    } else {
        Growth::Declared
    }
}
