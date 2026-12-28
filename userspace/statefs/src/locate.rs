// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Where the parts of a container v3 store lie on its device
//! (RFC-0139): both superblock copies, the active and the inactive region,
//! the snapshot's extent and the write head. Read-only, a consumer of the
//! one walker. For tools that must name a block — `nx image damage` picks
//! the block it overwrites through this — and for the damage tests.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: tests/damage/ (the fixture checks it against the engine)

use storage::BlockDevice;

use crate::frame::Geometry;
use crate::legacy::{self, Detected};
use crate::scan::{RegionScanner, ScanEvent};
use crate::{StatefsError, MAX_REPLAY_RECORDS};

/// The layout of a mounted container v3 store, in device blocks and stream
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub block_size: usize,
    /// Stream bytes per region block.
    pub payload: usize,
    pub generation: u32,
    /// Superblock copies: block 0 and block n-1.
    pub superblock_near: u64,
    pub superblock_far: u64,
    /// First device block of the active / the inactive region.
    pub active_first: u64,
    pub inactive_first: u64,
    pub region_blocks: u64,
    /// Stream length of the snapshot.
    pub snapshot_bytes: usize,
    /// Stream position of the write head.
    pub head: usize,
}

impl Location {
    /// The device block that holds stream position `pos` of the active
    /// region.
    #[must_use]
    pub fn block_of(&self, pos: usize) -> u64 {
        self.active_first.saturating_add((pos / core::cmp::max(self.payload, 1)) as u64)
    }

    /// A device block that holds only snapshot bytes (the middle one), if
    /// the snapshot has a block to itself.
    #[must_use]
    pub fn snapshot_block(&self) -> Option<u64> {
        let whole = self.snapshot_bytes / core::cmp::max(self.payload, 1);
        (whole > 0).then(|| self.active_first.saturating_add((whole / 2) as u64))
    }

    /// The device block that holds the last appended byte, if anything was
    /// appended behind the snapshot.
    #[must_use]
    pub fn tail_block(&self) -> Option<u64> {
        (self.head > self.snapshot_bytes).then(|| self.block_of(self.head - 1))
    }
}

/// Locate the parts of the container v3 store on `device`. `Corrupted` =
/// no container v3 store (blank, legacy, or its superblocks are gone).
pub fn locate<D: BlockDevice>(device: &D) -> Result<Location, StatefsError> {
    let (Detected::V3 { sb, .. }, probe) = legacy::detect(device)? else {
        return Err(StatefsError::Corrupted);
    };
    let geometry = Geometry::for_device(device.block_size(), device.block_count())
        .ok_or(StatefsError::Corrupted)?;
    let active_first = geometry.region_first(sb.active);
    let mut scanner = RegionScanner::new(device, &geometry, active_first, sb.generation, probe);
    let mut events = 0usize;
    let head = loop {
        if events >= MAX_REPLAY_RECORDS {
            return Err(StatefsError::ReplayLimitExceeded);
        }
        events += 1;
        if let ScanEvent::End(end) = scanner.next_event()? {
            break end.head;
        }
    };
    Ok(Location {
        block_size: geometry.block_size,
        payload: geometry.payload,
        generation: sb.generation,
        superblock_near: 0,
        superblock_far: geometry.far_block,
        active_first,
        inactive_first: geometry.region_first(1 - sb.active.min(1)),
        region_blocks: geometry.region_blocks,
        snapshot_bytes: sb.snapshot_bytes as usize,
        head,
    })
}
