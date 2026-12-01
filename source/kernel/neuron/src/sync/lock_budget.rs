// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a lock class may cost (TASK-0330 P10, RFC-0102 "Budgets") — the one table of
//! hold and wait budgets, the verdict over the judged span (`class_stats`), and the breaches: a
//! hold above its budget is written down at its release, by whom and what for, and printed by
//! the window's report. Not at the release: that hart may hold other locks. Pure atomics and
//! arithmetic, so it runs on the host; the span begins at the first user dispatch.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::*`)
//! INVARIANTS: a class no lock of which was taken is unmeasured and never ok; a full record
//!   drops a breach's name, never the maximum the verdict reads

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

/// A hold above its budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Breach {
    /// The lock's class.
    pub class: Class,
    /// How long it was held, in timer ticks (at most 2^36 - 1).
    pub ticks: u64,
    /// The CPU that held it.
    pub cpu: usize,
    /// What for (`lock_share`'s ids: a syscall number or a trap kind).
    pub by: usize,
}

const RECORDS: usize = 12;
/// Written breaches, packed, 0: free. `class+1:8 | by:12 | cpu:8 | ticks:36`.
static BREACHES: [AtomicU64; RECORDS] = [const { AtomicU64::new(0) }; RECORDS];
/// The hold budgets in ticks: none before the span begins.
static HOLD_TICKS: [AtomicU64; Class::COUNT] = [const { AtomicU64::new(u64::MAX) }; Class::COUNT];
static BEGUN: AtomicBool = AtomicBool::new(false);

const TICK_BITS: u32 = 36;

fn pack(breach: Breach) -> u64 {
    let ticks = breach.ticks.min((1 << TICK_BITS) - 1);
    ((breach.class as u64) << 56)
        | (((breach.by as u64) & 0xfff) << 44)
        | (((breach.cpu as u64) & 0xff) << TICK_BITS)
        | ticks
}

fn unpack(raw: u64) -> Option<Breach> {
    let class = Class::ALL.into_iter().find(|class| *class as u64 == raw >> 56)?;
    Some(Breach {
        class,
        ticks: raw & ((1 << TICK_BITS) - 1),
        cpu: ((raw >> TICK_BITS) & 0xff) as usize,
        by: ((raw >> 44) & 0xfff) as usize,
    })
}

/// Begins the judged span on the first call: the statistics start again and the holds are
/// compared from here on.
pub fn begin(ticks_per_us: u64) {
    if BEGUN.load(Ordering::Relaxed) || BEGUN.swap(true, Ordering::AcqRel) {
        return;
    }
    super::class_stats::begin_span();
    for class in Class::ALL {
        let ticks = budget(class).hold_us.saturating_mul(ticks_per_us.max(1));
        HOLD_TICKS[class.index()].store(ticks, Ordering::Release);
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

/// Writes a breach down for the window's report; with every record full it is not named.
#[cold]
pub fn note(breach: Breach) {
    let raw = pack(breach);
    for slot in &BREACHES {
        if slot.load(Ordering::Relaxed) == 0
            && slot.compare_exchange(0, raw, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        {
            return;
        }
    }
}

/// Takes the breaches written since the last call.
pub fn drain() -> impl Iterator<Item = Breach> {
    BREACHES.iter().filter_map(|slot| unpack(slot.swap(0, Ordering::AcqRel)))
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

    #[test]
    fn every_class_packs_and_unpacks_with_its_numbers() {
        for class in Class::ALL {
            let breach = Breach { class, ticks: 165_024, cpu: 7, by: 83 };
            assert_eq!(unpack(pack(breach)), Some(breach));
        }
        let longest = Breach { class: Class::Leaf, ticks: u64::MAX, cpu: 0, by: 0 };
        assert_eq!(unpack(pack(longest)).map(|b| b.ticks), Some((1 << TICK_BITS) - 1));
        assert_eq!(unpack(0), None);
    }

    #[test]
    fn a_full_record_drops_the_name_and_a_drain_frees_it() {
        let breach = Breach { class: Class::Ipc, ticks: 9, cpu: 1, by: 59 };
        for _ in 0..RECORDS + 3 {
            note(breach);
        }
        assert_eq!(drain().count(), RECORDS);
        assert_eq!(drain().count(), 0);
    }
}
