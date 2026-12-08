// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an exhausted budget is an event for the supervisor (TASK-0365 P4, RFC-0120
//! amendment 2026-12-07). The holder of a time right binds an endpoint to it (`watch`, the
//! time-right operation 6); a reservation bound from a right below it that runs out owes every
//! watched right above one `OP_BUDGET_EXHAUSTED` frame per episode (the rule and its books:
//! `nexus_sched::time_right::watch`, host-tested). The debt is booked where the overrun is
//! counted — `reserve::charged`, after the queue lock, in the table's own hold — and never
//! sent there: the frame goes out where the kernel delivers its other notices
//! (`mm::pressure_endpoint::dispatch` — a syscall's entry and epilogue, a fault's end, the
//! tick, the idle loop), with no lock held, one delivery at a time.
//!
//! A sink that is full keeps its debt: the round ends, the mark is held back and the next tick
//! or the next run-out tries again — nobody spins on it, and the frame that does go out
//! carries the count of that moment.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `nexus-sched/tests/watch.rs` (host); `KSELFTEST: budget exhausted
//!   event ok`, `test_reject_watch_of_a_right_not_held`,
//!   `test_reject_a_child_watches_its_own_exhaustion_away` (`selftest/smp_sched/watch.rs`,
//!   through the syscall table and this delivery); `init: budget exhausted event ok` on every boot
//! INVARIANTS: the mark is set under the table's leaf lock and nothing is sent under it; at
//!   most one frame per watcher per episode; a dropped frame loses no count

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use nexus_sched::time_right::encode_budget_exhausted;
use nexus_sched::{ReservationId, RightId, TimeRightError};

use super::{Table, RESERVATIONS, TABLE};
use crate::ipc::{self, EndpointId};
use crate::task;

/// Nothing is owed; a notice is owed; one is owed to a sink that was full (held back until the
/// next tick or run-out).
const NONE: u32 = 0;
const OWED: u32 = 1;
const HELD_BACK: u32 = 2;

static MARK: AtomicU32 = AtomicU32::new(NONE);
/// The task each reservation slot was bound to (written under the table's lock at a bind).
static HOLDERS: [AtomicU32; RESERVATIONS] = [const { AtomicU32::new(0) }; RESERVATIONS];
/// Rights that are watched now: an endpoint's death asks the table only while there are any.
static WATCHES: AtomicUsize = AtomicUsize::new(0);
/// Frames sent and frames a full sink did not take, since boot.
static SENT: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);

/// A watch's sink word for `endpoint` (never 0: the model's "none").
fn sink_of(endpoint: EndpointId) -> u32 {
    endpoint.wrapping_add(1)
}

/// Reservation `res` was bound to task `pid` (in the table's hold).
pub(super) fn bound(res: ReservationId, pid: task::Pid) {
    if let Some(holder) = HOLDERS.get(res.slot()) {
        holder.store(pid.as_raw(), Ordering::Relaxed);
    }
}

/// Reservation `res` ran out under its holder (in the table's hold, after the queue lock): the
/// run-out is counted, and a notice that became owed is left for the next delivery.
pub(super) fn ran_out(table: &mut Table, res: ReservationId, now_ns: u64) {
    if table.ran_out(res, now_ns) == Ok(true) {
        MARK.store(OWED, Ordering::Release);
    } else {
        retry();
    }
}

/// A notice held back for a full sink is tried again — on a tick and on any run-out.
pub fn retry() {
    let _ = MARK.compare_exchange(HELD_BACK, OWED, Ordering::AcqRel, Ordering::Relaxed);
}

/// Binds `endpoint` to `right` (`None`: ends the watch): budgets that run out below it are
/// events there.
pub fn watch(right: RightId, endpoint: Option<EndpointId>) -> Result<(), TimeRightError> {
    let mut table = TABLE.lock();
    table.watch(right, endpoint.map_or(0, sink_of))?;
    WATCHES.store(table.watched(), Ordering::Relaxed);
    Ok(())
}

/// `endpoint` died: no watch names it any more.
pub fn forget_endpoint(endpoint: EndpointId) {
    if WATCHES.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut table = TABLE.lock();
    if table.unwatch_sink(sink_of(endpoint)) != 0 {
        WATCHES.store(table.watched(), Ordering::Relaxed);
    }
}

/// Whether a notice waits for a delivery.
pub fn pending() -> bool {
    MARK.load(Ordering::Acquire) == OWED
}

/// Frames sent and frames a full sink did not take, since boot.
pub fn counts() -> (usize, usize) {
    (SENT.load(Ordering::Relaxed), DROPPED.load(Ordering::Relaxed))
}

/// Sends what is owed — called by the kernel's one notice dispatch, with no lock held.
pub fn deliver(
    router: &ipc::Router,
    tasks: &mut task::TaskTable,
    scheduler: &mut crate::sched::Scheduler,
) {
    if MARK.compare_exchange(OWED, NONE, Ordering::AcqRel, Ordering::Relaxed).is_err() {
        return;
    }
    loop {
        let (notice, holder) = {
            let mut table = TABLE.lock();
            let Some(notice) = table.take_notice() else { return };
            let holder =
                HOLDERS.get(notice.reservation.slot()).map_or(0, |h| h.load(Ordering::Relaxed));
            (notice, holder)
        };
        let frame = encode_budget_exhausted(holder, notice.run_outs, notice.child);
        let endpoint = notice.sink.wrapping_sub(1);
        if crate::mm::pressure_endpoint::send_frame(router, tasks, scheduler, endpoint, &frame) {
            SENT.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        // Full (or dying — its death ends the watch): the debt stays, the round ends.
        DROPPED.fetch_add(1, Ordering::Relaxed);
        TABLE.lock().owe_again(&notice);
        MARK.store(HELD_BACK, Ordering::Release);
        return;
    }
}

/// The boot proof's injector: task `pid`'s reservation ran out, as the meter's charge books it.
pub fn selftest_ran_out(pid: task::Pid) -> bool {
    let Some(record) = super::record::get(pid) else { return false };
    let raw = super::runs_with(record);
    if raw == 0 {
        return false;
    }
    ran_out(&mut TABLE.lock(), ReservationId::from_raw(raw), super::now_ns());
    true
}
