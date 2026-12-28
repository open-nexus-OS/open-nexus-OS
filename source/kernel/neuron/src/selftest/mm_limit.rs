// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a process pays for the memory objects it creates, on the real kernel (ADR-0118,
//! RFC-0100 §3, TASK-0111 P0). `KSELFTEST: mm limit ok (charged=… limit=… refused=1 back=1)`
//! proves the charge against the real object table, the real process record and the syscall
//! table: a process with an account of four pages creates a lazy object of three through
//! `vmo_create` — its account holds three pages and the object carries them; a page of it
//! committed takes a frame and asks no account; a second object of two pages for the same
//! payer is refused with the three figures and leaves the account, the table and the pool as
//! they were; the object's end gives the three pages back. The counter, the birth word and the
//! refusal's line are host-tested (`crate::accounting::charge`); the line itself is not
//! printed here — the refusal is taken at the object table, below the syscall that names it.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU marker ladder (`KSELFTEST: mm limit ok (`)

use super::Context;
use crate::cap::CapabilityKind;
use crate::dma_reach::DmaReach;
use crate::mm::charge::{Account, Over};
use crate::mm::vmo::{self, VmoError, VmoKind};
use crate::mm::{frame_pool, PAGE_SIZE};
use crate::syscall::{api, Args, SyscallTable, SYSCALL_VMO_CREATE};
use crate::task::Pid;

/// The account's limit, the object the process creates, and the one that is refused.
const LIMIT: usize = 4 * PAGE_SIZE;
const HELD: usize = 3 * PAGE_SIZE;
const WANT: usize = 2 * PAGE_SIZE;

fn free_frames() -> usize {
    frame_pool::stats().map_or(0, |stats| stats.free)
}

pub(super) fn run_mm_limit_selftest(ctx: &mut Context<'_>) {
    let fail = |step: &str| log_error!(target: "selftest", "KSELFTEST: mm limit FAIL ({})", step);
    ctx.tasks.set_current(Pid::KERNEL);
    let app = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let Some(account) = Account::open(LIMIT as u64) else { return fail("account") };
    // What `exec_vmo` does at a birth: the account is the process's from here on.
    let given = ctx.tasks.task(app).is_some_and(|task| {
        task.process().life.give(|estate| estate.account = Some(account.clone())).is_ok()
    });
    if !given {
        return fail("give");
    }
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys_ctx = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    let sys = &mut sys_ctx;

    // The process creates a lazy object through the syscall: it pays for the whole length.
    sys.tasks.set_current(app);
    let lazy = crate::syscall::api::VMO_CREATE_LAZY;
    let args = Args::new([usize::MAX, HELD, lazy, usize::MAX, 0, 0]);
    let slot = table.dispatch(SYSCALL_VMO_CREATE, sys, &args);
    sys.tasks.set_current(Pid::KERNEL);
    let id = slot.ok().and_then(|slot| match sys.tasks.caps_of(app)?.get(slot).ok()?.kind {
        CapabilityKind::Vmo { id, .. } => Some((slot, id)),
        _ => None,
    });
    let Some((slot, id)) = id else { return fail("create") };
    let charged = account.charged();
    let carried = vmo::with(id, |object| object.charged()) == Some(HELD as u64);

    // A page of it gets its frame: inside what was bought, no account is asked.
    let touched = vmo::commit(id, 0).is_ok();
    let committed = vmo::with(id, |object| object.committed()).unwrap_or(usize::MAX);
    let inside = touched && committed == PAGE_SIZE && account.charged() == charged;

    // One object more would pass the limit: refused, and nothing changed — not the account,
    // not the table, not the pool.
    let (live_before, free_before) = (vmo::stats().0, free_frames());
    let over = Over { charged: HELD as u64, want: WANT as u64, limit: LIMIT as u64 };
    let refusal = vmo::create(WANT, VmoKind::Anon, &DmaReach::ALL, Some(&account));
    let refused = matches!(&refusal, Err(VmoError::OverLimit(figures)) if *figures == over);
    drop(refusal);
    let unchanged = account.charged() == charged
        && vmo::stats().0 == live_before
        && free_frames() == free_before;

    // The object ends — its last capability closed, nobody maps it: the charge is back.
    if let Some(mut caps) = sys.tasks.caps_of_mut(app) {
        let _ = caps.take(slot);
    }
    let ended = vmo::destroy(id) == Ok(vmo::Ended::Freed(HELD));
    let back = ended && account.charged() == 0;
    // The process keeps no account past the proof; the reference goes after the hold.
    let kept = sys.tasks.task(app).and_then(|task| task.process().life.estate.account.take());
    drop(kept);

    if charged == HELD as u64 && carried && inside && refused && unchanged && back {
        log_info!(
            target: "selftest",
            "KSELFTEST: mm limit ok (charged={} limit={} refused={} back={})",
            charged,
            account.limit(),
            u8::from(refused),
            u8::from(back)
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: mm limit FAIL (charged={} limit={} carried={} inside={} refused={} unchanged={} ended={} back={})",
            charged,
            account.limit(),
            carried,
            inside,
            refused,
            unchanged,
            ended,
            back
        );
    }
}
