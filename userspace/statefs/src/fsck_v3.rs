// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fsck for container v3 (RFC-0139): the second consumer of the
//! one walker (`scan::RegionScanner`). It validates what replay cannot
//! repair by itself (a checkpoint that contradicts the superblock), counts
//! records, sealed values and open transactions, and reports the damage a
//! mount finds. `repair` is `heal_now` (rotate away from damage, make the
//! superblock pair whole) plus one `TXN_ABORT` per transaction left open;
//! it counts as repaired only when a second walk comes back clean.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: tests/fsck.rs (outcome matrix), tools/fsck-statefs/tests

use alloc::vec::Vec;

use storage::BlockDevice;

use crate::append::HealOutcome;
use crate::frame::{Geometry, BLOCK_HEADER_LEN};
use crate::fsck::{
    count_sealed, fault, read_u32_le, track_open_txns, unrecoverable, FsckFault, FsckOutcome,
    FsckReport, JournalLayout,
};
use crate::journal_v2::{encode_abort, JournalOpCode};
use crate::legacy::{self, Detected, OtherCopy};
use crate::scan::{RegionScanner, ScanEnd, ScanEvent};
use crate::superblock::Superblock;
use crate::{enc, JournalEngine, MAX_REPLAY_RECORDS};

struct Walk {
    records: usize,
    orphan_txns: Vec<u64>,
    enc_records: usize,
    enc_failures: usize,
    gaps: usize,
    bad_blocks: usize,
    end: ScanEnd,
}

/// Validate (and with `repair` heal) a container v3 store.
pub(crate) fn run<D: BlockDevice>(
    device: D,
    repair: bool,
    enc_ctx: Option<&enc::EncContext>,
    sb: Superblock,
    probe: u64,
) -> (FsckReport, Option<D>) {
    let walk = match walk(&device, enc_ctx, &sb, probe) {
        Ok(walk) => walk,
        Err(f) => return (unrecoverable(f), None),
    };
    let mut engine = match JournalEngine::open(device) {
        Ok(engine) => engine,
        Err(_) => return (unrecoverable(fault(0, "journal replay failed")), None),
    };
    // Cross-check: the validator and the engine replayer must agree on how
    // many records the live region holds.
    if engine.replayed_records() != walk.records {
        return (unrecoverable(fault(0, "validator/replayer divergence")), None);
    }
    let mount = *engine.mount_report();
    let mut report = FsckReport {
        outcome: FsckOutcome::Clean,
        layout: JournalLayout::V3,
        generation: sb.generation,
        records: walk.records,
        entries: engine.len(),
        anomalies: engine.replay_orphans().saturating_sub(walk.orphan_txns.len()),
        orphan_txns: walk.orphan_txns,
        tail_dirty: mount.torn_tail,
        repaired: false,
        enc_records: walk.enc_records,
        enc_failures: walk.enc_failures,
        mount,
        fault: None,
    };
    let found = !report.orphan_txns.is_empty() || mount.damaged() || engine.needs_rotation();
    if !found {
        return (report, Some(engine.into_device()));
    }
    report.outcome = FsckOutcome::Repaired;
    if !repair {
        return (report, Some(engine.into_device()));
    }
    let fail = |mut report: FsckReport, reason: &'static str, engine: JournalEngine<D>| {
        report.outcome = FsckOutcome::Unrecoverable;
        report.fault = Some(fault(0, reason));
        (report, Some(engine.into_device()))
    };
    // A rotation leaves the open transactions behind with the old region;
    // without one each is retired by an appended ABORT.
    let rotated = match engine.heal_now() {
        Ok(HealOutcome::Clean | HealOutcome::SuperblockRepaired) => false,
        Ok(_) => true,
        Err(_) => return fail(report, "repair heal failed", engine),
    };
    if !rotated {
        let orphans = report.orphan_txns.clone();
        for id in orphans {
            if engine.append_bytes(&encode_abort(id)).is_err() {
                return fail(report, "repair append failed", engine);
            }
        }
    }
    if engine.sync().is_err() {
        return fail(report, "repair sync failed", engine);
    }
    let device = engine.into_device();
    if revalidates(&device) {
        report.repaired = true;
    } else {
        report.outcome = FsckOutcome::Unrecoverable;
        report.fault = Some(fault(0, "post-repair validation failed"));
    }
    (report, Some(device))
}

/// True when the store is container v3 with a whole superblock pair and a
/// walk finds no damage and no open transaction.
pub(crate) fn revalidates<D: BlockDevice>(device: &D) -> bool {
    let Ok((Detected::V3 { sb, other: OtherCopy::Same, .. }, probe)) = legacy::detect(device)
    else {
        return false;
    };
    match walk(device, None, &sb, probe) {
        Ok(walk) => {
            walk.orphan_txns.is_empty()
                && walk.gaps == 0
                && walk.bad_blocks == 0
                && !walk.end.tail_damage
                && walk.end.head >= sb.snapshot_bytes as usize
        }
        Err(_) => false,
    }
}

/// Read-only walk of the active region. `Err` = what a mount refuses.
fn walk<D: BlockDevice>(
    device: &D,
    enc_ctx: Option<&enc::EncContext>,
    sb: &Superblock,
    probe: u64,
) -> Result<Walk, FsckFault> {
    let block_size = device.block_size();
    let geometry = Geometry::for_device(block_size, device.block_count())
        .ok_or(fault(0, "device too small for v3 layout"))?;
    let region_first = geometry.region_first(sb.active);
    // Absolute device byte offset of a stream position.
    let offset_of = |pos: usize| {
        let block = region_first.saturating_add((pos / geometry.payload) as u64);
        block
            .saturating_mul(block_size as u64)
            .saturating_add((BLOCK_HEADER_LEN + pos % geometry.payload) as u64)
    };
    let mut scanner = RegionScanner::new(device, &geometry, region_first, sb.generation, probe);
    let mut out = Walk {
        records: 0,
        orphan_txns: Vec::new(),
        enc_records: 0,
        enc_failures: 0,
        gaps: 0,
        bad_blocks: 0,
        end: ScanEnd { head: 0, torn_tail: false, tail_damage: false },
    };
    loop {
        if out.records >= MAX_REPLAY_RECORDS {
            return Err(fault(offset_of(0), "replay record limit exceeded"));
        }
        let event = scanner.next_event().map_err(|_| fault(offset_of(0), "device read failed"))?;
        match event {
            ScanEvent::Gap { .. } => out.gaps += 1,
            ScanEvent::End(end) => {
                out.end = end;
                break;
            }
            ScanEvent::Record { pos, record, .. } => {
                out.records += 1;
                if pos == 0 {
                    // The checkpoint is the cross-check of the superblock.
                    let reason = if record.op != JournalOpCode::Checkpoint {
                        Some("missing checkpoint at snapshot start")
                    } else if read_u32_le(&record.value) != sb.generation {
                        Some("checkpoint/superblock generation mismatch")
                    } else if read_u32_le(record.value.get(4..).unwrap_or(&[])) != sb.entries {
                        Some("checkpoint/superblock entry-count mismatch")
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        return Err(fault(offset_of(0), reason));
                    }
                    continue;
                }
                if record.op == JournalOpCode::Checkpoint {
                    // Ignored by replay in container v3 (counted there).
                    continue;
                }
                count_sealed(&record, enc_ctx, &mut out.enc_records, &mut out.enc_failures);
                track_open_txns(&mut out.orphan_txns, &record);
            }
        }
    }
    out.bad_blocks = scanner.bad_blocks;
    Ok(out)
}
