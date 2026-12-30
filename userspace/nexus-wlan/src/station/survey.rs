// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the station's ear: the scan over every channel the rules let it listen on, and the
//! look, a scan of the few channels a lost network stood on (RFC-0136, "The look"). Both go
//! through the same rules and the same plan. What a join may choose from is decided here: the
//! access points heard in the scan or look that last ended.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1, P4)
//! TEST_COVERAGE: model/tests/join.rs, model/tests/look.rs (against the model access point)

use alloc::vec::Vec;

use crate::addr::Name;
use crate::regulatory::{Channel, Span};
use crate::scan::{plan, Row, Stop};

use super::{Action, Outcome, Phase, Station, MILLISECOND};

/// Rows older than this are dropped at the next scan.
const SCAN_MEMORY: u64 = 30_000 * MILLISECOND;
/// The most channels a look stops on.
pub const LOOK_STOPS: usize = 4;

/// The scan of the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scanning {
    No,
    Runs {
        began: u64,
        look: bool,
    },
    /// It was told to end.
    Stopping {
        /// A scan of everything is wanted behind it.
        again: bool,
    },
}

impl Station {
    pub(super) fn scan(&mut self, now: u64, out: &mut Vec<Action>) {
        match self.scan {
            Scanning::No => {}
            // The one that runs is the answer.
            Scanning::Runs { look: false, .. } => return,
            // A look gives way: the scan hears its channels too.
            Scanning::Runs { look: true, .. } => {
                out.push(Action::StopScan);
                self.scan = Scanning::Stopping { again: true };
                return;
            }
            Scanning::Stopping { .. } => {
                self.scan = Scanning::Stopping { again: true };
                return;
            }
        }
        let joined = self.attempt.as_ref();
        self.gate.begin_scan(joined.map(|attempt| attempt.span));
        let keep = joined.map(|attempt| attempt.row.addr);
        // What the last two scans did not hear is gone.
        self.table.expire(now.saturating_sub(SCAN_MEMORY), keep);
        self.scan = Scanning::Runs { began: now, look: false };
        out.push(Action::Rules(self.gate));
        out.push(Action::Scan(plan(&self.gate, self.radio.asks, self.home())));
    }

    /// A scan of the watched channels alone. It takes no row off the table. With no channel to
    /// stop on it is over at once.
    pub(super) fn look(&mut self, now: u64, out: &mut Vec<Action>) {
        match self.scan {
            Scanning::No => {}
            // The scan that runs hears these channels too.
            Scanning::Runs { .. } => return,
            Scanning::Stopping { .. } => {
                self.scan = Scanning::Stopping { again: true };
                return;
            }
        }
        // The rules as a scan begins with them: what was heard before a look counts no more, so
        // a radar channel is listened to until a beacon is heard in this one.
        let mut gate = self.gate;
        gate.begin_scan(self.attempt.as_ref().map(|attempt| attempt.span));
        let watched = |stop: &Stop| self.watched.contains(&stop.channel);
        // A look is for a network that is gone: there is no home to go back to.
        let all = plan(&gate, self.radio.asks, None);
        let stops: Vec<Stop> = all.into_iter().filter(watched).collect();
        if stops.is_empty() {
            return out.push(Action::Outcome(Outcome::Scanned));
        }
        self.gate = gate;
        self.scan = Scanning::Runs { began: now, look: true };
        out.push(Action::Rules(self.gate));
        out.push(Action::Scan(stops));
    }

    /// The channel of the network this station is a member of.
    fn home(&self) -> Option<Channel> {
        let joined = self.attempt.as_ref().filter(|attempt| attempt.phase == Phase::Joined)?;
        Some(joined.span.primary())
    }

    pub(super) fn stop_scan(&mut self, out: &mut Vec<Action>) {
        if self.scan != Scanning::No {
            if matches!(self.scan, Scanning::Runs { .. }) {
                out.push(Action::StopScan);
            }
            self.scan = Scanning::Stopping { again: false };
        }
    }

    pub(super) fn scanned(&mut self, now: u64, out: &mut Vec<Action>) {
        let was = core::mem::replace(&mut self.scan, Scanning::No);
        match was {
            Scanning::No => {}
            Scanning::Stopping { again: true } => self.scan(now, out),
            Scanning::Stopping { again: false } => out.push(Action::Outcome(Outcome::Scanned)),
            Scanning::Runs { began, .. } => {
                // One that ended by itself: what it heard is what there is to join.
                self.since = self.since.max(began);
                out.push(Action::Outcome(Outcome::Scanned));
            }
        }
        if let Some(join) = self.held.take() {
            self.begin(join, now, out);
        }
    }

    /// Whether a join may choose this access point: it was heard in the scan or look that last
    /// ended, and since the last loss. A row that only stands in the table is no candidate.
    pub(super) fn is_fresh(&self, row: &Row) -> bool {
        row.heard >= self.since
    }

    /// The network `name` on `channel` is lost at `now`: nothing heard before counts for a join,
    /// and the channels its access points stood on are where the looks listen, this one first.
    pub(super) fn watch(&mut self, name: &Name, channel: Channel, now: u64) {
        self.since = self.since.max(now);
        let mut rows: Vec<&Row> =
            self.table.rows().iter().filter(|row| row.name == *name).collect();
        rows.sort_by_key(|row| core::cmp::Reverse(row.preference()));
        let mut watched = alloc::vec![channel];
        for row in rows {
            if watched.len() < LOOK_STOPS && !watched.contains(&row.channel) {
                watched.push(row.channel);
            }
        }
        watched.retain(|channel| self.gate.listen(Span::narrow(*channel)));
        self.watched = watched;
    }

    /// There is a channel to look on for the network that was lost.
    #[must_use]
    pub fn watches(&self) -> bool {
        !self.watched.is_empty()
    }
}
