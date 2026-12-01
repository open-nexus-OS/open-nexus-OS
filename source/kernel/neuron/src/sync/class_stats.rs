// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what each lock class costs (TASK-0330 P2/P10, RFC-0102 "Budgets") — per class the
//! takes, the takes that had to wait, the longest wait and the longest hold, in timer ticks.
//! Fed by the ranked lock on every take and release, each hart into cells of its own; read per
//! window by the baseline lines, which fold the window into the judged span, and at the boot-end
//! fence by the budget gate (`lock_budget`). Pure atomics, so it runs on the host.
//!
//! A take pays one look for its hart's cells and a few plain loads and stores: a hart writes
//! only its own, with its interrupts off. The first form asked for the hart five times a take
//! and wrote with read-modify-writes; a call on the instruction-counted lane rose by half
//! (67 -> 99 us). The reader switches the bank the harts write and reads the one they left.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::*`)
//! INVARIANTS: a take and a release write only the executing hart's lines, by a hart with its
//!   interrupts off; one reader at a time (the telemetry syscall); an update that meets the
//!   switch stays in the left bank and is read with it or with its next turn; no lock, no
//!   allocation after `size`.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::cache_line::CacheLine;
use super::hart_table::{HartTable, SizeError};
use super::lock_rank::Class;

struct Cell {
    takes: AtomicU64,
    waited: AtomicU64,
    max_wait: AtomicU64,
    max_hold: AtomicU64,
}

impl Cell {
    const NEW: Cell = Cell {
        takes: AtomicU64::new(0),
        waited: AtomicU64::new(0),
        max_wait: AtomicU64::new(0),
        max_hold: AtomicU64::new(0),
    };

    /// Reads the cell and empties it (the reader's side).
    fn take(&self) -> Window {
        Window {
            takes: self.takes.swap(0, Ordering::Relaxed),
            waited: self.waited.swap(0, Ordering::Relaxed),
            max_wait: self.max_wait.swap(0, Ordering::Relaxed),
            max_hold: self.max_hold.swap(0, Ordering::Relaxed),
        }
    }
}

/// The owner's update: it alone writes the word, so a load and a store are enough.
#[inline]
fn add(word: &AtomicU64, n: u64) {
    word.store(word.load(Ordering::Relaxed).wrapping_add(n), Ordering::Relaxed);
}

#[inline]
fn raise(word: &AtomicU64, value: u64) {
    if value > word.load(Ordering::Relaxed) {
        word.store(value, Ordering::Relaxed);
    }
}

/// One hart's cells, on cache lines of their own.
#[repr(align(64))]
pub struct HartCells {
    banks: [[Cell; Class::COUNT]; 2],
    /// What this hart is in the kernel for (`lock_share`'s ids): its last trap, or its loop.
    by: AtomicUsize,
    /// The CPU these are the cells of.
    cpu: usize,
    /// This hart took a lock in the judged span (set by the reader).
    seen: AtomicU64,
}

impl HartCells {
    const fn new(cpu: usize) -> Self {
        Self {
            banks: [const { [const { Cell::NEW }; Class::COUNT] }; 2],
            by: AtomicUsize::new(0),
            cpu,
            seen: AtomicU64::new(0),
        }
    }

    /// This hart took a lock of `class`; `waited`: the ticks it waited for it, if it was held.
    #[inline]
    pub fn took(&self, class: Class, waited: Option<u64>) {
        let cell = self.cell(class);
        add(&cell.takes, 1);
        if let Some(ticks) = waited {
            add(&cell.waited, 1);
            raise(&cell.max_wait, ticks);
        }
    }

    /// This hart released a lock of `class` after `held` ticks.
    #[inline]
    pub fn released(&self, class: Class, held: u64) {
        raise(&self.cell(class).max_hold, held);
    }

    /// The CPU these are the cells of.
    #[inline]
    pub fn cpu(&self) -> usize {
        self.cpu
    }

    /// What this hart is in the kernel for.
    #[inline]
    pub fn by(&self) -> usize {
        self.by.load(Ordering::Relaxed)
    }

    /// This hart is in the kernel for `by`.
    #[inline]
    pub fn note_by(&self, by: usize) {
        self.by.store(by, Ordering::Relaxed);
    }

    #[inline]
    fn cell(&self, class: Class) -> &Cell {
        &self.banks[BANK.load(Ordering::Relaxed) & 1][class.index()]
    }
}

static HARTS: HartTable<HartCells> = HartTable::new(HartCells::new(0));

/// The bank the harts write. Read on every take, written once a window.
#[used]
#[cfg_attr(target_os = "none", link_section = ".data.cache_line")]
static BANK: CacheLine<AtomicUsize> = CacheLine::new(AtomicUsize::new(0));

/// The judged span's numbers per class, folded from the windows read so far.
static SPAN: [Cell; Class::COUNT] = [const { Cell::NEW }; Class::COUNT];

/// Windows read in the judged span.
static WINDOWS: AtomicUsize = AtomicUsize::new(0);

/// One class's numbers over a window, in timer ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Window {
    /// How often a lock of the class was taken.
    pub takes: u64,
    /// How many of those takes found the lock held.
    pub waited: u64,
    /// The longest wait for a lock of the class.
    pub max_wait: u64,
    /// The longest hold of a lock of the class.
    pub max_hold: u64,
}

impl Window {
    const ZERO: Window = Window { takes: 0, waited: 0, max_wait: 0, max_hold: 0 };

    fn merge(self, other: Window) -> Window {
        Window {
            takes: self.takes + other.takes,
            waited: self.waited + other.waited,
            max_wait: self.max_wait.max(other.max_wait),
            max_hold: self.max_hold.max(other.max_hold),
        }
    }
}

/// Sizes the cells for a machine of `harts` CPUs.
pub fn size(harts: usize) -> Result<(), SizeError> {
    let mut next = 0;
    HARTS.size(harts, || {
        next += 1;
        HartCells::new(next)
    })
}

/// The cells of CPU `cpu` (after the sizing: what its hart-local block points at).
pub fn of(cpu: usize) -> Option<&'static HartCells> {
    (cpu < HARTS.len()).then(|| HARTS.get(cpu)).flatten()
}

/// The executing hart's cells: one load from its local block. Before the sizing they are the
/// boot hart's: the kernel's first locks are taken there.
#[inline]
pub fn mine() -> &'static HartCells {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    if let Some(cells) = crate::smp::cells::hart_cells() {
        return cells;
    }
    HARTS.boot()
}

/// Reads the window of every class over every hart, folds it into the judged span and starts
/// the next.
pub fn take_windows() -> [Window; Class::COUNT] {
    let left = BANK.fetch_add(1, Ordering::AcqRel) & 1;
    WINDOWS.fetch_add(1, Ordering::Relaxed);
    read_bank(HARTS.iter(), left, &SPAN)
}

/// How many windows were read since the judged span began.
pub fn windows_read() -> usize {
    WINDOWS.load(Ordering::Relaxed)
}

/// Reads and empties bank `left` of every hart and folds it into `span`.
fn read_bank<'a>(
    harts: impl Iterator<Item = &'a HartCells>,
    left: usize,
    span: &[Cell; Class::COUNT],
) -> [Window; Class::COUNT] {
    let mut windows = [Window::ZERO; Class::COUNT];
    for hart in harts {
        let mut seen = false;
        for (window, cell) in windows.iter_mut().zip(&hart.banks[left]) {
            let part = cell.take();
            seen |= part.takes != 0;
            *window = window.merge(part);
        }
        if seen {
            hart.seen.store(1, Ordering::Relaxed);
        }
    }
    for (span, window) in span.iter().zip(&windows) {
        span.takes.fetch_add(window.takes, Ordering::Relaxed);
        span.waited.fetch_add(window.waited, Ordering::Relaxed);
        span.max_wait.fetch_max(window.max_wait, Ordering::Relaxed);
        span.max_hold.fetch_max(window.max_hold, Ordering::Relaxed);
    }
    windows
}

/// The judged span's numbers of `class` (what the windows read so far folded).
pub fn span(class: Class) -> Window {
    let cell = &SPAN[class.index()];
    Window {
        takes: cell.takes.load(Ordering::Relaxed),
        waited: cell.waited.load(Ordering::Relaxed),
        max_wait: cell.max_wait.load(Ordering::Relaxed),
        max_hold: cell.max_hold.load(Ordering::Relaxed),
    }
}

/// How many harts took a lock in the judged span.
pub fn harts_seen() -> usize {
    HARTS.iter().filter(|hart| hart.seen.load(Ordering::Relaxed) != 0).count()
}

/// Begins the judged span: what came before it is dropped.
pub fn begin_span() {
    // Both banks: an update that met an earlier switch waits in the one not written now.
    let _ = take_windows();
    let _ = take_windows();
    for cell in &SPAN {
        let _ = cell.take();
    }
    for hart in HARTS.iter() {
        hart.seen.store(0, Ordering::Relaxed);
    }
    WINDOWS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    // On cells of its own: the process-wide ones are written by every host test that takes a
    // ranked lock. No test switches the bank, so the writes land in the one `BANK` names.
    #[test]
    fn a_window_keeps_the_longest_and_starts_again_and_the_span_keeps_every_window() {
        let class = Class::Registry;
        let (cells, other) = (HartCells::new(0), HartCells::new(1));
        let span = [const { Cell::NEW }; Class::COUNT];
        let bank = BANK.load(Ordering::Relaxed) & 1;
        let window = || read_bank([&cells, &other].into_iter(), bank, &span)[class.index()];
        cells.took(class, None);
        cells.took(class, Some(40));
        cells.took(class, Some(15));
        cells.released(class, 7);
        cells.released(class, 90);
        cells.released(class, 30);
        assert_eq!(window(), Window { takes: 3, waited: 2, max_wait: 40, max_hold: 90 });
        assert_eq!(window(), Window::ZERO);
        assert_eq!(other.seen.load(Ordering::Relaxed), 0, "a hart without a take is not seen");
        other.took(class, Some(10));
        other.released(class, 20);
        let _ = window();
        assert_eq!(other.seen.load(Ordering::Relaxed), 1);
        let folded = span[class.index()].take();
        assert_eq!(folded, Window { takes: 4, waited: 3, max_wait: 40, max_hold: 90 });
    }

    #[test]
    fn two_harts_windows_merge_to_the_longest_of_either() {
        let a = Window { takes: 2, waited: 1, max_wait: 5, max_hold: 100 };
        let b = Window { takes: 3, waited: 0, max_wait: 0, max_hold: 20 };
        assert_eq!(a.merge(b), Window { takes: 5, waited: 1, max_wait: 5, max_hold: 100 });
    }

    #[test]
    fn a_harts_cells_share_no_line_with_another_harts() {
        assert_eq!(core::mem::align_of::<HartCells>(), 64);
        assert_eq!(core::mem::size_of::<HartCells>() % 64, 0);
    }
}
