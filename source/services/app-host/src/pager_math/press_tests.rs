// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Every end of a press (RFC-0133, `Press`): a Tap at the press without a `LongPress` in the
//! chain, a held Tap at a release within the slop, a `LongPress` at 480 ms, a drag past the
//! slop, nothing on a leave — never two — and `device.pressCtrl` only inside a Ctrl press's
//! dispatch.

use super::*;

const MS: u64 = 1_000_000;

/// How a press ended, as the host's glue reads `Press`: the Tap at the press when none is held,
/// then the first of the deadline (`long_press_due` ends the press — the host drops it) and the
/// release.
#[derive(Debug, PartialEq, Eq)]
enum End {
    TapAtPress,
    TapAtRelease,
    LongPress,
    Track,
    Nothing,
}

/// One press: where it landed, the pointer's travel while held (`moves`), whether it left, and
/// when the button went up (`None`: still down when the deadline ran at 480 ms).
fn run(
    (paged, tap_hit, long, slider): (bool, bool, bool, bool),
    moves: &[(i32, i32)],
    leaves: bool,
    release_ms: Option<u64>,
) -> End {
    let mut press = Press::at_press(paged, tap_hit, long, slider);
    let tap_at_press = tap_hit && !press.held_tap;
    for &(dx, dy) in moves {
        press = press.moved(paged, dx, dy);
        if paged && press.lock == Lock::Undecided {
            press.lock = axis_lock(dx, dy);
        }
    }
    if leaves {
        press = press.left();
    }
    let held_ns = release_ms.map_or(LONG_PRESS_NS, |ms| ms * MS);
    let fired = release_ms.is_none_or(|ms| ms * MS >= LONG_PRESS_NS)
        && press.long_press_due(held_ns.min(LONG_PRESS_NS));
    let end = match (fired, press.released()) {
        (true, _) => End::LongPress,
        (false, GestureEnd::Tap) => End::TapAtRelease,
        (false, GestureEnd::Track) => End::Track,
        (false, GestureEnd::Nothing) => End::Nothing,
    };
    if tap_at_press {
        // The Tap fired at the press: nothing may follow it but a drag of the track.
        assert!(matches!(end, End::Nothing | End::Track), "{end:?} after a Tap at the press");
        return End::TapAtPress;
    }
    end
}

const PLAIN: (bool, bool, bool, bool) = (false, true, false, false);
const LONG: (bool, bool, bool, bool) = (false, true, true, false);

#[test]
fn a_tap_within_the_slop_before_480_ms_fires_at_the_release() {
    assert_eq!(run(LONG, &[], false, Some(120)), End::TapAtRelease);
    assert_eq!(run(LONG, &[(2, -2)], false, Some(479)), End::TapAtRelease);
    // A node whose chain has a `LongPress` and no `Tap`: the (empty) Tap still waits.
    assert_eq!(run((false, false, true, false), &[], false, Some(100)), End::TapAtRelease);
}

#[test]
fn a_press_held_480_ms_with_the_button_down_is_a_long_press() {
    let press = Press::at_press(false, true, true, false);
    assert!(!press.long_press_due(LONG_PRESS_NS - 1));
    assert!(press.long_press_due(LONG_PRESS_NS));
    assert_eq!(run(LONG, &[], false, None), End::LongPress);
    assert_eq!(run(LONG, &[(2, 2), (-2, 0)], false, None), End::LongPress);
    // The release that follows a long press finds no press: the host dropped it.
    assert_eq!(run(LONG, &[], false, Some(900)), End::LongPress);
}

#[test]
fn a_drag_past_the_slop_disarms_and_drops_the_tap() {
    for travel in [(3, 0), (0, -3), (40, 12)] {
        let press = Press::at_press(false, true, true, false).moved(false, travel.0, travel.1);
        assert!(!press.long_armed && !press.held_tap, "{travel:?}");
        assert!(!press.long_press_due(u64::MAX));
        assert_eq!(press.released(), GestureEnd::Nothing);
    }
    // Back inside the slop it stays a drag: no Tap, no long press.
    assert_eq!(run(LONG, &[(5, 0), (0, 0)], false, None), End::Nothing);
    assert_eq!(run(LONG, &[(5, 0), (0, 0)], false, Some(100)), End::Nothing);
}

#[test]
fn a_leave_disarms_and_drops_the_tap() {
    assert_eq!(run(LONG, &[], true, None), End::Nothing);
    assert_eq!(run(LONG, &[], true, Some(100)), End::Nothing);
    assert_eq!(run((true, true, true, false), &[], true, Some(100)), End::Nothing);
}

#[test]
fn a_node_without_long_press_keeps_its_tap_at_the_press() {
    let press = Press::at_press(false, true, false, false);
    assert_eq!(press, Press { lock: Lock::Undecided, held_tap: false, long_armed: false });
    assert!(!press.long_press_due(u64::MAX), "no deadline without a LongPress");
    for release in [Some(50), Some(2_000), None] {
        assert_eq!(run(PLAIN, &[], false, release), End::TapAtPress);
        assert_eq!(run(PLAIN, &[(30, 0)], false, release), End::TapAtPress);
    }
    // A slider's press places its thumb at the press, whatever its chain holds.
    assert_eq!(run((false, true, true, true), &[], false, None), End::TapAtPress);
    // No handler at all: nothing, at any time.
    assert_eq!(run((false, false, false, false), &[], false, None), End::Nothing);
}

/// Without a `LongPress` a press in a paged viewport is `gesture_end`'s, case by case; with one
/// only the still press differs (the deadline may take it).
#[test]
fn the_paged_cases_are_unchanged() {
    for tap_hit in [false, true] {
        let press = Press::at_press(true, tap_hit, false, false);
        assert_eq!((press.held_tap, press.long_armed), (tap_hit, false));
        for (travel, lock) in [
            ((0, 0), Lock::Undecided),
            ((5, 5), Lock::Undecided),
            ((9, 1), Lock::Track),
            ((1, 9), Lock::Cross),
        ] {
            let moved = Press { lock, ..press.moved(true, travel.0, travel.1) };
            assert_eq!(moved.released(), gesture_end(lock, tap_hit), "{travel:?} {tap_hit}");
            assert!(!moved.long_press_due(u64::MAX));
        }
    }
    let paged_long = (true, true, true, false);
    assert_eq!(run(paged_long, &[], false, Some(100)), End::TapAtRelease);
    assert_eq!(run(paged_long, &[], false, None), End::LongPress);
    // Past the slop, short of the axis lock: no long press, the Tap as in any paged press.
    assert_eq!(run(paged_long, &[(5, 0)], false, None), End::TapAtRelease);
    assert_eq!(run(paged_long, &[(40, 2)], false, None), End::Track);
    assert_eq!(run(paged_long, &[(2, 40)], false, None), End::Nothing);
}

#[test]
fn test_reject_a_press_that_ends_twice() {
    let travels: [&[(i32, i32)]; 5] = [&[], &[(2, 2)], &[(4, 0)], &[(40, 0)], &[(0, 40)]];
    for bits in 0..16u8 {
        let at = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
        for moves in travels {
            for leaves in [false, true] {
                for release in [Some(10), Some(480), Some(5_000), None] {
                    // `run` asserts that a Tap at the press is followed by no Tap and no
                    // LongPress; a held Tap and a LongPress exclude each other by its match.
                    let end = run(at, moves, leaves, release);
                    let press = Press::at_press(at.0, at.1, at.2, at.3);
                    if !press.long_armed {
                        assert_ne!(end, End::LongPress, "{at:?} {moves:?}");
                    }
                    if leaves {
                        assert!(
                            matches!(end, End::Nothing | End::TapAtPress | End::Track),
                            "{at:?} {moves:?} {end:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn press_ctrl_is_set_only_inside_a_ctrl_presss_dispatch() {
    assert!(!press_ctrl(), "outside any dispatch");
    assert!(with_press_ctrl(true, press_ctrl), "a Ctrl press's Tap or LongPress");
    assert!(!press_ctrl(), "cleared when the dispatch returns");
    assert!(!with_press_ctrl(false, press_ctrl), "a press without Ctrl");
    assert!(!press_ctrl());
}
