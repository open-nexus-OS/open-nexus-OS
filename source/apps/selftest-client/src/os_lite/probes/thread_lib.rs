// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The runtime's threads and locks on the device (TASK-0366 P1, RFC-0124) — the
//! library every service uses (`nexus-sync`), proven on threads of this harness:
//!   * `locks_proof` -- four threads add under one `Mutex` and no update is lost, nor do two
//!     hold it together; a thread sleeps on a `Condvar` until the first thread's notify; a
//!     `Once` runs once for all of them; a join returns its thread's value; and a lock
//!     without contention — lock, unlock, a notify to nobody, a done `Once` — goes to the
//!     kernel zero times.
//!   * `reply_inbox_proof` -- `test_reject_two_threads_share_a_reply_inbox`: two threads
//!     and the first thread call a service side by side, each gets its own answers (its
//!     nonce in every one); the two have reply channels of their own, different from each
//!     other and from the process's declared inbox, and an exchange that names the shared
//!     inbox from such a thread is refused.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) and the board — `SELFTEST: thread lib ok`,
//!   `SELFTEST: thread reply inbox ok`.
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use nexus_ipc::{exchange, IpcError};
use nexus_service_topology::SlotPair;
use nexus_sync::{kernel_waits, thread, Condvar, Mutex, Once};

use super::super::ipc::clients::cached_samgrd_client;
use crate::markers::{self, emit_line};

const THREADS: usize = 4;
const ROUNDS: usize = 2_000;

// ——— locks ———

/// What the lock guards, and a witness of a second holder.
struct Counted {
    sum: Mutex<usize>,
    held: AtomicU32,
    once: Once,
    ran: AtomicU32,
}

/// Four threads add under the lock: no lost update, no second holder, one run of the `Once`.
fn exclusion() -> bool {
    let state = Arc::new(Counted {
        sum: Mutex::new(0),
        held: AtomicU32::new(0),
        once: Once::new(),
        ran: AtomicU32::new(0),
    });
    let started: Vec<_> = (0..THREADS)
        .map(|idx| {
            let state = state.clone();
            thread::spawn(move || {
                state.once.call_once(|| {
                    state.ran.fetch_add(1, Ordering::AcqRel);
                });
                let mut overlaps = 0_usize;
                for _ in 0..ROUNDS {
                    let mut sum = state.sum.lock();
                    overlaps += usize::from(state.held.swap(1, Ordering::AcqRel) != 0);
                    *sum += 1;
                    state.held.store(0, Ordering::Release);
                }
                (idx, overlaps, thread::current_id())
            })
        })
        .collect();
    let mut ok = true;
    let mut ids = Vec::new();
    for (at, handle) in started.into_iter().enumerate() {
        match handle.and_then(thread::JoinHandle::join) {
            Ok((idx, overlaps, id)) => {
                ok &= idx == at && overlaps == 0 && id != 0 && !ids.contains(&id);
                ids.push(id);
            }
            Err(_) => ok = false,
        }
    }
    let sum = *state.sum.lock();
    ok && sum == THREADS * ROUNDS && state.ran.load(Ordering::Acquire) == 1
}

/// A thread sleeps until the first thread says so.
fn condition() -> bool {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let theirs = gate.clone();
    let waiter = thread::spawn(move || {
        let mut open = theirs.0.lock();
        while !*open {
            open = theirs.1.wait(open);
        }
        7_u32
    });
    // Whether the thread sleeps already or comes later, it finds the gate open or is woken.
    *gate.0.lock() = true;
    gate.1.notify_all();
    waiter.and_then(thread::JoinHandle::join) == Ok(7)
}

/// Without contention nothing goes to the kernel.
fn uncontended() -> bool {
    let lock = Mutex::new(0_u32);
    let nobody = Condvar::new();
    let once = Once::new();
    once.call_once(|| {});
    let before = kernel_waits();
    for _ in 0..ROUNDS {
        *lock.lock() += 1;
        nobody.notify_one();
        once.call_once(|| {});
    }
    kernel_waits() == before && *lock.lock() == ROUNDS as u32
}

pub(crate) fn locks_proof() {
    emit_line(match (exclusion(), condition(), uncontended()) {
        (true, true, true) => markers::M_SELFTEST_THREAD_LIB_OK,
        (false, ..) => markers::M_SELFTEST_THREAD_LIB_FAIL_MUTEX,
        (true, false, _) => markers::M_SELFTEST_THREAD_LIB_FAIL_CONDVAR,
        (true, true, false) => markers::M_SELFTEST_THREAD_LIB_FAIL_UNCONTENDED,
    });
}

// ——— a reply inbox belongs to one thread ———

const PINGS: usize = 64;
/// The threads the proof starts beside the first.
const STARTED: usize = 2;
const REPLY: SlotPair = nexus_service_topology::slots::selftest_client::REPLY;

static NONCE: AtomicU64 = AtomicU64::new(0x7EA0_0000);

/// samgrd's `OP_PING_CAP_MOVE`: the answer is `PONG` and the caller's nonce.
fn ping_frame(nonce: u64) -> [u8; 12] {
    let mut frame = [0u8; 12];
    frame[..4].copy_from_slice(&[b'S', b'M', 1, 3]);
    frame[4..].copy_from_slice(&nonce.to_le_bytes());
    frame
}

/// `PINGS` exchanges on the calling thread, each answer its own.
fn own_answers(sam_send: u32) -> bool {
    (0..PINGS).all(|_| {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let mut out = [0u8; 16];
        let got = exchange::call_into(sam_send, REPLY, &ping_frame(nonce), &mut out);
        got == Ok(12) && out[..4] == *b"PONG" && out[4..12] == nonce.to_le_bytes()
    })
}

/// How many started threads hold a reply channel of their own right now, and its wake.
type Minted = (Mutex<usize>, Condvar);

/// A started thread's part: its answers are its own, its reply channel is its own, and the
/// process's declared inbox is refused it. Returns that channel — and only once the other
/// started thread holds one too: a thread's end closes its channel and frees its slots, so two
/// threads that ran one after the other would be handed the same numbers and "different from
/// each other" would be decided by the schedule (smp1--2026-12-17T13-13-59: the first ended
/// before the second's first exchange, both read the same pair).
fn caller(sam_send: u32, minted: &Minted) -> Option<SlotPair> {
    let answered = own_answers(sam_send);
    let own = nexus_abi::thread::current().reply();
    // Counted whether or not it has one: the other thread is never left waiting.
    let mut held = minted.0.lock();
    *held += 1;
    minted.1.notify_all();
    while *held < STARTED {
        held = minted.1.wait(held);
    }
    drop(held);
    let (send, recv) = own?;
    let own = SlotPair::new(send, recv);
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let shared_refused =
        exchange::send_call(sam_send, REPLY, &ping_frame(nonce)) == Err(IpcError::Unsupported);
    (answered && shared_refused && exchange::reply_of(REPLY) == Ok(own)).then_some(own)
}

pub(crate) fn reply_inbox_proof() {
    let Ok(sam_send) = cached_samgrd_client().map(|sam| sam.slots().0) else {
        emit_line(markers::M_SELFTEST_THREAD_REPLY_INBOX_FAIL_ROUTE);
        return;
    };
    let minted: Arc<Minted> = Arc::new((Mutex::new(0), Condvar::new()));
    let threads: [_; STARTED] = core::array::from_fn(|_| {
        let minted = minted.clone();
        thread::spawn(move || caller(sam_send, &minted))
    });
    // A thread that did not start is counted here: the other never waits for it.
    let unstarted = threads.iter().filter(|started| started.is_err()).count();
    if unstarted > 0 {
        *minted.0.lock() += unstarted;
        minted.1.notify_all();
    }
    // The first thread calls on the declared inbox while the two call on theirs.
    let mine = own_answers(sam_send) && exchange::reply_of(REPLY) == Ok(REPLY);
    let [first, second] = threads.map(|started| started.and_then(thread::JoinHandle::join));
    emit_line(match (mine, first, second) {
        (true, Ok(Some(a)), Ok(Some(b))) if a != b && a != REPLY && b != REPLY => {
            markers::M_SELFTEST_THREAD_REPLY_INBOX_OK
        }
        (true, Ok(Some(_)), Ok(Some(_))) => markers::M_SELFTEST_THREAD_REPLY_INBOX_FAIL_SHARED,
        _ => markers::M_SELFTEST_THREAD_REPLY_INBOX_FAIL_ANSWERS,
    });
}
