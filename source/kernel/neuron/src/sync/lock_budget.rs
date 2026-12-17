// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a lock class may cost (TASK-0330 P10, RFC-0102 "Budgets") — the one table of
//! hold and wait budgets, the verdict over the judged span (`class_stats`), and the breaches: a
//! hold above its budget is written down at its release and a wait above its budget at the take
//! (P11) — by whom, what for and where the lock was taken — and printed by the window's report.
//! Not at the release: that hart may hold other locks. Pure atomics and arithmetic, so it runs
//! on the host; the span begins at the first user dispatch.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::*`)
//! INVARIANTS: a class no lock of which was taken is unmeasured and never ok; a full record
//!   drops a breach's name, never the maximum the verdict reads; a record goes free -> claimed
//!   -> written -> free, its site and auxiliary word are stored only while claimed and read
//!   only while written, and a drain never yields a claimed one

use core::fmt;
use core::panic::Location;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use super::class_stats::Window;
use super::lock_rank::Class;

/// A class's budgets in microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// The longest a lock of the class may be held.
    pub hold_us: u64,
    /// The longest a hart may wait for one.
    pub wait_us: u64,
}

/// The budget of `class`. The wait is the goal of TASK-0330 (200 us); the holds come from the
/// board where it was measured (cycle 6, 2026-11-30), the object's from ADR-0098 and the
/// space's from P3's gate.
pub const fn budget(class: Class) -> Budget {
    match class {
        Class::Registry => Budget { hold_us: 150, wait_us: 200 },
        Class::Process => Budget { hold_us: 50, wait_us: 200 },
        Class::Space => Budget { hold_us: 100, wait_us: 200 },
        Class::Object => Budget { hold_us: 100, wait_us: 200 },
        Class::Ipc => Budget { hold_us: 200, wait_us: 200 },
        Class::Thread => Budget { hold_us: 150, wait_us: 200 },
        Class::RunQueue => Budget { hold_us: 50, wait_us: 200 },
        Class::Leaf => Budget { hold_us: 25, wait_us: 50 },
        // The board, 2026-12-01: 26 / 9 us over a stress run.
        Class::Console => Budget { hold_us: 100, wait_us: 200 },
    }
}

/// One class's verdict over the judged span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Within both budgets: the longest hold and wait in microseconds.
    Ok { hold_us: u64, wait_us: u64 },
    /// Above one: the longest hold and wait in microseconds.
    Over { hold_us: u64, wait_us: u64 },
    /// No lock of the class was taken: nothing was measured.
    Unmeasured,
}

/// Judges `span` of `class` on a timebase of `ticks_per_us`.
pub fn judge(class: Class, span: Window, ticks_per_us: u64) -> Verdict {
    if span.takes == 0 {
        return Verdict::Unmeasured;
    }
    let per = ticks_per_us.max(1);
    let (hold_us, wait_us) = (span.max_hold / per, span.max_wait / per);
    let budget = budget(class);
    if hold_us <= budget.hold_us && wait_us <= budget.wait_us {
        Verdict::Ok { hold_us, wait_us }
    } else {
        Verdict::Over { hold_us, wait_us }
    }
}

/// Every class's numbers, as the marker and the window's line print them: ` name=hold/wait`
/// in microseconds, what is above its budget followed by `>hold/wait` of it.
pub struct Judged<'a> {
    pub classes: &'a [Window; Class::COUNT],
    pub ticks_per_us: u64,
}

impl Judged<'_> {
    fn verdicts(&self) -> impl Iterator<Item = (Class, Verdict)> + '_ {
        Class::ALL
            .into_iter()
            .zip(self.classes)
            .map(|(class, window)| (class, judge(class, *window, self.ticks_per_us)))
    }

    /// Whether every class was measured and is within its budgets (the boot's verdict).
    #[must_use]
    pub fn all_ok(&self) -> bool {
        self.verdicts().all(|(_, verdict)| matches!(verdict, Verdict::Ok { .. }))
    }

    /// Whether a class is above a budget (a later window's: one may well go unused in it).
    #[must_use]
    pub fn any_over(&self) -> bool {
        self.verdicts().any(|(_, verdict)| matches!(verdict, Verdict::Over { .. }))
    }
}

impl fmt::Display for Judged<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (class, verdict) in self.verdicts() {
            match verdict {
                Verdict::Ok { hold_us, wait_us } => {
                    write!(f, " {}={hold_us}/{wait_us}", class.name())?
                }
                Verdict::Over { hold_us, wait_us } => {
                    let budget = budget(class);
                    write!(
                        f,
                        " {}={hold_us}/{wait_us}>{}/{}",
                        class.name(),
                        budget.hold_us,
                        budget.wait_us
                    )?
                }
                Verdict::Unmeasured => write!(f, " {}=unmeasured", class.name())?,
            }
        }
        Ok(())
    }
}

/// How often each class was taken and how often that had to wait: ` name=takes/waited`.
pub struct Taken<'a>(pub &'a [Window; Class::COUNT]);

impl fmt::Display for Taken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Class::ALL
            .into_iter()
            .zip(self.0)
            .try_for_each(|(class, w)| write!(f, " {}={}/{}", class.name(), w.takes, w.waited))
    }
}

/// What was above its budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The hold itself.
    Hold,
    /// The wait before the take, and what the waiter saw.
    Wait {
        /// The turns of its spin (at most 2^28 - 1).
        turns: u32,
        /// Of those, the turns that served a shootdown request (at most 2^16 - 1).
        answered: u32,
        /// Who held the lock last before the waiter took it: the CPU and what for.
        holder_cpu: usize,
        holder_by: usize,
    },
}

/// A hold or a wait above its budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Breach {
    /// The lock's class.
    pub class: Class,
    /// How long it was held or waited for, in timer ticks (at most 2^36 - 1).
    pub ticks: u64,
    /// The CPU that held or waited.
    pub cpu: usize,
    /// What for (`lock_share`'s ids: a syscall number or a trap kind).
    pub by: usize,
    /// Where the lock was taken: the kernel source line, which names the lock and the path.
    pub site: &'static Location<'static>,
    pub kind: Kind,
}

/// A take site as a line prints it: the source path from its last `src/` on and the line.
/// Never the path as built — an absolute one would name a build directory.
pub struct At(pub &'static Location<'static>);

impl fmt::Display for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", in_tree(self.0.file()), self.0.line())
    }
}

fn in_tree(file: &str) -> &str {
    if let Some((_, tail)) = file.rsplit_once("/src/") {
        return tail;
    }
    match file.strip_prefix("src/") {
        Some(tail) => tail,
        None => file.rsplit_once('/').map_or(file, |(_, name)| name),
    }
}

const RECORDS: usize = 12;
const WAIT_RECORDS: usize = 4;
const TICK_BITS: u32 = 36;
/// A slot a writer has taken and not yet written. No breach packs to it: no class is 0x7f.
const CLAIMED: u64 = u64::MAX;
const WAIT: u64 = 1 << 63;
const TURN_BITS: u32 = 28;

/// One breach. `word` is 0 (free), [`CLAIMED`] or the written breach,
/// `wait:1 | class:7 | by:12 | cpu:8 | ticks:36`. `site` and `aux` belong to the writer while
/// the word is claimed and are read only while it is written. A wait's `aux` is
/// `turns:28 | answered:16 | holder_cpu:8 | holder_by:12`.
struct Record {
    word: AtomicU64,
    site: AtomicPtr<Location<'static>>,
    aux: AtomicU64,
}

/// `N` breaches written since the last drain; a full one drops a breach's name.
struct Records<const N: usize>([Record; N]);

/// The breaches of a window. The waits have records of their own: a burst of long holds fills
/// its twelve and never drops the name of a wait (multi-hart lane, 2026-12-16).
struct Book {
    holds: Records<RECORDS>,
    waits: Records<WAIT_RECORDS>,
}

impl Book {
    const fn new() -> Self {
        Self { holds: Records::new(), waits: Records::new() }
    }

    fn note(&self, breach: Breach) {
        match breach.kind {
            Kind::Hold => self.holds.note(breach),
            Kind::Wait { .. } => self.waits.note(breach),
        }
    }

    /// The holds, then the waits.
    fn drain(&self) -> impl Iterator<Item = Breach> + '_ {
        self.holds.drain().chain(self.waits.drain())
    }
}

impl<const N: usize> Records<N> {
    const fn new() -> Self {
        Self(
            [const {
                Record {
                    word: AtomicU64::new(0),
                    site: AtomicPtr::new(core::ptr::null_mut()),
                    aux: AtomicU64::new(0),
                }
            }; N],
        )
    }

    /// A free slot, claimed: its site and auxiliary word are the caller's until it writes.
    fn claim(&self) -> Option<&Record> {
        self.0.iter().find(|record| {
            record.word.load(Ordering::Relaxed) == 0
                && record
                    .word
                    .compare_exchange(0, CLAIMED, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
        })
    }

    fn note(&self, breach: Breach) {
        if let Some(record) = self.claim() {
            record.write(breach);
        }
    }

    fn drain(&self) -> impl Iterator<Item = Breach> + '_ {
        self.0.iter().filter_map(Record::take)
    }
}

impl Record {
    /// Writes `breach` into this claimed slot: the word last, which publishes the other two.
    fn write(&self, breach: Breach) {
        self.site.store(core::ptr::from_ref(breach.site).cast_mut(), Ordering::Relaxed);
        self.aux.store(pack_aux(breach.kind), Ordering::Relaxed);
        self.word.store(pack(breach), Ordering::Release);
    }

    /// The written breach, freeing the slot; `None`: free, claimed, or another drain took it.
    fn take(&self) -> Option<Breach> {
        let word = self.word.load(Ordering::Acquire);
        if word == 0 || word == CLAIMED {
            return None;
        }
        // Read before the slot is freed: from then on a writer may store the next.
        let (site, aux) = (self.site.load(Ordering::Acquire), self.aux.load(Ordering::Acquire));
        self.word.compare_exchange(word, 0, Ordering::AcqRel, Ordering::Relaxed).ok()?;
        // SAFETY: the pointer is null or what `write` stored from a `&'static Location<'static>`;
        // nothing else stores into it, and a `Location` is immutable.
        let site = unsafe { site.as_ref() }?;
        unpack(word, aux, site)
    }
}

static BREACHES: Book = Book::new();
/// The hold and the wait budgets in ticks: none before the span begins.
static HOLD_TICKS: [AtomicU64; Class::COUNT] = [const { AtomicU64::new(u64::MAX) }; Class::COUNT];
static WAIT_TICKS: [AtomicU64; Class::COUNT] = [const { AtomicU64::new(u64::MAX) }; Class::COUNT];
static BEGUN: AtomicBool = AtomicBool::new(false);

fn pack(breach: Breach) -> u64 {
    let ticks = breach.ticks.min((1 << TICK_BITS) - 1);
    let wait = if matches!(breach.kind, Kind::Wait { .. }) { WAIT } else { 0 };
    wait | ((breach.class as u64) << 56)
        | (((breach.by as u64) & 0xfff) << 44)
        | (((breach.cpu as u64) & 0xff) << TICK_BITS)
        | ticks
}

fn pack_aux(kind: Kind) -> u64 {
    match kind {
        Kind::Hold => 0,
        Kind::Wait { turns, answered, holder_cpu, holder_by } => {
            (u64::from(turns).min((1 << TURN_BITS) - 1) << 36)
                | (u64::from(answered).min(0xffff) << 20)
                | (((holder_cpu as u64) & 0xff) << 12)
                | ((holder_by as u64) & 0xfff)
        }
    }
}

fn unpack(word: u64, aux: u64, site: &'static Location<'static>) -> Option<Breach> {
    let class = Class::ALL.into_iter().find(|class| *class as u64 == (word & !WAIT) >> 56)?;
    let kind = if word & WAIT == 0 {
        Kind::Hold
    } else {
        Kind::Wait {
            turns: (aux >> 36) as u32,
            answered: ((aux >> 20) & 0xffff) as u32,
            holder_cpu: ((aux >> 12) & 0xff) as usize,
            holder_by: (aux & 0xfff) as usize,
        }
    };
    Some(Breach {
        class,
        ticks: word & ((1 << TICK_BITS) - 1),
        cpu: ((word >> TICK_BITS) & 0xff) as usize,
        by: ((word >> 44) & 0xfff) as usize,
        site,
        kind,
    })
}

/// Begins the judged span on the first call: the statistics start again and the holds and
/// waits are compared from here on.
pub fn begin(ticks_per_us: u64) {
    if BEGUN.load(Ordering::Relaxed) || BEGUN.swap(true, Ordering::AcqRel) {
        return;
    }
    super::class_stats::begin_span();
    let per = ticks_per_us.max(1);
    for class in Class::ALL {
        let budget = budget(class);
        HOLD_TICKS[class.index()].store(budget.hold_us.saturating_mul(per), Ordering::Release);
        WAIT_TICKS[class.index()].store(budget.wait_us.saturating_mul(per), Ordering::Release);
    }
}

/// Whether the judged span has begun.
pub fn begun() -> bool {
    BEGUN.load(Ordering::Acquire)
}

/// Whether a hold of `ticks` is above the budget of `class`.
#[inline]
pub fn over(class: Class, ticks: u64) -> bool {
    ticks > HOLD_TICKS[class.index()].load(Ordering::Relaxed)
}

/// Whether a wait of `ticks` is above the budget of `class`.
#[inline]
pub fn over_wait(class: Class, ticks: u64) -> bool {
    ticks > WAIT_TICKS[class.index()].load(Ordering::Relaxed)
}

/// Writes a breach down for the window's report; with every record of its kind full it is
/// not named. Takes no lock: a release and a take call it with their hart's interrupts off.
#[cold]
pub fn note(breach: Breach) {
    BREACHES.note(breach);
}

/// Takes the breaches written since the last call: the holds (at most twelve), then the
/// waits (at most four).
pub fn drain() -> impl Iterator<Item = Breach> {
    BREACHES.drain()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_a_class_judged_without_takes() {
        assert_eq!(judge(Class::Object, Window::default(), 24), Verdict::Unmeasured);
    }

    #[test]
    fn test_reject_a_boot_with_a_class_over_or_unmeasured() {
        let taken = |hold: u64| Window { takes: 3, waited: 1, max_wait: 0, max_hold: hold };
        let mut classes = [taken(10); Class::COUNT];
        let judged = |classes: &[Window; Class::COUNT]| {
            let judged = Judged { classes, ticks_per_us: 1 };
            (judged.all_ok(), judged.any_over(), alloc::format!("{judged}"))
        };
        let (ok, over, line) = judged(&classes);
        assert!(ok && !over && line.starts_with(" registry=10/0 process=10/0 space=10/0"));
        classes[Class::Object.index()] = Window::default();
        let (ok, over, line) = judged(&classes);
        assert!(!ok && !over && line.contains(" object=unmeasured"), "{line}");
        classes[Class::Space.index()] = taken(6876);
        let (ok, over, line) = judged(&classes);
        assert!(!ok && over && line.contains(" space=6876/0>100/200 "), "{line}");
        assert!(alloc::format!("{}", Taken(&classes)).contains(" ipc=3/1"));
    }

    #[test]
    fn a_verdict_is_microseconds_on_every_timebase_and_both_budgets_count() {
        let span =
            |hold: u64, wait: u64| Window { takes: 1, waited: 1, max_wait: wait, max_hold: hold };
        for per in [10, 24] {
            assert_eq!(
                judge(Class::Space, span(100 * per, 200 * per), per),
                Verdict::Ok { hold_us: 100, wait_us: 200 }
            );
            assert_eq!(
                judge(Class::Space, span(101 * per, 0), per),
                Verdict::Over { hold_us: 101, wait_us: 0 }
            );
            assert_eq!(
                judge(Class::Space, span(0, 201 * per), per),
                Verdict::Over { hold_us: 0, wait_us: 201 }
            );
        }
    }

    fn hold(class: Class, ticks: u64) -> Breach {
        Breach { class, ticks, cpu: 7, by: 83, site: Location::caller(), kind: Kind::Hold }
    }

    fn wait(class: Class, turns: u32, answered: u32) -> Breach {
        let kind = Kind::Wait { turns, answered, holder_cpu: 5, holder_by: 6 };
        Breach { class, ticks: 22_080, cpu: 3, by: 40, site: Location::caller(), kind }
    }

    #[test]
    fn every_class_round_trips_a_hold_and_a_wait_with_site_and_counters() {
        let records = Book::new();
        for class in Class::ALL {
            let (held, waited) = (hold(class, 165_024), wait(class, 4_096, 17));
            assert_ne!(held.site.line(), waited.site.line());
            records.note(held);
            records.note(waited);
            let drained: std::vec::Vec<_> = records.drain().collect();
            assert_eq!(drained, [held, waited]);
            assert_eq!(drained[1].site.file(), file!());
        }
        let longest = hold(Class::Leaf, u64::MAX);
        let word = pack(longest);
        assert_ne!(word, CLAIMED);
        assert_eq!(unpack(word, 0, longest.site).map(|b| b.ticks), Some((1 << TICK_BITS) - 1));
        // Counters beyond their bits saturate; they never spill into a neighbour.
        records.note(wait(Class::Leaf, u32::MAX, u32::MAX));
        let kind = records.drain().next().map(|b| b.kind);
        let most = Kind::Wait {
            turns: (1 << TURN_BITS) - 1,
            answered: 0xffff,
            holder_cpu: 5,
            holder_by: 6,
        };
        assert_eq!(kind, Some(most));
        assert_eq!(unpack(0, 0, longest.site), None);
        assert_eq!(unpack(CLAIMED, 0, longest.site), None);
    }

    #[test]
    fn holds_filling_their_records_never_drop_a_wait() {
        let book = Book::new();
        for _ in 0..RECORDS + 3 {
            book.note(hold(Class::Ipc, 9));
        }
        let waited = wait(Class::Leaf, 2_048, 0);
        book.note(waited);
        let drained: std::vec::Vec<_> = book.drain().collect();
        // Twelve holds first, as the lines are printed, and the wait behind them.
        assert_eq!(drained.len(), RECORDS + 1);
        assert!(drained[..RECORDS].iter().all(|breach| breach.kind == Kind::Hold));
        assert_eq!(drained[RECORDS], waited);
        // The waits' share is bounded too, and full it drops a wait's name only.
        for _ in 0..WAIT_RECORDS + 2 {
            book.note(waited);
        }
        book.note(hold(Class::Ipc, 9));
        assert_eq!(book.drain().count(), WAIT_RECORDS + 1);
        assert_eq!(book.drain().count(), 0);
    }

    #[test]
    fn test_reject_a_drain_reading_a_claimed_record() {
        let records = Records::<RECORDS>::new();
        let claimed = records.claim().expect("a free slot");
        // Claimed and unwritten: no drain yields it, and none frees it under its writer.
        assert_eq!(records.drain().count(), 0);
        assert_eq!(claimed.word.load(Ordering::Relaxed), CLAIMED);
        // A second writer takes another slot, never the claimed one.
        let other = hold(Class::Ipc, 9);
        records.note(other);
        assert_eq!(records.drain().collect::<std::vec::Vec<_>>(), [other]);
        assert_eq!(claimed.word.load(Ordering::Relaxed), CLAIMED);
        // Written, it is yielded once, with what its writer stored.
        let late = wait(Class::Leaf, 3, 1);
        claimed.write(late);
        assert_eq!(records.drain().collect::<std::vec::Vec<_>>(), [late]);
        assert_eq!(records.drain().count(), 0);
        assert_eq!(claimed.word.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_reject_a_build_path_in_a_take_site() {
        assert_eq!(in_tree("source/kernel/neuron/src/mm/frame_pool.rs"), "mm/frame_pool.rs");
        assert_eq!(in_tree("/build/someone/tree/src/sync/ranked.rs"), "sync/ranked.rs");
        assert_eq!(in_tree("src/sync/ranked.rs"), "sync/ranked.rs");
        assert_eq!(in_tree("/build/someone/elsewhere/ranked.rs"), "ranked.rs");
        let line = alloc::format!("{}", At(Location::caller()));
        assert!(line.starts_with("sync/lock_budget.rs:"), "{line}");
    }

    #[test]
    fn a_full_record_drops_the_name_and_a_drain_frees_it() {
        let breach = hold(Class::Ipc, 9);
        for _ in 0..RECORDS + 3 {
            note(breach);
        }
        assert_eq!(drain().count(), RECORDS);
        assert_eq!(drain().count(), 0);
    }
}
