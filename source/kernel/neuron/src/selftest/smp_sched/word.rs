// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a lock's owner borrows its waiter's time right (TASK-0364 P3, RFC-0124 §3) through
//! the kernel's own paths — the word's waiters (`sched::record::WORDS`), the loan a wait makes
//! (`loan::lend_to_owner`), the wake's body (`syscall::api::futex::wake_key`), the scheduler's
//! meter. The selftest harness in userspace holds no time right, so the loan is proven here;
//! the syscalls, the wake counts and the owner word's refusals are `SELFTEST: futex ok`.
//!   * The loan runs at once: an owner already QUEUED behind a hog of eight times its weight
//!     runs twenty budgets in full from the moment a waiter with a fifth of the hart links —
//!     and none once its wake took that waiter.
//!   * The rules: a waiter with no time right lends none; a waiter's rank is its right's
//!     deadline; a wake takes the earlier deadline first (R2); an owner that borrows from a
//!     waiter still on the word gives the right back in its wake (R3); a wake leaves its mark
//!     in each waiter; a waiter that leaves its word is found there no more.
//!
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `KSELFTEST: futex pi ok` on the multi-hart lanes and the board
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use super::super::Context;
use super::time_right::{drive, queued, PERIOD_NS, SHARE_PPM};
use crate::futex::Key;
use crate::hal::platform::ns_to_ticks;
use crate::sched::record::{self, Words, WORDS};
use crate::sched::{loan, meter, reserve, QosClass};
use crate::syscall::api::futex::wake_key;
use crate::task::wake::{abort_block, prepare_block};
use crate::task::{BlockReason, Pid};
use crate::types::CpuId;
use crate::{log_error, log_info};

/// The budgets the owner is driven through.
const BUDGETS: usize = 20;
/// A word of a space no process has: the proof's waiters are the only ones on it.
const WORD: Key = Key { space: u32::MAX, addr: 0x1000 };
const WAIT: BlockReason = BlockReason::Futex { addr: WORD.addr, deadline_ns: 0 };

pub(super) fn run(ctx: &mut Context<'_>, boot: CpuId) {
    let [waiter, second, owner, crowd] =
        [(); 4].map(|()| ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler));
    let root = reserve::selftest_root();
    let before = reserve::held(root);
    let Ok(right) = reserve::derive(root, 2 * SHARE_PPM, 0) else {
        log_error!(target: "selftest", "KSELFTEST: futex pi FAIL (derive)");
        return;
    };
    let on_boot = || core::iter::once(boot.as_index());
    let bound = reserve::bind(waiter, right, SHARE_PPM, PERIOD_NS, on_boot()).is_ok()
        && reserve::bind(second, right, SHARE_PPM, PERIOD_NS, on_boot()).is_ok();
    let lent0 = loan::count();
    let marked = |pid: Pid| record::get(pid).is_some_and(|rec| rec.word().take_woken());
    let link = |pid: Pid, rank: u64| {
        prepare_block(pid, WAIT);
        WORDS.register(&Words, WORD, pid.as_raw(), rank);
    };

    // A waiter's rank is its time right's deadline, and a thread with no right lends none.
    let ranked = reserve::deadline_of(waiter) != 0 && reserve::deadline_of(owner) == 0;
    let none_to_lend = !loan::lend_to_owner(owner, crowd) && !loan::borrows(crowd);

    // The loan runs at once: the owner is queued behind the hog already when the waiter links.
    ctx.scheduler.selftest_reset_cpu(boot);
    let ready =
        queued(ctx, boot, owner, QosClass::Normal) && queued(ctx, boot, crowd, QosClass::PerfBurst);
    link(waiter, reserve::deadline_of(waiter));
    let lent =
        loan::lend_to_owner(waiter, owner) && reserve::hart_of(owner) == Some(boot.as_index());
    let (overruns0, ran0) = (reserve::counts().0, meter::runtime_ns(owner));
    let limit = 4 * BUDGETS as u64 * ns_to_ticks(PERIOD_NS);
    let _ = drive(ctx, boot, limit, || reserve::counts().0 - overruns0 >= BUDGETS);
    let budgets = reserve::counts().0 - overruns0;
    let ran_us = (meter::runtime_ns(owner) - ran0) / 1_000;
    let budget_us = PERIOD_NS / 5 / 1_000;
    // The owner lets go: its wake takes the waiter, and the waiter's wake takes the right back.
    let took = wake_key(owner, WORD, 1, |id| {
        let _ = ctx.tasks.wake(Pid::from_raw(id), ctx.scheduler);
    });
    abort_block(waiter);
    ctx.scheduler.purge(waiter);
    let by_wake = took == 1 && marked(waiter) && !loan::borrows(owner);
    let taken = reserve::counts().0;
    let _ = drive(ctx, boot, BUDGETS as u64 * ns_to_ticks(PERIOD_NS) / 2, || false);
    let after = reserve::counts().0 - taken;
    ctx.scheduler.selftest_reset_cpu(boot);
    ctx.scheduler.purge(owner);
    ctx.scheduler.purge(crowd);
    let ran = ready && lent && budgets >= BUDGETS && ran_us + 1 >= budgets as u64 * budget_us;

    // R2 and R3: the owner borrows from the waiter that came first; its wake of one takes the
    // earlier deadline — the second — and the first, still on the word, has its right back.
    link(waiter, 200);
    link(second, 100);
    let lent_again = loan::lend_to_owner(waiter, owner);
    let mut first = 0;
    let one = wake_key(owner, WORD, 1, |id| first = id);
    let by_order = one == 1 && first == second.as_raw();
    let given_back =
        lent_again && !loan::borrows(owner) && WORDS.waits_on(&Words, WORD, waiter.as_raw());
    let rest = wake_key(owner, WORD, usize::MAX, |_| {});
    abort_block(waiter);
    abort_block(second);
    let marks = rest == 1 && marked(waiter) && marked(second) && !marked(second);

    // A waiter that leaves its word — its deadline, its exit — is found there no more.
    link(second, 100);
    let left = record::leave_word(second)
        && !WORDS.waits_on(&Words, WORD, second.as_raw())
        && wake_key(owner, WORD, usize::MAX, |_| {}) == 0
        && !marked(second);
    abort_block(second);

    let lent_count = loan::count() - lent0;
    reserve::release(waiter);
    reserve::release(second);
    let balanced =
        reserve::revoke(right).is_ok() && reserve::audit() && reserve::held(root) == before;

    let rules = bound && ranked && none_to_lend && by_order && given_back && marks && left;
    if ran && after == 0 && by_wake && rules && balanced {
        log_info!(
            target: "selftest",
            "KSELFTEST: futex pi ok (budgets={} of_us={} ran_us={} after_wake={} lent={})",
            budgets,
            budget_us,
            ran_us,
            after,
            lent_count
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: futex pi FAIL (ready={} lent={} budgets={} ran_us={} after_wake={} wake={} ranked={} none={} order={} back={} marks={} left={} balanced={})",
            ready,
            lent,
            budgets,
            ran_us,
            after,
            by_wake,
            ranked,
            none_to_lend,
            by_order,
            given_back,
            marks,
            left,
            balanced
        );
    }
}
