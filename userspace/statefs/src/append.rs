// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The write path of container v3 (RFC-0139): the framed append,
//! the gate every mutation passes (`ensure_writable`: no append while damage
//! is known, the superblock pair whole, no live block behind the head), the
//! one transaction-id allocator with its reservation, and the pair writer.
//! A block header is written only when the stream enters a block at payload
//! offset 0, and that block is never read then; a write that starts
//! mid-block reads the block, requires it to be live and keeps its header.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: tests/damage/ (tests 16, 19-21, 26), crash_injection.rs
//! (every write prefix), engine unit tests in lib.rs

use storage::BlockDevice;

use crate::compact::CompactionStats;
use crate::frame::{self, BlockClass, BlockHeader, BLOCK_HEADER_LEN};
use crate::mount::StoreLayout;
use crate::scan::MAX_DAMAGE_RUN_BLOCKS;
use crate::superblock::{self, PairWriteError, Superblock};
use crate::{JournalEngine, StatefsError};

/// Blocks behind the head that must not be live: as far as a resync of the
/// walker can reach across non-live blocks.
const SCRUB_WINDOW_BLOCKS: u64 = MAX_DAMAGE_RUN_BLOCKS as u64 + 1;

/// What `heal_now` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealOutcome {
    /// Nothing to heal.
    Clean,
    /// A blank device was formatted as container v3.
    Formatted(CompactionStats),
    /// A legacy store (layout version `from`) was migrated to container v3.
    Migrated { from: u8, stats: CompactionStats },
    /// Damage was left behind by rotating into the other region.
    Rotated(CompactionStats),
    /// Only the superblock pair was rewritten.
    SuperblockRepaired,
}

impl<B: BlockDevice> JournalEngine<B> {
    /// Bring the store into the state every append needs: rotate away from
    /// known damage (or migrate / format), make the superblock pair whole,
    /// and clear live residue behind the head. Idempotent; cheap when there
    /// is nothing to do. `IoError` = it could not be done (reads go on).
    pub fn heal_now(&mut self) -> Result<HealOutcome, StatefsError> {
        if self.frozen {
            return Err(StatefsError::IoError);
        }
        let mut outcome = HealOutcome::Clean;
        if self.needs_rotation {
            let before = self.layout;
            let stats = self.compact_now()?;
            outcome = match before {
                StoreLayout::Blank => HealOutcome::Formatted(stats),
                StoreLayout::LegacyV1 => HealOutcome::Migrated { from: 1, stats },
                StoreLayout::LegacyV2 => HealOutcome::Migrated { from: 2, stats },
                StoreLayout::V3 => HealOutcome::Rotated(stats),
            };
        }
        if self.sb_pair_dirty {
            let sb = self.sb.ok_or(StatefsError::IoError)?;
            let next = Superblock { sb_seq: sb.sb_seq.saturating_add(1), ..sb };
            self.write_sb(next).map_err(|_| StatefsError::IoError)?;
            if outcome == HealOutcome::Clean {
                outcome = HealOutcome::SuperblockRepaired;
            }
        }
        let geometry = self.geometry.ok_or(StatefsError::IoError)?;
        let from = self.write_pos.div_ceil(geometry.payload) as u64;
        self.scrub_window(from)?;
        Ok(outcome)
    }

    /// The gate at the top of every append and of the id allocator.
    pub(crate) fn ensure_writable(&mut self) -> Result<(), StatefsError> {
        self.heal_now().map(|_| ())
    }

    /// Make sure none of the blocks `[from, from + window)` of the active
    /// region is live for this generation (or a later one): a live block
    /// behind the head is residue of an append whose earlier blocks did not
    /// land, and a later replay must not find it. A block of an older
    /// generation ends the check — the walker never passes one. Zeroed
    /// blocks are synced before anything is written in front of them.
    pub(crate) fn scrub_window(&mut self, from: u64) -> Result<(), StatefsError> {
        let (clear_to, shield) = self.scrub_region(
            self.region_first_block,
            self.generation,
            from,
            self.scrub_clear_to,
            self.scrub_shield,
        )?;
        self.scrub_clear_to = clear_to;
        self.scrub_shield = shield;
        Ok(())
    }

    /// `scrub_window` for any region: returns the new `(clear_to, shield)`.
    pub(crate) fn scrub_region(
        &mut self,
        region_first: u64,
        generation: u32,
        from: u64,
        clear_to: u64,
        shield: Option<u64>,
    ) -> Result<(u64, Option<u64>), StatefsError> {
        let Some(geometry) = self.geometry else { return Ok((clear_to, shield)) };
        if shield.is_some_and(|at| at >= from) {
            return Ok((clear_to, shield));
        }
        let want = core::cmp::min(from.saturating_add(SCRUB_WINDOW_BLOCKS), geometry.region_blocks);
        let mut k = core::cmp::max(clear_to, from);
        if k >= want {
            return Ok((clear_to, None));
        }
        let mut buf = core::mem::take(&mut self.block_scratch);
        buf.clear();
        buf.resize(geometry.block_size, 0);
        let mut shield = None;
        let mut wrote = false;
        let mut failed = false;
        while k < want {
            let block = region_first.saturating_add(k);
            let zero = match self.device.read_block(block, &mut buf) {
                Ok(()) => match BlockHeader::parse(&buf) {
                    Some(header) if header.generation >= generation => true,
                    Some(_) => {
                        shield = Some(k);
                        break;
                    }
                    None => false,
                },
                // Unreadable and behind the head: nothing of ours is there.
                Err(_) => true,
            };
            if zero {
                buf.fill(0);
                if self.device.write_block(block, &buf).is_err() {
                    failed = true;
                    break;
                }
                wrote = true;
            }
            k += 1;
        }
        self.block_scratch = buf;
        if failed || (wrote && self.device.sync().is_err()) {
            return Err(StatefsError::IoError);
        }
        Ok((k, shield))
    }

    /// Append serialized record bytes to the stream of the active region.
    pub(crate) fn append_bytes(&mut self, record_bytes: &[u8]) -> Result<(), StatefsError> {
        self.ensure_writable()?;
        let geometry = self.geometry.ok_or(StatefsError::IoError)?;
        let p = geometry.payload;
        let start = self.write_pos;
        let end = start.checked_add(record_bytes.len()).ok_or(StatefsError::IoError)?;
        // The record must fit the active region.
        if end.div_ceil(p) as u64 > geometry.region_blocks {
            return Err(StatefsError::IoError);
        }
        let mut s = start;
        let mut off = 0usize;
        while s < end {
            let index = (s / p) as u64;
            let o = s % p;
            let n = core::cmp::min(p - o, end - s);
            let block = self.region_first_block.saturating_add(index);
            if o == 0 {
                // Entering a block: nothing live may lie behind it.
                self.scrub_window(index + 1)?;
            }
            // The one-block buffer is the engine's persistent scratch — an
            // append allocates nothing (an error below drops the buffer;
            // the next append re-allocates it once).
            let mut buf = core::mem::take(&mut self.block_scratch);
            buf.clear();
            buf.resize(geometry.block_size, 0);
            if o == 0 {
                // A fresh header, and the block is never read.
                let boundary = if s == start { start } else { end };
                let header = BlockHeader {
                    generation: self.generation,
                    index: u32::try_from(index).map_err(|_| StatefsError::IoError)?,
                    first_rec: frame::first_rec_for(s, p, boundary),
                };
                header.encode_into(&mut buf);
            } else {
                // Mid-block: the block must be ours; its header and its
                // earlier records stay byte-identical.
                let live = self.device.read_block(block, &mut buf).is_ok()
                    && matches!(frame::classify(&buf, self.generation, index), BlockClass::Live(_));
                if !live {
                    self.needs_rotation = true;
                    return Err(StatefsError::IoError);
                }
            }
            let at = BLOCK_HEADER_LEN + o;
            buf[at..at + n].copy_from_slice(&record_bytes[off..off + n]);
            buf[at + n..].fill(0);
            if self.device.write_block(block, &buf).is_err() {
                // What the head block holds now is unknown: leave the region.
                self.needs_rotation = true;
                return Err(StatefsError::IoError);
            }
            self.block_scratch = buf;
            s += n;
            off += n;
        }
        self.write_pos = end;
        self.record_count += 1;
        Ok(())
    }

    /// The one allocator of transaction ids (transactions and sealed
    /// values). An id is handed out only below the limit a completed pair
    /// write carries; no id is handed out twice.
    pub(crate) fn alloc_txn_id(&mut self) -> Result<u64, StatefsError> {
        self.ensure_writable()?;
        if self.next_txn >= self.txn_limit {
            self.extend_reservation()?;
        }
        if self.next_txn >= self.txn_limit {
            return Err(StatefsError::IoError);
        }
        let id = self.next_txn;
        self.next_txn += 1;
        Ok(id)
    }

    /// Raise the reservation: both superblock copies carry the new limit
    /// before any id below it is used.
    fn extend_reservation(&mut self) -> Result<(), StatefsError> {
        let sb = self.sb.ok_or(StatefsError::IoError)?;
        let reserve = core::cmp::max(self.compaction.txn_reserve, 1);
        let txn_limit = self.next_txn.checked_add(reserve).ok_or(StatefsError::IoError)?;
        let next = Superblock {
            txn_floor: self.next_txn,
            txn_limit,
            sb_seq: sb.sb_seq.saturating_add(1),
            ..sb
        };
        self.write_sb(next).map_err(|_| StatefsError::IoError)
    }

    /// Write the superblock pair (far, sync, near, sync). The engine holds
    /// `sb` as what the pair is meant to be either way; the limit it
    /// carries counts only once BOTH copies are durable.
    pub(crate) fn write_sb(&mut self, sb: Superblock) -> Result<(), PairWriteError> {
        let geometry = self.geometry.ok_or(PairWriteError::Far)?;
        let mut buf = core::mem::take(&mut self.block_scratch);
        buf.clear();
        buf.resize(geometry.block_size, 0);
        let result = superblock::write_pair(&mut self.device, &geometry, &sb, &mut buf);
        self.block_scratch = buf;
        self.sb = Some(sb);
        match result {
            Ok(()) => {
                self.sb_pair_dirty = false;
                self.txn_limit = sb.txn_limit;
            }
            Err(_) => self.sb_pair_dirty = true,
        }
        result
    }

    /// The transaction-id reservation: `(next id, limit)`. Diagnostics and
    /// the reservation tests.
    #[must_use]
    pub fn txn_reservation(&self) -> (u64, u64) {
        (self.next_txn, self.txn_limit)
    }
}
