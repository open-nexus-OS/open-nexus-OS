// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a read may answer (RFC-0139). "No such key" is a fact
//! about the disk's store; statefsd says it for an enrolled key only when
//! the engine it asked IS the disk's store and the key lies outside every
//! range a damaged block may have taken. Otherwise the answer is
//! `UNAVAILABLE` (the disk has not answered: ask again, never "absent") or
//! `DAMAGED` (the key may have been lost). A value that is present is
//! always served. Pure decisions; the OS glue (`read_os.rs`) only carries
//! them out, and derives the backing from the engine's device, not a flag.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal)
//! TEST_COVERAGE: tests/read_gate_contract.rs (the whole table)

use statefs::protocol as proto;
use statefs::{JournalEngine, LostIntervals};
use storage::BlockDevice;

use crate::hardening::ENROLLED_PREFIXES;

/// What the engine that answers a request is backed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing {
    /// RAM, and the disk may still arrive: nothing in it is the store.
    Waiting,
    /// RAM for the rest of the boot (the window was lost).
    Ram,
    /// The disk's store.
    Disk,
}

impl Backing {
    /// `on_disk` = the engine's device is the remote block device;
    /// `wants_upgrade` = the upgrade window is still open.
    #[must_use]
    pub fn of(on_disk: bool, wants_upgrade: bool) -> Self {
        if on_disk {
            Self::Disk
        } else if wants_upgrade {
            Self::Waiting
        } else {
            Self::Ram
        }
    }
}

/// True for a key whose absence means something to its owner (a device
/// key, a boot record): the prefixes replay scans for envelopes.
#[must_use]
pub fn enrolled(key: &str) -> bool {
    ENROLLED_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// The answer to a `GET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GetAnswer {
    /// The value is there: serve it.
    Serve,
    /// `NOT_FOUND`: the key is not in the store.
    NotFound,
    /// `UNAVAILABLE` (13): the disk's store has not answered.
    Unavailable,
    /// `DAMAGED` (14): the key may have been in a block that is gone.
    Damaged,
}

impl GetAnswer {
    /// The wire status of a refusal (`None` for `Serve`).
    #[must_use]
    pub fn refusal(self) -> Option<u8> {
        match self {
            Self::Serve => None,
            Self::NotFound => Some(proto::STATUS_NOT_FOUND),
            Self::Unavailable => Some(proto::STATUS_UNAVAILABLE),
            Self::Damaged => Some(proto::STATUS_DAMAGED),
        }
    }
}

/// Decide a `GET` for `key`; `hit` says the engine holds a value for it.
#[must_use]
pub fn decide_get(backing: Backing, key: &str, hit: bool, lost: &LostIntervals) -> GetAnswer {
    match (backing, hit) {
        // Nothing in the waiting engine is the store, a hit included.
        (Backing::Waiting, _) => GetAnswer::Unavailable,
        (_, true) => GetAnswer::Serve,
        (Backing::Ram, false) if enrolled(key) => GetAnswer::Unavailable,
        (Backing::Disk, false) if enrolled(key) && lost.may_have_lost(key) => GetAnswer::Damaged,
        (_, false) => GetAnswer::NotFound,
    }
}

/// Decide a `LIST` / `LIST_FROM`: `Some(status)` refuses it.
#[must_use]
pub fn decide_list(backing: Backing) -> Option<u8> {
    match backing {
        Backing::Waiting => Some(proto::STATUS_UNAVAILABLE),
        Backing::Ram | Backing::Disk => None,
    }
}

/// Decide a `CHECKPOINT` before it runs: `Some(status)` refuses it. The
/// capability is asked first, so a caller without it learns nothing else.
#[must_use]
pub fn decide_checkpoint(allowed: bool, backing: Backing, open_txns: usize) -> Option<u8> {
    if !allowed {
        Some(proto::STATUS_ACCESS_DENIED)
    } else if backing != Backing::Disk {
        Some(proto::STATUS_UNAVAILABLE)
    } else if open_txns != 0 {
        Some(proto::STATUS_BUSY)
    } else {
        None
    }
}

/// Run a `CHECKPOINT`: compact now and read the result back. `OK` only
/// when both superblock copies and the snapshot verify — then every key
/// lies in both regions and one damaged block takes none.
pub fn checkpoint_now<B: BlockDevice>(
    engine: &mut JournalEngine<B>,
) -> Result<statefs::CompactionStats, u8> {
    let stats = engine.compact_now().map_err(|_| proto::STATUS_IO_ERROR)?;
    if engine.verify_last_compaction(&stats) {
        Ok(stats)
    } else {
        Err(proto::STATUS_IO_ERROR)
    }
}

/// Which "absence refused" line a refusal owes, once per boot each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RefusalLatch {
    said_not_mounted: bool,
    said_damaged: bool,
}

impl RefusalLatch {
    /// The line to print for a read answered with `status`, the first time
    /// that status is answered in this boot.
    pub fn line_for(&mut self, status: u8) -> Option<&'static str> {
        let (latch, line) = match status {
            proto::STATUS_UNAVAILABLE => {
                (&mut self.said_not_mounted, "statefsd: absence refused (not mounted)")
            }
            proto::STATUS_DAMAGED => {
                (&mut self.said_damaged, "statefsd: absence refused (damaged)")
            }
            _ => return None,
        };
        if *latch {
            None
        } else {
            *latch = true;
            Some(line)
        }
    }
}
