// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the cross-VM setup's declared deadline (TASK-0370 P1): while no peer is connected,
//! the discovery announce is sent again every [`ANNOUNCE_INTERVAL_NS`] — a `Design` deadline,
//! so a lost first announce of the later node re-arms the peer's dial instead of leaving the
//! setup parked. The one-shot is `nexus_ipc::service_loop::Deadlines` on dsoftbusd's declared
//! `TIMER` pair (wait gate rule 7: no timer bound by hand); the setup's park waits on its sockets'
//! events AND that deadline in one waitset (`Session::wait_any`). Connected → the deadline is
//! disarmed: an idle bus sends nothing.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU 2-VM (`tools/os2vm.sh`: `discovery announce sent`, `discovery peer
//!   learned`, `dial connected`)

use nexus_ipc::service_loop::{DeadlineKind, DeadlineSource, Deadlines};
use nexus_net::client::{CallError, Session, Waiter, Woke};
use nexus_net::layout::Event;
use nexus_service_topology::slots::dsoftbusd::TIMER;

/// The re-announce interval while unconnected (a design value: well above one discovery round
/// trip on the 2-VM link, low enough that a lost announce costs a quarter second).
pub(crate) const ANNOUNCE_INTERVAL_NS: u64 = 250_000_000;
/// How late the re-announce may run (coalesced with the setup's other wakes).
const ANNOUNCE_SLACK_NS: u64 = 50_000_000;

/// The deadline's state: when the next announce is due, and whether one is owed now.
#[derive(Default)]
pub(crate) struct Due {
    at: Option<u64>,
    owed: bool,
}

/// The re-announce deadline and the waitset that includes it. Without the timer (a declared slot
/// missing) the setup still works — event-driven only, as before this deadline — and says so once.
pub(crate) struct Reannounce {
    due: Due,
    deadlines: Option<Deadlines<Due, 1>>,
    waiter: Option<Waiter>,
}

impl Reannounce {
    pub(crate) fn new(net: &Session) -> Self {
        let source = DeadlineSource {
            kind: DeadlineKind::Design,
            slack_ns: ANNOUNCE_SLACK_NS,
            next: |d: &Due| d.at,
            run: |d: &mut Due, _now| {
                d.owed = true;
                d.at = None;
            },
        };
        let deadlines = Deadlines::bind(TIMER, [source]).ok();
        let waiter = deadlines.as_ref().and_then(|d| net.waiter(&[d.recv_slot()]).ok());
        if waiter.is_none() {
            let _ = nexus_abi::debug_println("dsoftbusd: FAIL announce timer (no re-announce)");
        }
        Self { due: Due::default(), deadlines, waiter }
    }

    /// An announce went out: the next one is due one interval later (while unconnected).
    pub(crate) fn sent(&mut self) {
        self.due.at = nexus_abi::nsec().ok().map(|now| now.saturating_add(ANNOUNCE_INTERVAL_NS));
    }

    /// Connected: nothing is owed any more; the timer is disarmed.
    pub(crate) fn stop(&mut self) {
        self.due = Due::default();
        if let Some(d) = self.deadlines.as_mut() {
            let _ = d.arm(&self.due);
        }
    }

    /// Whether the deadline fired since the last call (the caller sends the announce).
    pub(crate) fn take_owed(&mut self) -> bool {
        core::mem::take(&mut self.due.owed)
    }

    /// ONE park: the next event `want` accepts, or the re-announce deadline (`Member(0)`, already
    /// run: see [`Self::take_owed`]).
    pub(crate) fn wait(
        &mut self,
        net: &mut Session,
        want: impl FnMut(&Event) -> bool,
    ) -> Result<Woke, CallError> {
        let (Some(deadlines), Some(waiter)) = (self.deadlines.as_mut(), self.waiter.as_ref())
        else {
            return net.wait_for(want);
        };
        if !deadlines.arm(&self.due) {
            // The kernel did not take the deadline: announce now rather than sleep through it.
            self.due.owed = self.due.at.is_some();
            self.due.at = None;
            return Ok(Woke::Member(0));
        }
        let woke = net.wait_any(waiter, want)?;
        if matches!(woke, Woke::Member(0)) {
            let _ = deadlines.fire(&mut self.due);
        }
        Ok(woke)
    }
}
