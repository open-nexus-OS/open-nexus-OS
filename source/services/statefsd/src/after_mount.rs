// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What statefsd does right after the disk's store is mounted
//! (RFC-0139): say what the mount found, keep the key ranges a damaged
//! block may have taken (they outlive a reopen and the heal within the
//! boot), heal at once — rotate away from damage, migrate a legacy layout,
//! format a blank disk, make the superblock pair whole — and say how that
//! went. A heal counts only after its result was read back. Generic over
//! the device and the two sinks, so the lines are host-tested as written.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal)
//! TEST_COVERAGE: tests/after_mount_contract.rs

extern crate alloc;

use alloc::format;
use alloc::string::String;

use statefs::{HealOutcome, JournalEngine, LostIntervals, MountReport, SuperblockState};
use storage::BlockDevice;

/// How the heal after a mount went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Healed {
    /// Nothing to do.
    Nothing,
    /// A blank disk was formatted.
    Formatted,
    /// A legacy layout was rewritten as container v3.
    Migrated { from: u8, generation: u32 },
    /// The store left a damaged region.
    Rotated { generation: u32, entries: usize },
    /// The superblock pair was rewritten.
    Superblock,
    /// It could not be done (or not be read back): writes are refused,
    /// reads go on.
    Failed,
}

fn sb_word(state: SuperblockState) -> &'static str {
    match state {
        SuperblockState::Ok => "ok",
        SuperblockState::PrimaryBad => "primary",
        SuperblockState::SecondaryBad => "secondary",
    }
}

/// `statefsd: damage found (...)` — counts only, never a key or a value.
#[must_use]
pub fn damage_found_line(report: &MountReport) -> String {
    format!(
        "statefsd: damage found (bad={} gaps={} lost={} repaired={} exact={} sb={})",
        report.bad_blocks,
        report.gaps,
        report.lost_bytes,
        report.repaired_keys,
        u8::from(report.exact),
        sb_word(report.superblock)
    )
}

/// The audit record of one damaged mount.
#[must_use]
pub fn damage_audit_record(report: &MountReport, healed: bool) -> String {
    format!(
        "event=statefs.damage.v1 bad={} gaps={} lost={} repaired={} exact={} sb={} healed={}",
        report.bad_blocks,
        report.gaps,
        report.lost_bytes,
        report.repaired_keys,
        u8::from(report.exact),
        sb_word(report.superblock),
        u8::from(healed)
    )
}

/// The line that says how the heal went (`None`: nothing was done).
#[must_use]
pub fn healed_line(healed: Healed, damaged: bool) -> Option<String> {
    match healed {
        Healed::Nothing => None,
        Healed::Formatted => Some(String::from("statefsd: store formatted (v3)")),
        Healed::Migrated { from, generation } => {
            Some(format!("statefsd: store migrated (v{from} -> v3, gen={generation})"))
        }
        Healed::Rotated { generation, entries } => {
            Some(format!("statefsd: damage healed (gen={generation}, entries={entries})"))
        }
        Healed::Superblock => Some(String::from("statefsd: damage healed (superblock)")),
        Healed::Failed if damaged => {
            Some(String::from("statefsd: damage not healed (writes refused)"))
        }
        Healed::Failed => Some(String::from("statefsd: store not written (writes refused)")),
    }
}

/// Heal the freshly mounted store; a rewrite counts only once both
/// superblock copies and the snapshot were read back.
pub fn heal<B: BlockDevice>(engine: &mut JournalEngine<B>) -> Healed {
    let outcome = match engine.heal_now() {
        Ok(outcome) => outcome,
        Err(_) => return Healed::Failed,
    };
    let (stats, healed) = match outcome {
        HealOutcome::Clean => return Healed::Nothing,
        HealOutcome::SuperblockRepaired => return Healed::Superblock,
        HealOutcome::Formatted(stats) => (stats, Healed::Formatted),
        HealOutcome::Migrated { from, stats } => {
            (stats, Healed::Migrated { from, generation: stats.generation })
        }
        HealOutcome::Rotated(stats) => {
            (stats, Healed::Rotated { generation: stats.generation, entries: stats.entries })
        }
    };
    if engine.verify_last_compaction(&stats) {
        healed
    } else {
        Healed::Failed
    }
}

/// The whole step: report, remember, heal, report. `say` prints a line,
/// `audit` appends a record. Returns how the heal went.
pub fn after_mount<B: BlockDevice>(
    engine: &mut JournalEngine<B>,
    lost: &mut LostIntervals,
    say: &mut dyn FnMut(&str),
    audit: &mut dyn FnMut(&str),
) -> Healed {
    let report = *engine.mount_report();
    let damaged = report.damaged();
    if damaged {
        say(&damage_found_line(&report));
    }
    // Before the heal: a rotation rewrites the store without the lost
    // keys, and the next mount would not know they were ever there.
    lost.merge(engine.lost_intervals());
    let healed = heal(engine);
    if let Some(line) = healed_line(healed, damaged) {
        say(&line);
    }
    if damaged {
        audit(&damage_audit_record(&report, healed != Healed::Failed));
    }
    healed
}
