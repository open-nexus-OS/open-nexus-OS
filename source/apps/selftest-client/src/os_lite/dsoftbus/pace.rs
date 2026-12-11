// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The os2vm phase's bounded re-ask (TASK-0331 P0 S9): a state that only another node
//! changes (a peer admitted, its record appended, its refusal counted) is asked again at fixed
//! steps until ONE deadline. The clock is read once, to compute that deadline; every step after
//! it is pure arithmetic, slept on the harness's kernel timer (`settings_watch::probe_timer`, the
//! one bind site) — no yield, no receive deadline, no clock read that decides a wait.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`)
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use nexus_ipc::timer::NotifyTimer;

use crate::os_lite::settings_watch::probe_timer;

const NS_PER_MS: u64 = 1_000_000;

/// The harness timer, held for one phase. Whoever else binds the same timer (`net::Net`) may
/// only do so after [`Pace::close`].
pub(crate) struct Pace {
    timer: NotifyTimer,
}

impl Pace {
    pub(crate) fn bind() -> Option<Self> {
        probe_timer().ok().map(|timer| Self { timer })
    }

    /// Releases the timer.
    pub(crate) fn close(self) {
        self.timer.close();
    }

    /// One bounded wait: at most `budget_ms`, a step every `step_ms`.
    pub(crate) fn window(&mut self, budget_ms: u64, step_ms: u64) -> Window<'_> {
        let start = nexus_abi::nsec().unwrap_or(0);
        Window {
            timer: &mut self.timer,
            next: start,
            deadline: start.saturating_add(budget_ms.saturating_mul(NS_PER_MS)),
            step: step_ms.max(1).saturating_mul(NS_PER_MS),
        }
    }
}

/// A wait in progress (see [`Pace::window`]).
pub(crate) struct Window<'a> {
    timer: &'a mut NotifyTimer,
    next: u64,
    deadline: u64,
    step: u64,
}

impl Window<'_> {
    /// Sleeps until the next step; `false` once that step would fall past the deadline (the wait
    /// is over, nothing slept). A step whose time has already passed (the ask itself took longer)
    /// fires at once.
    pub(crate) fn next(&mut self) -> bool {
        let at = self.next.saturating_add(self.step);
        if at > self.deadline {
            return false;
        }
        self.next = at;
        self.timer.arm_at(at);
        if self.timer.armed_ns() == 0 {
            // The kernel refused the deadline: no fire will come, so no sleep either; the count
            // of steps still ends the wait.
            return true;
        }
        // The kernel's last-sender latch can end one receive without a fire (the receive clears
        // it): wait once more; a second refusal is the endpoint gone and the step is spent.
        if self.timer.wait_fired().is_err() {
            let _ = self.timer.wait_fired();
        }
        true
    }
}
