// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Waiting on a word (RFC-0124 §2–§3): the waiters of every word of every address
//! space, and the pure rules of a wait. A waiter is found by its key — the caller's address
//! space and the word's address; nothing else names a word, so no wake crosses spaces. The
//! table is a fixed width of buckets, each behind its own lock (class `ipc`, rank 5); the
//! waiters of a bucket are linked through a node in each thread's scheduling record — a thread
//! waits on at most one word, so a wait allocates nothing and no count refuses it.
//!
//! The table never touches user memory and never blocks or wakes a thread: the syscall
//! (`syscall::api::futex`) registers, reads the word with no lock held, and sleeps
//! (ADR-0102's two steps); a waker takes waiters here and wakes them outside the hold. A wake
//! leaves its mark in the node (`WOKEN`), because the waiter's syscall re-executes when it
//! runs again and the word may hold the expected value once more: the mark is the answer.
//!
//! A wake takes the waiters that wait with a time right first, earliest deadline first, then
//! the others in the order they came (R2).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below — the wake order, the keys' separation
//!   (`test_reject_wake_in_a_foreign_space`), the owner rule
//!   (`test_reject_futex_owner_outside_the_process`), the word's address rule, and the two-step
//!   wait against a waker over every interleaving of one waiter and seeded interleavings of
//!   several (no lost wake); `SELFTEST: futex ok`, `KSELFTEST: futex pi ok` at boot
//! INVARIANTS:
//! - A node is in at most one bucket's list, and only while its state is `WAITING`; its key
//!   and its links change under that bucket's lock only.
//! - `WOKEN` is set by the hold that unlinks the node for a wake and cleared by the node's own
//!   thread; no other path leaves it.
//!
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;

/// The table's buckets: a width, not a bound — a bucket's list is as long as its waiters.
pub const WIDTH: usize = 64;
const _: () = assert!(WIDTH.is_power_of_two());

/// Waiters a wake takes in one hold of a bucket; it repeats until it has its count.
pub const BATCH: usize = 16;

/// `FUTEX_WAIT`'s flag: the word names the thread that will wake the caller in its low bits.
pub const FLAG_OWNER: usize = 1;
/// The bits of an owner word that are its holder's thread id.
pub const OWNER_MASK: u32 = (1 << 30) - 1;

const IDLE: u8 = 0;
const WAITING: u8 = 1;
const WOKEN: u8 = 2;

/// What names a word: the address space and the address in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub space: u32,
    pub addr: usize,
}

impl Key {
    fn bucket(self) -> usize {
        let mixed = ((u64::from(self.space) << 32) | ((self.addr as u64 >> 2) & 0xffff_ffff))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (mixed >> 40) as usize & (WIDTH - 1)
    }
}

/// A thread's place among the waiters: in its scheduling record, one per thread.
pub struct Node {
    space: AtomicU32,
    addr: AtomicUsize,
    /// The next waiter of the bucket (a thread id; 0: none).
    next: AtomicU32,
    /// The deadline of the time right the thread waits with (0: none) — its rank in a wake.
    deadline: AtomicU64,
    state: AtomicU8,
}

impl Node {
    pub const fn new() -> Self {
        Self {
            space: AtomicU32::new(0),
            addr: AtomicUsize::new(0),
            next: AtomicU32::new(0),
            deadline: AtomicU64::new(0),
            state: AtomicU8::new(IDLE),
        }
    }

    fn key(&self) -> Key {
        Key { space: self.space.load(Ordering::Acquire), addr: self.addr.load(Ordering::Acquire) }
    }

    fn waits_on(&self, key: Key) -> bool {
        // The state first: a node that waits has had its key written before (`register`).
        self.state.load(Ordering::Acquire) == WAITING && self.key() == key
    }

    /// The node's own thread asks whether a wake ended its wait, once: the mark is taken.
    pub fn take_woken(&self) -> bool {
        self.state.compare_exchange(WOKEN, IDLE, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

impl Default for Node {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the table finds a thread's node: the scheduling records in the kernel.
pub trait Nodes {
    fn node(&self, id: u32) -> Option<&Node>;
}

/// The waiters of every word.
pub struct FutexTable {
    /// A bucket: its first waiter (a thread id; 0: none).
    buckets: [RankedLock<u32>; WIDTH],
}

impl FutexTable {
    pub const fn new() -> Self {
        Self { buckets: [const { RankedLock::new(Class::Ipc, 0) }; WIDTH] }
    }

    /// Thread `id` waits on `key` from now, after the waiters already there; `deadline` is its
    /// time right's (0: it waits with none). A node that still waits elsewhere is taken out
    /// first — a thread waits on one word.
    pub fn register<N: Nodes>(&self, nodes: &N, key: Key, id: u32, deadline: u64) {
        let Some(node) = nodes.node(id) else { return };
        let _ = self.unlink(nodes, id);
        let mut head = self.buckets[key.bucket()].lock();
        node.space.store(key.space, Ordering::Release);
        node.addr.store(key.addr, Ordering::Release);
        node.next.store(0, Ordering::Release);
        node.deadline.store(deadline, Ordering::Release);
        match last(nodes, *head) {
            Some(tail) => tail.next.store(id, Ordering::Release),
            None => *head = id,
        }
        node.state.store(WAITING, Ordering::Release);
    }

    /// Thread `id` waits no more, if it did: its own syscall on every way out, a deadline, its
    /// exit. A mark a wake left stays — the wake counted the thread. Whether it was waiting.
    pub fn unlink<N: Nodes>(&self, nodes: &N, id: u32) -> bool {
        let Some(node) = nodes.node(id) else { return false };
        if node.state.load(Ordering::Acquire) != WAITING {
            return false;
        }
        let key = node.key();
        let mut head = self.buckets[key.bucket()].lock();
        // Looked at again in the hold: a waker may have taken it, and its thread begun another
        // wait (whose key was written before its state).
        if !node.waits_on(key) {
            return false;
        }
        remove(nodes, &mut head, id, node);
        node.state.store(IDLE, Ordering::Release);
        true
    }

    /// Takes up to `out.len()` waiters of `key` for a wake — those with a time right first,
    /// earliest deadline first, then the others as they came — and marks each woken. The
    /// caller wakes them with no lock held. How many.
    pub fn take<N: Nodes>(&self, nodes: &N, key: Key, out: &mut [u32]) -> usize {
        let mut head = self.buckets[key.bucket()].lock();
        let mut taken = 0;
        while taken < out.len() {
            let Some((id, node)) = first_in_order(nodes, *head, key) else { break };
            remove(nodes, &mut head, id, node);
            node.state.store(WOKEN, Ordering::Release);
            out[taken] = id;
            taken += 1;
        }
        taken
    }

    /// Whether thread `id` waits on `key` (R3: a waker that borrows from it gives back).
    pub fn waits_on<N: Nodes>(&self, nodes: &N, key: Key, id: u32) -> bool {
        let _held = self.buckets[key.bucket()].lock();
        nodes.node(id).is_some_and(|node| node.waits_on(key))
    }
}

impl Default for FutexTable {
    fn default() -> Self {
        Self::new()
    }
}

/// The last node of the list that starts at `head`.
fn last<N: Nodes>(nodes: &N, head: u32) -> Option<&Node> {
    let mut at = nodes.node(head).filter(|_| head != 0)?;
    loop {
        match at.next.load(Ordering::Acquire) {
            0 => return Some(at),
            next => at = nodes.node(next)?,
        }
    }
}

/// Takes `node` (thread `id`) out of the list that starts at `head`.
fn remove<N: Nodes>(nodes: &N, head: &mut u32, id: u32, node: &Node) {
    let next = node.next.swap(0, Ordering::AcqRel);
    if *head == id {
        *head = next;
        return;
    }
    let mut at = *head;
    while let Some(prev) = nodes.node(at).filter(|_| at != 0) {
        let after = prev.next.load(Ordering::Acquire);
        if after == id {
            prev.next.store(next, Ordering::Release);
            return;
        }
        at = after;
    }
}

/// The waiter of `key` a wake takes next (R2).
fn first_in_order<N: Nodes>(nodes: &N, head: u32, key: Key) -> Option<(u32, &Node)> {
    let mut best: Option<(u32, &Node, u64)> = None;
    let mut at = head;
    while let Some(node) = nodes.node(at).filter(|_| at != 0) {
        if node.waits_on(key) {
            let deadline = node.deadline.load(Ordering::Acquire);
            let better = match best {
                None => true,
                // A time right before none; among time rights the earlier deadline; a tie and
                // two without one keep the one that came first.
                Some((_, _, 0)) => deadline != 0,
                Some((_, _, held)) => deadline != 0 && deadline < held,
            };
            if better {
                best = Some((at, node, deadline));
            }
        }
        at = node.next.load(Ordering::Acquire);
    }
    best.map(|(id, node, _)| (id, node))
}

/// Why a wait or a wake is refused before anything is registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The word's address is null, unaligned or not a user address.
    Address,
    /// A flag bit no kernel defines.
    Flags,
    /// The word does not hold the expected value: the caller looks again.
    Changed,
    /// The owner the word names is not another live thread of the caller's process (R1).
    OwnerGone,
}

/// The address of a word a wait or a wake names: a 32-bit word of user memory below `limit`.
pub fn word_addr(addr: usize, limit: usize) -> Result<usize, Refused> {
    let end = addr.checked_add(4).ok_or(Refused::Address)?;
    if addr == 0 || addr % 4 != 0 || end > limit {
        return Err(Refused::Address);
    }
    Ok(addr)
}

/// A wait's flags: whether the word names its owner.
pub fn owner_flag(flags: usize) -> Result<bool, Refused> {
    match flags {
        0 => Ok(false),
        FLAG_OWNER => Ok(true),
        _ => Err(Refused::Flags),
    }
}

/// R1: the thread `word` names as its owner, for a wait by thread `me` — another live thread
/// of the caller's process (`lives_beside_me`), or the wait is refused: no loan leaves the
/// process, and nobody waits for ever on a lock nobody holds.
pub fn owner_of(
    word: u32,
    me: u32,
    lives_beside_me: impl FnOnce(u32) -> bool,
) -> Result<u32, Refused> {
    let owner = word & OWNER_MASK;
    if owner == 0 || owner == me || !lives_beside_me(owner) {
        return Err(Refused::OwnerGone);
    }
    Ok(owner)
}

#[cfg(test)]
#[path = "futex_tests.rs"]
mod tests;
