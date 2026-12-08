// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Waiting on a word and waking through it (RFC-0124 §2–§3): `futex_wait` (77) and
//! `futex_wake` (78). The waiters and the pure rules are `crate::futex`; this is the wait's two
//! steps (ADR-0102) and the loan to a lock's owner.
//!
//! A wait: prepare → link among the word's waiters → read the word with NO lock held → sleep.
//! A waker changes the word before it wakes, so a waiter either reads the new value or is found
//! linked — no interleaving loses the wake (`futex_tests`: every interleaving of one waiter
//! and one waker). No user memory is touched under the bucket's lock (rank 5): a page that is
//! not ready sends the body to the table's handler, which commits it and runs the body again.
//! The kernel never writes the word.
//!
//! The answer of a wake is a mark in the waiter's node, not the word: the blocked call
//! re-executes when its thread runs again, and the word may hold the expected value once more.
//! Every way out of the wait takes the link back and asks for the mark.
//!
//! The owner (flag bit 0): the word names the thread that will wake the caller. That thread
//! borrows the caller's time right while the caller waits — `sched::loan`, with a call's
//! refusals — under three rules: R1 the owner is another live thread of the caller's process
//! (else `ESRCH`: no loan leaves the process, nobody waits for ever on a lock nobody holds);
//! R2 the wake order (`futex::FutexTable::take`); R3 a waker that borrows from a thread still
//! waiting on the word gives the loan back in its wake. A waiter that lent looks at the word
//! again: an owner that let go meanwhile had its R3 look before the loan, and keeps nothing.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `crate::futex` on the host (the table, the rules, the two steps as a model);
//!   `SELFTEST: futex ok` (the syscalls, from threads of the harness) and `KSELFTEST: futex pi
//!   ok` (the loan, on the scheduler's own paths) at boot
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use super::ipc_ctx::{locked, Ipc, IpcResult, Outcome, Slept, Waits};
use super::*;
use crate::futex::{Key, Refused, BATCH};
use crate::sched::record::{self, Words, WORDS};
use crate::sched::{loan, reserve};

/// The word a call names: an aligned user word of the caller's own space — the only space a
/// caller can name.
fn key(ipc: &Ipc<'_>, addr: usize) -> Result<Key, Error> {
    let addr = crate::futex::word_addr(addr, crate::mm::USER_VADDR_LIMIT).map_err(Error::Word)?;
    let space = ipc.rec.space().ok_or(AddressSpaceError::InvalidHandle)?.raw;
    Ok(Key { space, addr })
}

/// What a linked waiter found when it read its word.
enum Look {
    /// The expected value: it sleeps.
    Sleep,
    /// A page of the word is not ready: the table's handler commits it.
    NotReady,
    Refused(Refused),
}

fn word_at(ipc: &Ipc<'_>, addr: usize) -> Option<u32> {
    let mut bytes = [0u8; 4];
    ipc.read(addr, &mut bytes).then(|| u32::from_ne_bytes(bytes))
}

/// R1's question: `id` is a thread of the caller's process, born and not dying.
fn lives_beside(ipc: &Ipc<'_>, id: u32) -> bool {
    record::get(task::Pid::from_raw(id))
        .is_some_and(|rec| rec.is_born() && rec.process_pid() == ipc.process() && rec.is_live())
}

/// The linked caller reads its word — no lock is held — and, for an owner word, lends.
fn look(ipc: &Ipc<'_>, addr: usize, expected: u32, lends: bool) -> Look {
    let Some(word) = word_at(ipc, addr) else { return Look::NotReady };
    if word != expected {
        return Look::Refused(Refused::Changed);
    }
    if !lends {
        return Look::Sleep;
    }
    let owner = match crate::futex::owner_of(word, ipc.me.as_raw(), |id| lives_beside(ipc, id)) {
        Ok(owner) => task::Pid::from_raw(owner),
        Err(refused) => return Look::Refused(refused),
    };
    if !loan::lend_to_owner(ipc.me, owner) {
        return Look::Sleep;
    }
    // The owner may have let go since the first look: its wake asked whether its lender waits
    // on the word (R3) before this loan was made. It changed the word before that wake, so the
    // second look sees it.
    match word_at(ipc, addr) {
        Some(again) if again == expected => Look::Sleep,
        Some(_) => Look::Refused(Refused::Changed),
        None => Look::NotReady,
    }
}

/// `SYSCALL_FUTEX_WAIT` (77). Args: (addr, expected, deadline_ns, flags).
pub(super) fn sys_futex_wait(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    // The word's page is committed before the body runs: it reads with no lock and no fault.
    crate::futex::word_addr(args.get(0), crate::mm::USER_VADDR_LIMIT).map_err(Error::Word)?;
    ensure_user_range(ctx, args.get(0), 4, UserAccess::Read)?;
    let out = wait(&ctx.ipc()?, args);
    locked(ctx, out)
}

/// The wait's body.
pub(super) fn wait(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let out = wait_linked(ipc, args);
    // The caller runs on: what it lent its lock's owner is its own again (a wake does the same
    // for a caller that blocked).
    if !matches!(out, Ok(Outcome::Blocked(_))) {
        loan::take_back(ipc.me);
    }
    out
}

fn wait_linked(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let key = key(ipc, args.get(0))?;
    let expected = args.get(1) as u32;
    let deadline_ns = args.get(2) as u64;
    let lends = crate::futex::owner_flag(args.get(3)).map_err(Error::Word)?;
    let me = ipc.me.as_raw();
    // Every way out: the link is taken back, and a wake that came first is the answer.
    let woken = || {
        let _ = WORDS.unlink(&Words, me);
        ipc.rec.word().take_woken()
    };

    if deadline_ns != 0 {
        crate::trap::arm_wakeup(ipc.timer, deadline_ns);
    }
    loop {
        // Also the call's re-execution after its block: the mark of the wake that ended it.
        if woken() {
            return Ok(Outcome::Done(0));
        }
        if deadline_ns != 0 && ipc.timer.now() >= deadline_ns {
            return Err(Error::Ipc(ipc::IpcError::TimedOut));
        }
        ipc.prepare(BlockReason::Futex { addr: key.addr, deadline_ns });
        WORDS.register(&Words, key, me, reserve::deadline_of(ipc.me));
        let refused = match look(ipc, key.addr, expected, lends) {
            Look::Sleep => None,
            Look::NotReady => Some(Ok(Outcome::Locked)),
            Look::Refused(refused) => Some(Err(Error::Word(refused))),
        };
        if let Some(out) = refused {
            ipc.abort();
            return if woken() { Ok(Outcome::Done(0)) } else { out };
        }
        match ipc.sleep() {
            Slept::Blocked => return Ok(Outcome::Blocked(Waits::Word)),
            Slept::Order => {
                // The mark of a wake stays for the re-execution after the order.
                let _ = WORDS.unlink(&Words, me);
                return Ok(Outcome::Locked);
            }
            Slept::Woken => {}
        }
    }
}

/// `SYSCALL_FUTEX_WAKE` (78). Args: (addr, n).
pub(super) fn sys_futex_wake(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = wake(&ctx.ipc()?, args);
    locked(ctx, out)
}

/// The wake's body.
pub(super) fn wake(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let key = key(ipc, args.get(0))?;
    Ok(Outcome::Done(wake_key(ipc.me, key, args.get(1), |id| ipc.wake(id))))
}

/// A wake through `key` by thread `me`, of up to `count` waiters: they are taken a batch a hold
/// and made runnable by `wake` with no lock held. How many.
pub(crate) fn wake_key(me: task::Pid, key: Key, count: usize, mut wake: impl FnMut(u32)) -> usize {
    // R3: an owner that lets go keeps no waiter's time. A lender that is woken below takes its
    // right back by its wake; one that stays on the word gets it back here.
    let lender = record::get(me).map_or(0, |rec| rec.loan().lender());
    if lender != 0 && WORDS.waits_on(&Words, key, lender) {
        loan::give_back(me);
    }
    let mut woke = 0;
    while woke < count {
        let mut batch = [0u32; BATCH];
        let want = (count - woke).min(BATCH);
        let n = WORDS.take(&Words, key, &mut batch[..want]);
        batch[..n].iter().copied().for_each(&mut wake);
        woke += n;
        if n < want {
            break;
        }
    }
    woke
}
