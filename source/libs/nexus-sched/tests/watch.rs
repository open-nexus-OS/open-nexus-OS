// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! An exhausted budget is an event for the supervisor (RFC-0120 amendment 2026-12-07,
//! TASK-0365 P4): the contract on the host model before kernel code — every watched right above
//! a reservation's right is owed one notice per episode, a holder cannot take its own
//! exhaustion away from the rights above it, and a notice a sink could not take is owed again.

use nexus_sched::time_right::{decode_budget_exhausted, encode_budget_exhausted};
use nexus_sched::{ReservationId, RightId, TimeRightError as E, TimeRights};

type Model = TimeRights<48, 48, 4>;
const MS: u64 = 1_000_000;
const PERIOD: u64 = 10 * MS;
const SUPERVISOR: u32 = 7;
const CHILD: u32 = 9;

/// init's tree: the root, a right handed to a child service, and the child's reservation.
fn tree() -> (Model, RightId, ReservationId) {
    let mut m = Model::new(800_000);
    let handed = m.derive(m.root(), 400_000, 0).unwrap();
    let res = m.bind(handed, 100_000, PERIOD, 0, 0).unwrap();
    (m, handed, res)
}

/// Runs the reservation's whole budget of the period that contains `now` and says so.
fn spin(m: &mut Model, res: ReservationId, now: u64) -> bool {
    let (_, _, left, _) = m.state(res).unwrap();
    let _ = m.charge(res, left, now);
    m.ran_out(res, now).unwrap()
}

/// All notices owed now, as `(sink, child, run_outs)`.
fn drain(m: &mut Model) -> Vec<(u32, RightId, u32)> {
    core::iter::from_fn(|| m.take_notice()).map(|n| (n.sink, n.child, n.run_outs)).collect()
}

#[test]
fn a_budget_that_runs_out_is_owed_to_the_watcher_above() {
    let (mut m, handed, res) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    assert!(spin(&mut m, res, MS));
    assert_eq!(drain(&mut m), vec![(SUPERVISOR, handed, 1)]);
    assert_eq!(m.take_notice(), None, "taken once");
    assert!(m.audit(MS));
}

#[test]
fn nothing_is_owed_without_a_watch() {
    let (mut m, _, res) = tree();
    assert!(!spin(&mut m, res, MS));
    assert_eq!(m.take_notice(), None);
}

#[test]
fn one_notice_per_episode_and_the_count_goes_on() {
    let (mut m, handed, res) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    // Five periods in a row run out: one notice, at the first.
    for period in 0..5u64 {
        let now = period * PERIOD + MS;
        if period > 0 {
            m.replenish(res, period * PERIOD).unwrap();
        }
        assert_eq!(spin(&mut m, res, now), period == 0, "period {period}");
        let owed = if period == 0 { vec![(SUPERVISOR, handed, 1)] } else { vec![] };
        assert_eq!(drain(&mut m), owed, "period {period}");
    }
    // A period it stays within its budget ends the episode ...
    m.replenish(res, 5 * PERIOD).unwrap();
    m.replenish(res, 6 * PERIOD).unwrap();
    // ... and the next run-out starts one: the notice carries the count since the bind.
    assert!(spin(&mut m, res, 6 * PERIOD + MS));
    assert_eq!(drain(&mut m), vec![(SUPERVISOR, handed, 6)]);
}

#[test]
fn a_sleep_over_a_whole_period_ends_the_episode() {
    let (mut m, handed, res) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    assert!(spin(&mut m, res, MS));
    let _ = drain(&mut m);
    // It wakes more than a period past its deadline: the periods between did not run out.
    m.wake(res, 3 * PERIOD + MS).unwrap();
    assert!(spin(&mut m, res, 3 * PERIOD + 2 * MS));
    assert_eq!(drain(&mut m), vec![(SUPERVISOR, handed, 2)]);
}

#[test]
fn every_watched_right_above_is_owed_with_its_own_child() {
    let mut m = Model::new(800_000);
    let apps = m.derive(m.root(), 400_000, 0).unwrap();
    let app = m.derive(apps, 100_000, 0).unwrap();
    let res = m.bind(app, 50_000, PERIOD, 0, 0).unwrap();
    m.watch(m.root(), SUPERVISOR).unwrap();
    m.watch(apps, CHILD).unwrap();
    assert!(spin(&mut m, res, MS));
    // The nearer watcher sees the app's right, the root's watcher the right it handed out.
    assert_eq!(drain(&mut m), vec![(SUPERVISOR, apps, 1), (CHILD, app, 1)]);
}

#[test]
fn test_reject_a_child_watches_its_own_exhaustion_away() {
    let (mut m, handed, own) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    // The child watches the right it holds and one it derives from it, and binds from both.
    m.watch(handed, CHILD).unwrap();
    let deeper = m.derive(handed, 100_000, 0).unwrap();
    m.watch(deeper, CHILD).unwrap();
    let hidden = m.bind(deeper, 50_000, PERIOD, 1, 0).unwrap();
    assert!(spin(&mut m, own, MS));
    assert!(spin(&mut m, hidden, MS));
    let owed = drain(&mut m);
    // The supervisor hears of both, each under the right it handed out.
    let supervisors: Vec<_> = owed.iter().filter(|n| n.0 == SUPERVISOR).collect();
    assert_eq!(supervisors.len(), 2, "{owed:?}");
    assert!(supervisors.iter().all(|n| n.1 == handed));
    // The child's own watches hear only of what lies below the watched right: never of a
    // reservation bound from the watched right itself.
    let childs: Vec<_> = owed.iter().filter(|n| n.0 == CHILD).collect();
    assert_eq!(childs, vec![&(CHILD, deeper, 1)]);
}

#[test]
fn test_reject_watch_of_a_revoked_right() {
    let (mut m, handed, res) = tree();
    m.revoke(handed).unwrap();
    assert_eq!(m.watch(handed, CHILD), Err(E::Revoked));
    // Nothing of a revoked right runs out, and nothing is owed for it.
    assert_eq!(m.ran_out(res, MS), Err(E::Revoked));
    assert_eq!(m.take_notice(), None);
    // A stale id of a slot that was derived again names nothing either.
    let again = m.derive(m.root(), 400_000, 0).unwrap();
    assert_ne!(again, handed);
    assert_eq!(m.watch(handed, CHILD), Err(E::Revoked));
}

#[test]
fn a_watch_that_ended_and_a_right_revoked_meanwhile_are_owed_nothing() {
    let (mut m, handed, res) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    assert!(spin(&mut m, res, MS));
    assert_eq!(m.unwatch_sink(SUPERVISOR), 1);
    assert_eq!(m.take_notice(), None, "the sink is gone");
    m.watch(m.root(), SUPERVISOR).unwrap();
    m.replenish(res, PERIOD).unwrap();
    m.replenish(res, 2 * PERIOD).unwrap();
    assert!(spin(&mut m, res, 2 * PERIOD + MS));
    m.revoke(handed).unwrap();
    assert_eq!(m.take_notice(), None, "its right is gone");
    assert_eq!(m.unwatch_sink(0), 0, "no sink is not a sink");
}

#[test]
fn a_notice_a_full_sink_could_not_take_is_owed_again() {
    let (mut m, handed, res) = tree();
    m.watch(m.root(), SUPERVISOR).unwrap();
    assert!(spin(&mut m, res, MS));
    let first = m.take_notice().unwrap();
    m.owe_again(&first);
    // Meanwhile it ran out again: the notice that goes out carries the count of now.
    m.replenish(res, PERIOD).unwrap();
    assert!(!spin(&mut m, res, PERIOD + MS));
    assert_eq!(drain(&mut m), vec![(SUPERVISOR, handed, 2)]);
    // A reservation that ended is owed nothing again.
    m.unbind(res, 2 * PERIOD).unwrap();
    m.owe_again(&first);
    assert_eq!(m.take_notice(), None);
}

#[test]
fn the_frame_carries_the_task_the_count_and_the_right() {
    let (m, handed, _) = tree();
    let _ = m;
    let frame = encode_budget_exhausted(41, 3, handed);
    assert_eq!(decode_budget_exhausted(&frame), Some((41, 3, handed.to_raw())));
    assert_eq!(decode_budget_exhausted(&frame[..16]), None);
    let mut other = frame;
    other[0] = 0x71;
    assert_eq!(decode_budget_exhausted(&other), None);
}
