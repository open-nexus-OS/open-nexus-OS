// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a process pays for the memory objects it creates (ADR-0118, RFC-0100 §3, TASK-0111
//! P0). An [`Account`] is the process's counter — the bytes of the objects it pays for — and its
//! limit, a fact of its birth. A [`Charge`] is admission bought for one object's whole length: it
//! lives in the object (`vmo::VmoObject`) and gives its bytes back when the object drops,
//! whichever path ended it. The limit is asked where an object is created and nowhere else: a
//! page fault commits inside what was bought and never comes here. Also here, because they are
//! one rule with the account: `exec_vmo`'s birth word ([`decode_birth`]), whose account a
//! newborn gets ([`account_at_birth`]), and the refusal's console line ([`Refusal`]). Pure, so
//! all of it runs on the host; a child of `accounting`, which the crate root includes un-gated.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal (the birth word and the line are ABI: ADR-0118)
//! TEST_COVERAGE: `tests` below (the counter, two threads, the birth rule, the line, and a model
//!   of the object table for the create/close/commit rules); QEMU `KSELFTEST: mm limit ok (`
//! INVARIANTS: `charged` is the sum of the bytes of the live `Charge`s and never above `limit`;
//!   a refused charge changes nothing; a `Charge` gives back exactly once, in its `Drop`; no
//!   lock: the counter is one compare-and-swap loop with the overflow checked; a limited
//!   account's newborn shares it; no killable process is born without a limit.
//! ADR: docs/adr/0118-a-process-pays-for-the-memory-objects-it-creates-an-apps-limit-is-a-fact-of-its-birth.md

use alloc::sync::Arc;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

/// The limit of an account that has none.
pub const NO_LIMIT: u64 = u64::MAX;

/// What a process pays for, and how far it may go.
#[derive(Debug)]
pub struct Account {
    /// The bytes of the objects that carry a [`Charge`] for this account.
    charged: AtomicU64,
    /// Never changes after the birth; [`NO_LIMIT`]: counted, never refused.
    limit: u64,
    /// Charges refused so far: the rate of the refusal's line.
    refused: AtomicU64,
}

/// A charge refused: the three figures of the moment. Nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Over {
    /// What the account held when it was asked.
    pub charged: u64,
    /// The bytes asked for.
    pub want: u64,
    /// The account's limit.
    pub limit: u64,
}

/// Admission for `bytes` of one object. Neither `Copy` nor `Clone`: its drop is the object's end.
#[must_use = "a charge dropped at once gives its bytes straight back"]
#[derive(Debug)]
pub struct Charge {
    account: Arc<Account>,
    bytes: u64,
}

impl Account {
    /// The bytes one account takes from the kernel heap (the account and its reference counts).
    const HEAP_BYTES: usize = core::mem::size_of::<Self>() + 2 * core::mem::size_of::<usize>();

    /// An account that holds nothing, with `limit` bytes ([`NO_LIMIT`]: none).
    pub const fn new(limit: u64) -> Self {
        Self { charged: AtomicU64::new(0), limit, refused: AtomicU64::new(0) }
    }

    /// A new account on the kernel heap, or `None` when the heap above its reserve cannot hold
    /// it (ADR-0091): the birth is refused, the kernel never panics.
    pub fn open(limit: u64) -> Option<Arc<Self>> {
        crate::kheap::admits(Self::HEAP_BYTES).then(|| Arc::new(Self::new(limit)))
    }

    /// Buys admission for `bytes`: granted only while `charged + bytes <= limit`, in one
    /// compare-and-swap loop — two harts charging at once never pass the limit together. A sum
    /// that overflows is a refusal like any other.
    pub fn charge(self: &Arc<Self>, bytes: u64) -> Result<Charge, Over> {
        let mut charged = self.charged.load(Ordering::Acquire);
        loop {
            let over = Over { charged, want: bytes, limit: self.limit };
            let next = charged.checked_add(bytes).filter(|next| *next <= self.limit).ok_or(over)?;
            match self.charged.compare_exchange_weak(
                charged,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(Charge { account: Arc::clone(self), bytes }),
                Err(now) => charged = now,
            }
        }
    }

    /// The bytes charged now.
    pub fn charged(&self) -> u64 {
        self.charged.load(Ordering::Acquire)
    }

    /// The limit ([`NO_LIMIT`]: none).
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Whether the account has a limit.
    pub fn limited(&self) -> bool {
        self.limit != NO_LIMIT
    }

    /// Counts one refusal and answers how many there were, this one included.
    pub fn note_refusal(&self) -> u64 {
        self.refused.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }

    /// The refusal of `over` to the process `pid` (identity `sid`), counted; the line to print
    /// on the 1st, 2nd, 4th, 8th … of this account (`accounting::log_exhaustion`), else `None`.
    pub fn refusal(&self, pid: u32, sid: u64, over: Over) -> Option<Refusal> {
        let n = self.note_refusal();
        super::log_exhaustion(n).then_some(Refusal { pid, sid, over, n })
    }
}

impl Charge {
    /// The bytes this charge holds.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        // Exactly the bytes its own compare-and-swap added: the counter cannot pass below zero.
        self.account.charged.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// The kernel's line for a refused charge (ADR-0118), stable:
/// `KINIT: mm limit (pid= sid= want= charged= limit= n=)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The process that asked.
    pub pid: u32,
    /// Its kernel-derived identity.
    pub sid: u64,
    /// The figures of the refusal.
    pub over: Over,
    /// Which refusal of the account this is.
    pub n: u64,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Over { charged, want, limit } = self.over;
        write!(
            f,
            "KINIT: mm limit (pid={} sid={:#x} want={} charged={} limit={} n={})",
            self.pid, self.sid, want, charged, limit, self.n
        )
    }
}

/// `exec_vmo` arg 5, bit 0 (ADR-0082): the parent may kill the process, and the kernel's last
/// resort may take it.
pub const BIRTH_KILLABLE: usize = 1 << 0;
/// Bits 1..=11: no meaning yet — set, the birth is refused (deny-by-default on the word).
const BIRTH_RESERVED: usize = 0xffe;
/// Bits 12..=63: the limit in 4 KiB pages; 0 = none. The word without its low 12 bits is the
/// limit in bytes, so no shift can overflow.
const BIRTH_LIMIT_MASK: usize = !0xfff;

/// What `exec_vmo`'s sixth argument says about the newborn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BirthWord {
    pub killable: bool,
    /// Bytes; [`NO_LIMIT`]: the word named none.
    pub limit: u64,
}

/// Why a birth is refused before anything of it exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadBirth {
    /// A bit of 1..=11 is set.
    Reserved,
    /// Killable and no limit, from a spawner that has none either: no app without a limit.
    KillableWithoutLimit,
    /// The kernel heap cannot hold a new account (ADR-0091).
    NoMemory,
}

/// Decodes `exec_vmo`'s sixth argument: bit 0 killable, bits 1..=11 zero, bits 12..=63 the limit
/// in pages (0 = none).
pub fn decode_birth(word: usize) -> Result<BirthWord, BadBirth> {
    if word & BIRTH_RESERVED != 0 {
        return Err(BadBirth::Reserved);
    }
    let limit = match (word & BIRTH_LIMIT_MASK) as u64 {
        0 => NO_LIMIT,
        bytes => bytes,
    };
    Ok(BirthWord { killable: word & BIRTH_KILLABLE != 0, limit })
}

/// The account a process is born with. A limited spawner's child SHARES the spawner's account —
/// starting processes is no way past a limit — and the word's own limit is ignored. Otherwise
/// the child gets a new account with the word's limit; killable without one is refused.
/// `spawner`: `None` for the kernel's own spawn (init), which has no account to share.
pub fn account_at_birth(
    spawner: Option<&Arc<Account>>,
    word: BirthWord,
) -> Result<Arc<Account>, BadBirth> {
    if let Some(shared) = spawner.filter(|account| account.limited()) {
        return Ok(Arc::clone(shared));
    }
    if word.killable && word.limit == NO_LIMIT {
        return Err(BadBirth::KillableWithoutLimit);
    }
    Account::open(word.limit).ok_or(BadBirth::NoMemory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const PAGE: u64 = 4096;

    fn account(limit: u64) -> Arc<Account> {
        Account::open(limit).expect("the host heap admits an account")
    }

    #[test]
    fn test_reject_charge_past_the_limit() {
        let account = account(4 * PAGE);
        let held = account.charge(3 * PAGE).expect("inside the limit");
        let over = account.charge(2 * PAGE).expect_err("one page too many");
        assert_eq!(over, Over { charged: 3 * PAGE, want: 2 * PAGE, limit: 4 * PAGE });
        assert_eq!(account.charged(), 3 * PAGE, "a refused charge changes nothing");
        let exact = account.charge(PAGE).expect("exactly to the limit is inside it");
        assert_eq!(account.charged(), account.limit());
        assert!(account.charge(1).is_err(), "one byte past the limit");
        drop((held, exact));
        assert_eq!(account.charged(), 0);
    }

    #[test]
    fn test_reject_charge_that_overflows() {
        let account = account(NO_LIMIT);
        let held = account.charge(u64::MAX - PAGE).expect("an unlimited account counts");
        let over = account.charge(2 * PAGE).expect_err("the sum does not fit the counter");
        assert_eq!(over, Over { charged: u64::MAX - PAGE, want: 2 * PAGE, limit: NO_LIMIT });
        assert_eq!(account.charged(), u64::MAX - PAGE, "nothing wrapped");
        drop(held);
        assert_eq!(account.charged(), 0);
    }

    #[test]
    fn a_charge_is_given_back_exactly_once_when_it_drops() {
        let account = account(8 * PAGE);
        let first = account.charge(5 * PAGE).unwrap();
        let second = account.charge(2 * PAGE).unwrap();
        assert_eq!((first.bytes(), second.bytes()), (5 * PAGE, 2 * PAGE));
        assert_eq!(account.charged(), 7 * PAGE);
        // Moved, the charge is still one: its bytes go back where the last owner drops it.
        let moved = Some(first);
        assert_eq!(account.charged(), 7 * PAGE);
        drop(moved);
        assert_eq!(account.charged(), 2 * PAGE);
        drop(second);
        assert_eq!(account.charged(), 0);
        // The charge keeps its account alive: the last one may be the account's last owner.
        let last = account.charge(PAGE).unwrap();
        let weak = Arc::downgrade(&account);
        drop(account);
        assert_eq!(weak.upgrade().map(|account| account.charged()), Some(PAGE));
        drop(last);
        assert!(weak.upgrade().is_none(), "the account went with its last charge");
    }

    #[test]
    fn two_threads_charging_never_pass_the_limit() {
        const ROUNDS: usize = 20_000;
        let account = account(3 * PAGE);
        let peak = Arc::new(AtomicU64::new(0));
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let (account, peak) = (Arc::clone(&account), Arc::clone(&peak));
                std::thread::spawn(move || {
                    let mut refused = 0u64;
                    for _ in 0..ROUNDS {
                        // Two pages each: both at once would be four, one page past the limit.
                        match account.charge(2 * PAGE) {
                            Ok(charge) => {
                                peak.fetch_max(account.charged(), Ordering::AcqRel);
                                assert!(account.charged() <= account.limit());
                                drop(charge);
                            }
                            Err(over) => {
                                assert!(over.charged + over.want > over.limit);
                                refused += 1;
                            }
                        }
                    }
                    refused
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("no assertion failed in a worker");
        }
        assert!(peak.load(Ordering::Acquire) <= 3 * PAGE);
        assert_eq!(account.charged(), 0, "every granted charge came back");
    }

    #[test]
    fn an_unlimited_account_counts_and_never_refuses() {
        let account = account(NO_LIMIT);
        assert!(!account.limited());
        let charges: Vec<Charge> =
            (0..64).map(|_| account.charge(1 << 30).expect("no limit")).collect();
        assert_eq!(account.charged(), 64 << 30);
        drop(charges);
        assert_eq!(account.charged(), 0);
        assert_eq!(account.note_refusal(), 1, "nothing was refused before this count");
    }

    #[test]
    fn the_refusal_line_names_pid_sid_want_charged_and_limit() {
        let account = account(64 << 20);
        let _held = account.charge(60 << 20).unwrap();
        let over = account.charge(8 << 20).unwrap_err();
        let first = account.refusal(7, 0xabc, over).expect("the first refusal is printed");
        assert_eq!(
            std::format!("{first}"),
            "KINIT: mm limit (pid=7 sid=0xabc want=8388608 charged=62914560 limit=67108864 n=1)"
        );
        // The 1st, 2nd, 4th, 8th … of this account; every one is counted.
        let printed: Vec<u64> =
            (2..=9).filter_map(|_| account.refusal(7, 0xabc, over)).map(|line| line.n).collect();
        assert_eq!(printed, [2, 4, 8]);
        assert_eq!(account.note_refusal(), 10);
    }

    #[test]
    fn the_birth_word_is_killable_and_a_limit_in_pages() {
        assert_eq!(decode_birth(0), Ok(BirthWord { killable: false, limit: NO_LIMIT }));
        assert_eq!(decode_birth(1), Ok(BirthWord { killable: true, limit: NO_LIMIT }));
        let word = (16384usize << 12) | BIRTH_KILLABLE;
        assert_eq!(decode_birth(word), Ok(BirthWord { killable: true, limit: 64 << 20 }));
        // Every bit of the page field is the limit's: the largest word is still below `NO_LIMIT`.
        let largest = decode_birth(usize::MAX & !0xffe).expect("no reserved bit");
        assert!(largest.limit < NO_LIMIT && largest.limit % PAGE == 0);
    }

    #[test]
    fn test_reject_exec_flag_bits_1_to_11() {
        for bit in 1..=11 {
            assert_eq!(decode_birth(1 << bit), Err(BadBirth::Reserved), "bit {bit}");
            let with_limit = (1usize << bit) | (256 << 12) | BIRTH_KILLABLE;
            assert_eq!(decode_birth(with_limit), Err(BadBirth::Reserved), "bit {bit}");
        }
        assert!(decode_birth(1 << 12).is_ok(), "bit 12 is the limit's lowest");
    }

    #[test]
    fn test_reject_exec_killable_without_limit() {
        let killable = decode_birth(BIRTH_KILLABLE).unwrap();
        // From the kernel itself and from an unlimited spawner (init, execd): refused.
        assert_eq!(account_at_birth(None, killable).unwrap_err(), BadBirth::KillableWithoutLimit);
        let service = account(NO_LIMIT);
        assert_eq!(
            account_at_birth(Some(&service), killable).unwrap_err(),
            BadBirth::KillableWithoutLimit
        );
        // A service is born without a limit, with an account of its own that counts.
        let plain = account_at_birth(Some(&service), decode_birth(0).unwrap()).unwrap();
        assert!(!plain.limited() && !Arc::ptr_eq(&plain, &service));
        // An app: killable, with the limit the word carries.
        let app = decode_birth((16384 << 12) | BIRTH_KILLABLE).unwrap();
        let born = account_at_birth(Some(&service), app).unwrap();
        assert_eq!((born.limit(), born.charged()), (64 << 20, 0));
    }

    #[test]
    fn a_child_of_a_limited_parent_shares_its_account() {
        let parent = account(64 << 20);
        let _own = parent.charge(48 << 20).unwrap();
        // Whatever the word says — a larger limit, none at all, killable or not.
        for word in [0, BIRTH_KILLABLE, (1usize << 40) | BIRTH_KILLABLE, 1 << 40] {
            let child = account_at_birth(Some(&parent), decode_birth(word).unwrap()).unwrap();
            assert!(Arc::ptr_eq(&child, &parent), "word {word:#x}");
        }
        // So what the child creates is refused where the parent's own would be.
        let child = account_at_birth(Some(&parent), decode_birth(1 << 40).unwrap()).unwrap();
        let over = child.charge(32 << 20).unwrap_err();
        assert_eq!(over, Over { charged: 48 << 20, want: 32 << 20, limit: 64 << 20 });
    }

    /// A model of the object table for the rules the kernel's own table (`mm::vmo`, target only)
    /// follows: the charge is taken first, lives in the object, and goes with it. A page is
    /// committed by whoever touches it, and that never asks an account.
    struct Object {
        len: u64,
        committed: u64,
        charge: Option<Charge>,
    }

    #[derive(Default)]
    struct Table {
        objects: Vec<Option<Object>>,
    }

    impl Table {
        /// `vmo::create`: the payer's charge for the whole length before anything exists.
        fn create(&mut self, len: u64, payer: Option<&Arc<Account>>) -> Result<usize, Over> {
            let charge = payer.map(|account| account.charge(len)).transpose()?;
            self.objects.push(Some(Object { len, committed: 0, charge }));
            Ok(self.objects.len() - 1)
        }

        /// The object's end, whichever path: it leaves its slot and drops.
        fn end(&mut self, id: usize) {
            self.objects[id] = None;
        }

        /// A touch of one page — a fault, a `vmo_write`, a device's runs — by any process.
        fn touch(&mut self, id: usize) {
            let object = self.objects[id].as_mut().expect("a live object");
            object.committed = (object.committed + PAGE).min(object.len);
        }

        fn live(&self) -> usize {
            self.objects.iter().flatten().count()
        }

        fn committed(&self) -> u64 {
            self.objects.iter().flatten().map(|object| object.committed).sum()
        }

        fn charged(&self) -> u64 {
            let charges = self.objects.iter().flatten().filter_map(|object| object.charge.as_ref());
            charges.map(Charge::bytes).sum()
        }
    }

    #[test]
    fn test_reject_vmo_create_past_the_limit() {
        let (mut table, app) = (Table::default(), account(8 * PAGE));
        let first = table.create(6 * PAGE, Some(&app)).expect("inside the limit");
        let over = table.create(4 * PAGE, Some(&app)).expect_err("EDQUOT");
        assert_eq!(over, Over { charged: 6 * PAGE, want: 4 * PAGE, limit: 8 * PAGE });
        // Nothing changed: the charge, the objects.
        assert_eq!((app.charged(), table.live()), (6 * PAGE, 1));
        assert_eq!(table.charged(), app.charged(), "the account is the sum of its live objects");
        // A smaller object still fits, and the refused one fits once room was made.
        let second = table.create(2 * PAGE, Some(&app)).expect("exactly to the limit");
        table.end(first);
        table.create(4 * PAGE, Some(&app)).expect("room was given back");
        table.end(second);
        assert_eq!(table.charged(), app.charged());
    }

    #[test]
    fn a_closed_object_gives_its_charge_back() {
        let (mut table, app) = (Table::default(), account(NO_LIMIT));
        let ids: Vec<usize> =
            (1..=4).map(|pages| table.create(pages * PAGE, Some(&app)).unwrap()).collect();
        assert_eq!(app.charged(), 10 * PAGE);
        for (gone, id) in ids.into_iter().enumerate() {
            table.end(id);
            assert_eq!(app.charged(), table.charged(), "after {} ends", gone + 1);
        }
        assert_eq!((app.charged(), table.live()), (0, 0));
        // An object nobody pays for (the kernel's own, a device window) charges no account.
        let unpaid = table.create(PAGE, None).unwrap();
        table.end(unpaid);
        assert_eq!(app.charged(), 0);
    }

    #[test]
    fn test_reject_thread_spawn_past_the_limit() {
        // A thread's stack (and its guard page) is an object its PROCESS pays for.
        const STACK: u64 = 16 * PAGE + PAGE;
        let (mut table, process) = (Table::default(), account(2 * STACK + PAGE));
        let first = table.create(STACK, Some(&process)).expect("the first thread");
        table.create(STACK, Some(&process)).expect("the second thread");
        let over = table.create(STACK, Some(&process)).expect_err("EDQUOT: the third stack");
        assert_eq!(over, Over { charged: 2 * STACK, want: STACK, limit: 2 * STACK + PAGE });
        assert_eq!((process.charged(), table.live()), (2 * STACK, 2), "no stack, no charge");
        // A thread that ends gives its stack back, and the next one starts.
        table.end(first);
        table.create(STACK, Some(&process)).expect("room for a third after one ended");
    }

    #[test]
    fn a_process_cannot_commit_what_no_account_paid() {
        let (mut table, a, b) = (Table::default(), account(8 * PAGE), account(4 * PAGE));
        // A creates and pays; B — who holds a capability to it — writes every page, twice over.
        let shared = table.create(8 * PAGE, Some(&a)).unwrap();
        let before = b.charged();
        for _ in 0..16 {
            table.touch(shared);
        }
        assert_eq!(table.committed(), 8 * PAGE, "a touch commits inside the object, never past it");
        assert_eq!(b.charged(), before, "writing is not paying");
        assert!(table.committed() <= a.charged() + b.charged());
        // B at its limit cannot make the pool take one frame more through an object of its own…
        let own = table.create(4 * PAGE, Some(&b)).unwrap();
        assert!(table.create(PAGE, Some(&b)).is_err());
        for _ in 0..8 {
            table.touch(own);
        }
        // …and everything committed, by whoever, lies inside what the accounts were charged.
        assert_eq!(table.committed(), 12 * PAGE);
        assert!(table.committed() <= a.charged() + b.charged());
        assert_eq!(table.charged(), a.charged() + b.charged());
        // A's exit ends its object while B still wrote into it: A's charge is back, B's is not.
        table.end(shared);
        assert_eq!((a.charged(), b.charged()), (0, 4 * PAGE));
        assert!(table.committed() <= b.charged());
    }
}
