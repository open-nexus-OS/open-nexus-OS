// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the user page fault (TASK-0330 P3, whole since P10). A missing lazy page is the
//! common fault — every stack, every `.bss` tail, every fresh heap page — and it touches one
//! address space and one memory object: the thread's own space is held to look and to install,
//! the frame comes from the hart's magazine and is zeroed with no lock held
//! (`mm::populate::fill_free`). What that fill leaves starts the fault from the beginning
//! ([`whole`]), still under the thread's own space and its object alone: a squeezed page
//! inflated, a swapped one parked on in the two steps of a block (`mm::swap::park`), an
//! exhausted pool or a real violation named for the caller's kill. An order left for the thread
//! runs before it goes on; a pressure level the fill crossed is delivered at the fault's end.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: every boot (`KINIT: mm faults (served= longest_us=)`), the rank-check lanes
//!   (no ranked lock is held past a fault), `SELFTEST: swap ok` (a thread parked on a page and
//!   woken by the pager's answer)
//! INVARIANTS: a thread's saved frame is complete before the hold that blocks it; once it is
//!   blocked this hart is off its space and touches neither its frame nor its record; a filled
//!   fault returns to the same instruction

use super::*;
use crate::lazy::Access;
use crate::mm::populate::FillError;
use crate::mm::swap::Park;
use crate::mm::{AddressSpaceManager, AsHandle};
use crate::sched::record::Record;
use crate::task::{Pid, TaskTable};
use core::sync::atomic::{AtomicU64, Ordering};

/// Faults served here and the longest first fill (ticks) in the window.
static SERVED: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);

/// Serves the fault at `va` of the user thread this hart runs. `true`: `frame` is what the
/// trap returns to — the instruction again (the page is there, or the thread looks again), or
/// this hart's scheduler loop (the thread parked on a swapped page, or an order took it).
/// `false`: a real fault, the caller reports and kills.
pub(super) fn serve(frame: &mut TrapFrame, va: usize, access: Access) -> bool {
    // User mode is entered from a hart's scheduler loop alone: a fault that finds no task is
    // no missing page.
    let (Some(rec), Some((router, tables))) =
        (super::leave::interrupted(), super::ipc_entry::exit_objects())
    else {
        return false;
    };
    SERVED.fetch_add(1, Ordering::Relaxed);
    // ADR-0082: an order left for this thread (a kill, a freeze) runs before it goes on.
    if rec.pending().is_some() {
        *rec.frame_mut() = *frame;
        if super::pending::run_free(rec) {
            super::leave::leave(frame);
            return true;
        }
    }
    let Some(handle) = rec.address_space() else { return false };
    let (me, spaces) = (crate::sched::runs_here(), tables.address_spaces);
    let t0 = crate::arch::riscv::read_time();
    let (mut filled, mut parked) =
        (crate::mm::populate::fill_free(spaces, handle, va, access), false);
    LONGEST.fetch_max(crate::arch::riscv::read_time().wrapping_sub(t0), Ordering::Relaxed);
    if !filled {
        let (mut tasks, mut scheduler) = (TaskTable::facade(), Scheduler::unlocked());
        let at = (handle, va, access);
        (filled, parked) = whole(frame, me, rec, at, spaces, &mut tasks, &mut scheduler);
    }
    assert!(crate::sync::ranked::holds_none(), "ranked lock held past a page fault");
    if parked {
        super::leave::leave(frame);
    }
    // ADR-0085: the page this fill committed may have crossed a watermark, and a park left its
    // request for the pager — out on this trap, by this hart.
    if crate::mm::pressure_endpoint::pending() {
        let t0 = crate::arch::riscv::read_time();
        crate::mm::pressure_endpoint::dispatch(router);
        super::fault::note_long_step("pressure", t0, me.as_raw(), va);
    }
    filled
}

/// The fault of thread `pid` (record `rec`, running on this hart) at `at` — its space, the
/// address, the access — from the beginning, whatever it is: `(filled, parked)`. Filled and
/// not parked, the trap returns to the instruction; parked, the thread is blocked on its page
/// (`frame` is in its record) and this hart must leave it; not filled, the fault is real.
fn whole(
    frame: &TrapFrame,
    pid: Pid,
    rec: &Record,
    at: (AsHandle, usize, Access),
    spaces: &AddressSpaceManager,
    tasks: &mut TaskTable,
    scheduler: &mut Scheduler,
) -> (bool, bool) {
    let (handle, va, access) = at;
    let t0 = crate::arch::riscv::read_time();
    // The space is held to look and to install, not while the page is made.
    let fill = crate::mm::populate::fill_unheld(spaces, handle, va, access);
    super::fault::note_long_step("fill", t0, pid.as_raw(), va);
    match fill {
        Ok(()) => (true, false),
        Err(FillError::Exhausted) => {
            log_error!(target: "mm", "KINIT: vm commit exhausted (pid={} va=0x{:x})", pid.as_raw(), va);
            (false, false)
        }
        // ADR-0087: `MM: FAIL inflate (…)` named a damaged record; the page is never mapped
        // with wrong bytes.
        Err(FillError::Violation(_) | FillError::Damaged) => (false, false),
        // ADR-0088: the page is on the pager's disk — the thread parks until it is back (its
        // instruction re-executes then); without a pager it can never come back: a real fault.
        Err(FillError::PageIn { token, slot }) => {
            *rec.frame_mut() = *frame;
            match crate::mm::swap::park(pid, token, slot, tasks, scheduler) {
                Park::Parked => (true, true),
                Park::Again => (true, false),
                Park::NoPager => (false, false),
            }
        }
    }
}

/// `(faults served, the longest first fill in ticks)` since the last call.
pub(super) fn take_window() -> (u64, u64) {
    (SERVED.swap(0, Ordering::Relaxed), LONGEST.swap(0, Ordering::Relaxed))
}
