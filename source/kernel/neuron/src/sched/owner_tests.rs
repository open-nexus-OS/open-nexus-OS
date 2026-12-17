// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host tests of the owner word (TASK-0363 P2 S2) and of the purge decided from it
//! (TASK-0330 P11): the encoding, who may touch the frame, the hart a word names, a purge that
//! acts only where the word still names the hart whose lock it holds, and the bound on its
//! looks. A test's record is a cell, a test's queue lock a flag: a second one taken is seen.
//! And the steal's reports of a record's new owner, on the run queues' test machine: each is
//! made while the cells of the harts it concerns are borrowed.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::*;
use crate::run_queue::tests::{steal_to, Cells};
use crate::run_queue::{QosClass, Stolen, CLASS_CAPACITY};
use core::cell::{Cell, RefCell};

const NORMAL: QosClass = QosClass::Normal;

/// One task's word and the harts whose queues hold it, as the kernel's purge sees them.
struct Model {
    word: Cell<Option<Owner>>,
    /// The harts whose queues or current hold the task.
    on: RefCell<Vec<u16>>,
    /// The queue locks taken, in order.
    locks: RefCell<Vec<u16>>,
    /// The words a task moves through between a look and the lock that follows it.
    moves: RefCell<Vec<Owner>>,
}

impl Model {
    fn new(word: Option<Owner>, moves: &[Owner]) -> Self {
        let on = word.and_then(Owner::hart).into_iter().collect();
        Self {
            word: Cell::new(word),
            on: RefCell::new(on),
            locks: RefCell::new(vec![]),
            moves: RefCell::new(moves.iter().rev().copied().collect()),
        }
    }

    /// The kernel's step under hart `hart`'s lock; before it is held the task moves once.
    fn under(&self, hart: u16) -> bool {
        if let Some(to) = self.moves.borrow_mut().pop() {
            self.word.set(Some(to));
            *self.on.borrow_mut() = to.hart().into_iter().collect();
        }
        self.locks.borrow_mut().push(hart);
        let named = self.word.get().is_some_and(|owner| owner.names(hart));
        if named {
            self.on.borrow_mut().retain(|&h| h != hart);
            self.word.set(Some(Owner::Free));
        }
        named
    }

    fn purge(&self) -> Purged {
        purge_by_word(|| self.word.get(), |hart| self.under(hart))
    }
}

#[test]
fn an_owner_word_round_trips_and_names_who_may_touch_the_frame() {
    for owner in
        [Owner::Free, Owner::Queued(0), Owner::Queued(7), Owner::Running(0), Owner::Running(65_535)]
    {
        assert_eq!(Owner::decode(owner.encode()), Some(owner));
    }
    assert!(Owner::Free.may_touch(3), "a free task's frame is its holder's by protocol");
    assert!(Owner::Running(3).may_touch(3), "the hart that runs it");
    assert!(!Owner::Running(3).may_touch(4), "another hart never");
}

#[test]
fn test_reject_a_queued_frame_and_a_word_no_owner_wrote() {
    // Queued on a hart: written before the enqueue, read after the pick — by nobody between,
    // not even the hart whose queue holds it (a thief may take it at any moment).
    for hart in [0, 1, 7] {
        assert!(!Owner::Queued(1).may_touch(hart));
    }
    for raw in [3 << 16, 0xffff_0000, 0x0000_0005, u32::MAX] {
        assert_eq!(Owner::decode(raw), None, "{raw:#x}");
    }
}

#[test]
fn an_owner_names_its_queue_in_every_encoding() {
    assert_eq!(Owner::Free.hart(), None);
    for hart in [0, 1, 7, 65_535] {
        for owner in [Owner::Queued(hart), Owner::Running(hart)] {
            assert_eq!(owner.hart(), Some(hart));
            assert_eq!(Owner::decode(owner.encode()).and_then(Owner::hart), Some(hart));
            assert!(owner.names(hart));
            assert!(!owner.names(hart.wrapping_add(1)), "another hart's lock decides nothing");
        }
        assert!(!Owner::Free.names(hart), "a free word names no hart, hart 0 neither");
    }
}

#[test]
fn a_purge_takes_the_lock_of_the_hart_its_word_names_and_no_other() {
    for owner in [Owner::Queued(3), Owner::Running(3)] {
        let m = Model::new(Some(owner), &[]);
        assert_eq!(m.purge(), Purged::On(3));
        assert_eq!(*m.locks.borrow(), [3]);
        assert_eq!(m.word.get(), Some(Owner::Free));
        assert!(m.on.borrow().is_empty());
    }
}

#[test]
fn a_free_word_takes_no_lock() {
    let m = Model::new(Some(Owner::Free), &[]);
    assert_eq!(m.purge(), Purged::Nothing);
    assert!(m.locks.borrow().is_empty());
    assert_eq!(m.word.get(), Some(Owner::Free));
}

#[test]
fn test_reject_a_purge_on_a_stale_owner() {
    // Read as hart 2's; by the time hart 2's lock is held a thief on hart 5 runs it.
    let m = Model::new(Some(Owner::Queued(2)), &[Owner::Running(5)]);
    assert!(!m.under(2), "the word names another hart: look again");
    assert_eq!(m.word.get(), Some(Owner::Running(5)), "nothing freed under the wrong lock");
    assert_eq!(*m.on.borrow(), [5], "and nothing purged");
    // The whole purge follows the word to the hart that holds the task.
    let m = Model::new(Some(Owner::Queued(2)), &[Owner::Running(5)]);
    assert_eq!(m.purge(), Purged::On(5));
    assert_eq!(*m.locks.borrow(), [2, 5], "one lock at a time, each the word's hart");
    assert_eq!(m.word.get(), Some(Owner::Free));
}

#[test]
fn a_pick_on_the_named_hart_still_purges() {
    let m = Model::new(Some(Owner::Queued(2)), &[Owner::Running(2)]);
    assert_eq!(m.purge(), Purged::On(2), "the hart is compared, not the state");
    assert_eq!(*m.locks.borrow(), [2]);
    assert!(m.on.borrow().is_empty());
}

#[test]
fn a_task_that_blocked_before_the_lock_is_left_free() {
    let m = Model::new(Some(Owner::Running(1)), &[Owner::Free]);
    assert_eq!(m.purge(), Purged::Nothing);
    assert_eq!(*m.locks.borrow(), [1], "one empty look, no second lock");
}

#[test]
fn a_word_that_moves_at_every_look_falls_to_the_walk() {
    let moves: Vec<Owner> = (1..=PURGE_LOOKS as u16).map(Owner::Queued).collect();
    let m = Model::new(Some(Owner::Queued(0)), &moves);
    assert_eq!(m.purge(), Purged::Walk);
    assert_eq!(m.locks.borrow().len(), PURGE_LOOKS, "the bound on the looks");
    assert_eq!(m.word.get(), Some(Owner::Queued(PURGE_LOOKS as u16)), "nothing freed");
    // One move fewer: the last look finds it.
    let m = Model::new(Some(Owner::Queued(0)), &moves[..PURGE_LOOKS - 1]);
    assert_eq!(m.purge(), Purged::On(PURGE_LOOKS as u16 - 1));
}

#[test]
fn a_task_without_a_record_falls_to_the_walk() {
    let m = Model::new(None, &[]);
    assert_eq!(m.purge(), Purged::Walk, "a selftest's probe id, a word no encode wrote");
    assert!(m.locks.borrow().is_empty());
}

// The steal's reports — where a record's word changes hart. `steal_to` (the run queues' test
// machine) asserts at every report that the victim's cell and the named hart's are borrowed.

#[test]
fn a_taken_task_reports_its_thief_inside_the_victim_hold() {
    let m = Cells::new(2);
    m.push(1, 42, NORMAL);
    assert!(matches!(steal_to(&m, 0, NORMAL, |_| true, |_| 1), Some(Stolen::Taken(_))));
    assert_eq!(m.seen.take(), [(42, 1, Owner::Running(0))]);
}

#[test]
fn a_refused_park_reports_its_new_queue_inside_the_home_hold() {
    // At home on a third hart (its queues tried), then on the thief (its queues held).
    for (harts, home) in [(3, 2), (2, 0)] {
        let m = Cells::new(harts);
        m.push(1, 71, NORMAL);
        assert_eq!(steal_to(&m, 0, NORMAL, |_| false, |_| home), Some(Stolen::Rejected));
        assert_eq!(m.seen.take(), [(71, 1, Owner::Queued(home as u16))]);
        assert_eq!((m.len(1, NORMAL), m.len(home, NORMAL)), (0, 1));
    }
}

#[test]
fn test_reject_a_park_report_when_the_task_stays() {
    // At home where it is queued; its home's class at its bound; its home's queues held.
    for (home, full, hold) in [(1, false, false), (2, true, false), (2, false, true)] {
        let m = Cells::new(3);
        (0..CLASS_CAPACITY as u32).filter(|_| full).for_each(|id| m.push(2, 1_000 + id, NORMAL));
        m.push(1, 71, NORMAL);
        let held = hold.then(|| m.harts[2].borrow_mut());
        assert_eq!(steal_to(&m, 0, NORMAL, |_| false, |_| home), Some(Stolen::Rejected));
        drop(held);
        assert_eq!(m.seen.take(), [], "home {home}: its word stays the victim's");
        assert_eq!(m.len(1, NORMAL), 1, "and so does the task");
    }
}
