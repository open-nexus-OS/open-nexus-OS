// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0074 D4 — windowd's app-modal routing gate on the host: while one window of
//! an owner's process is modal, that process's other windows take no input; the modal itself,
//! other owners, the owner's other processes and free slots are untouched; the gate lifts with
//! the flag. Drives the pure gate the press,
//! hover and wheel loops consult (`modal_gate`).
//! OWNERS: @ui

use windowd::modal_gate::{input_verdict, SlotFacts, Verdict};

const fn slot(owner_sid: u64, modal: bool, live: bool) -> SlotFacts {
    SlotFacts { owner_sid, process: 1, modal, live }
}

/// A second instance of app 7 (another process under the same owner id) keeps its input while
/// the first instance's dialog is open — and its own dialog gates nothing of the first.
#[test]
fn two_instances_of_one_app_do_not_gate_each_other() {
    let first = slot(7, true, true);
    let second = SlotFacts { process: 2, ..slot(7, false, true) };
    assert_eq!(input_verdict(1, &[first, second]), Verdict::Allow);
    let (first, second) = (slot(7, false, true), SlotFacts { modal: true, ..second });
    assert_eq!(input_verdict(0, &[first, second]), Verdict::Allow);
}

/// Two windows of app 7, one modal: the sibling is refused, the modal and app 9 pass; once the
/// modal is off, the sibling passes again.
#[test]
fn an_app_modal_refuses_the_owners_other_windows_until_it_is_off() {
    let mut slots =
        [slot(7, true, true), slot(7, false, true), slot(9, false, true), slot(0, false, false)];
    assert_eq!(input_verdict(1, &slots), Verdict::RefusedByModal { modal_idx: 0 });
    assert_eq!(input_verdict(0, &slots), Verdict::Allow);
    assert_eq!(input_verdict(2, &slots), Verdict::Allow);
    assert_eq!(input_verdict(3, &slots), Verdict::Allow);
    slots[0].modal = false;
    assert_eq!(input_verdict(1, &slots), Verdict::Allow);
}

/// Two modals of the same owner: each refuses the other (the DSL runtime never opens two
/// app-modal windows of one app at once; the gate stays fail-closed if it did).
#[test]
fn test_reject_two_modals_of_one_owner_block_each_other() {
    let slots = [slot(7, true, true), slot(7, true, true)];
    assert_eq!(input_verdict(0, &slots), Verdict::Allow);
    assert_eq!(input_verdict(1, &slots), Verdict::Allow);
    let with_plain = [slot(7, true, true), slot(7, true, true), slot(7, false, true)];
    assert_eq!(input_verdict(2, &with_plain), Verdict::RefusedByModal { modal_idx: 0 });
}
