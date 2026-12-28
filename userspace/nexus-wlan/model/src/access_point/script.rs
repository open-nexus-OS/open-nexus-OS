// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a model access point does by its own clock: it falls silent for a while and
//! returns, as one whose power was cut. Nobody is told; back, it knows no station.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P4)
//! TEST_COVERAGE: tests/look.rs, source/drivers/net/wlan-driver/tests/desk.rs

use super::AccessPoint;

/// The silence that is planned or in work.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Script {
    /// Silent from the first instant until the second.
    silence: Option<(u64, u64)>,
    /// It returned and nobody took note yet.
    back: bool,
}

impl AccessPoint {
    /// From `from` on it neither hears nor sends, until `until`.
    pub fn silent(&mut self, from: u64, until: u64) {
        self.script.silence = Some((from, until));
    }

    /// Once after it returned from a silence.
    pub fn is_back(&mut self) -> bool {
        core::mem::take(&mut self.script.back)
    }

    pub(super) fn run_script(&mut self, now: u64) {
        let Some((from, until)) = self.script.silence else { return };
        if now >= until {
            self.script = Script { silence: None, back: true };
            self.off = false;
            self.forget();
            self.next_beacon = now;
        } else if now >= from {
            self.off = true;
        }
    }

    /// When the script has something to do.
    pub(super) fn script_next(&self) -> u64 {
        match self.script.silence {
            Some((_, until)) if self.off => until,
            Some((from, _)) => from,
            None => u64::MAX,
        }
    }
}
