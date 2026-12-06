// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the process gate's proof on the host (TASK-0330 P10): every interleaving of two
//! and of three flows of `life_model.rs` — over the real `Life` and `Orders` — and what must
//! hold in each world at rest. The flows of a world move in any order; a world met twice is
//! walked once. Each `test_reject_*` here leaves one rule of the protocol out and names what
//! then goes wrong; the rule's own refusals are `life::rule`'s.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::model::{Break, Op, Proc, Wait, World, L, N, P, S, TASKS, X};
use super::{Life, Published, State};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// What must hold when no flow can move: no gift lost or left in a dead process, no kill lost,
/// no thread alive in a dead process or frozen otherwise than its process, no wait without its
/// wake, no live task that nothing will start.
fn at_rest(world: &World) -> Option<&'static str> {
    for task in 1..TASKS {
        let (life, body) = (&world.life[task], &world.body[task]);
        let leader = &world.life[world.leader_of(task)];
        if world.given[task] != world.collected[task] + life.estate.len() as u8 {
            return Some("a gift vanished");
        }
        if !life.is_live() {
            if life.state() != State::Unborn && !life.estate.is_empty() {
                return Some("a gift outlived its process's claim");
            }
            continue;
        }
        if world.killed[task] {
            return Some("a kill was lost");
        }
        if !leader.is_live() {
            return Some("a thread lives in a process whose leader is gone");
        }
        if body.suspended != leader.process_frozen() {
            return Some("a thread's freeze differs from its process's");
        }
        let zombie = |child: &u32| world.life[*child as usize].exit().is_some();
        if body.wait == Wait::Blocked && life.children().iter().any(zombie) {
            return Some("a wait lost its wake");
        }
        if !body.on_cpu && !body.suspended && body.wait == Wait::Running {
            return Some("a live task that nothing will start");
        }
    }
    None
}

/// What a walk of every interleaving found.
struct Walked {
    worlds: usize,
    rests: usize,
    bad: BTreeSet<&'static str>,
    /// The tasks' states at rest (`code`, by pid), one entry per distinct outcome.
    ends: BTreeSet<String>,
}

/// A life's state as one letter.
fn code(life: &Proc) -> char {
    match life.state() {
        State::Unborn => 'U',
        State::Live => 'L',
        State::Exiting => 'E',
        State::Zombie { .. } => 'Z',
        State::Reaped => 'R',
    }
}

/// Walks every order of the flows' moves from `start`; a world met before is not walked again,
/// and a world that broke a rule is not walked on.
fn walk(start: World) -> Walked {
    let mut seen = BTreeSet::new();
    let mut out = Walked { worlds: 0, rests: 0, bad: BTreeSet::new(), ends: BTreeSet::new() };
    let mut todo = vec![start];
    while let Some(world) = todo.pop() {
        if !seen.insert(format!("{world:?}")) {
            continue;
        }
        out.worlds += 1;
        let moves: Vec<usize> = (0..world.flows()).filter(|&flow| world.enabled(flow)).collect();
        if moves.is_empty() {
            out.rests += 1;
            out.bad.extend(at_rest(&world));
            out.ends.insert(world.life.iter().map(code).collect());
        }
        for flow in moves {
            let mut next = world.clone();
            next.step(flow);
            match next.bad {
                Some(bad) => drop(out.bad.insert(bad)),
                None => todo.push(next),
            }
        }
    }
    out
}

/// A kill of the process by its parent, and one by right (the pressure path).
const KILL: Op = Op::Kill { target: L, as_parent: true };
const TAKE: Op = Op::Kill { target: L, as_parent: false };
const TAKE_THREAD: Op = Op::Kill { target: S, as_parent: false };
const THREAD: Op = Op::Spawn { new: N, thread: true };
const CHILD: Op = Op::Spawn { new: N, thread: false };
const FREEZE_THAW: &[Op] = &[Op::Freeze(L), Op::Thaw(L)];

type Plan = &'static [(usize, &'static [Op])];

/// The scenarios: who does what beside whom, and who starts parked.
const SCENARIOS: &[(&str, Plan, &[usize])] = &[
    ("exit, foreign kill", &[(L, &[Op::Exit]), (P, &[KILL])], &[]),
    ("exit, wait and reap", &[(L, &[Op::Exit]), (P, &[Op::WaitChild])], &[]),
    ("a parked process's kill and reap", &[(P, &[KILL, Op::WaitChild])], &[L, S]),
    ("thread spawn, leader's exit", &[(S, &[THREAD]), (L, &[Op::Exit])], &[]),
    ("child spawn, foreign kill", &[(L, &[CHILD]), (P, &[KILL])], &[]),
    ("freeze, thread spawn", &[(P, &[Op::Freeze(L)]), (S, &[THREAD])], &[]),
    ("freeze and thaw, thread spawn", &[(P, FREEZE_THAW), (S, &[THREAD])], &[]),
    ("gift, exit", &[(P, &[Op::Give(L)]), (L, &[Op::Exit])], &[]),
    ("two killers, the target's exit", &[(P, &[KILL]), (X, &[TAKE]), (L, &[Op::Exit])], &[]),
    ("two killers of a parked process", &[(P, &[KILL, Op::WaitChild]), (X, &[TAKE])], &[L]),
    (
        "thread spawn, leader's exit, the parent's wait",
        &[(S, &[THREAD]), (L, &[Op::Exit]), (P, &[Op::WaitChild])],
        &[],
    ),
    ("freeze, kill, the target runs", &[(P, FREEZE_THAW), (X, &[TAKE])], &[]),
    (
        "a wait, its child's exit, the waiter's kill",
        &[(L, &[Op::WaitChild]), (S, &[Op::Exit]), (P, &[KILL])],
        &[],
    ),
    ("gift, kill, exit", &[(P, &[Op::Give(L), Op::Give(L)]), (X, &[TAKE]), (L, &[Op::Exit])], &[]),
    (
        "thread spawn, freeze and thaw, kill",
        &[(S, &[THREAD]), (P, FREEZE_THAW), (X, &[TAKE_THREAD])],
        &[],
    ),
    (
        "child spawn, freeze, a thread's exit",
        &[(L, &[CHILD, Op::WaitChild]), (P, FREEZE_THAW), (S, &[Op::Exit])],
        &[],
    ),
];

/// The walk of the scenario called `name`, with `brk` left out.
fn run(brk: Break, name: &str) -> Walked {
    let (_, plan, parked) = SCENARIOS.iter().find(|(n, ..)| *n == name).expect("a scenario");
    walk(World::new(brk, plan, parked))
}

/// Every interleaving of two and of three flows keeps the gate: one funnel per task, no gift
/// after the claim, a zombie only after its hart left, no wait without its wake, no kill lost
/// or downgraded, no thread in a dead process, no thread frozen otherwise than its process.
#[test]
fn every_interleaving_of_two_and_three_flows_keeps_the_gate() {
    let (mut worlds, mut rests) = (0, 0);
    for (name, ..) in SCENARIOS {
        let walked = run(Break::None, name);
        assert!(walked.bad.is_empty(), "{name}: {:?}", walked.bad);
        assert!(walked.worlds >= 10 && walked.rests > 0, "{name}: {}", walked.worlds);
        worlds += walked.worlds;
        rests += walked.rests;
    }
    assert!(worlds > 5_000 && rests > 30, "{worlds} worlds, {rests} at rest");
}

/// The walks reach the outcomes they are about: both ends of a race, and no third.
#[test]
fn the_walks_reach_both_ends_of_their_races() {
    let ends = |name: &str| {
        let ends = run(Break::None, name).ends;
        ends.iter().map(|end| &end[1..]).collect::<Vec<_>>().join(" ")
    };
    // A leader's exit beside a thread's spawn: the newborn was never born (its parent took the
    // kill first), or it died with the process — released, like its parent, the leader gone.
    assert_eq!(ends("thread spawn, leader's exit"), "LZRRL LZRUL");
    // A wait beside the exit: the child is reaped in every order.
    assert_eq!(ends("exit, wait and reap"), "LRRUL");
    // A freeze and its thaw beside a kill: dead in every order.
    assert_eq!(ends("freeze, kill, the target runs"), "LZRUL");
    // A freeze beside a spawn: the newborn lives, frozen with its process (`at_rest`) — or
    // its parent parked before it spawned.
    assert_eq!(ends("freeze, thread spawn"), "LLLLL LLLUL");
    // The waiter is killed, and its thread with it — or after the thread's own exit, whose
    // zombie the dead waiter never reaps: the funnel's to release (`Claim::children`).
    assert_eq!(ends("a wait, its child's exit, the waiter's kill"), "LZRUL LZZUL");
}

#[test]
fn test_reject_gift_to_an_exiting_process_in_two_holds() {
    let bad = run(Break::GiftInTwoHolds, "gift, exit").bad;
    assert!(bad.contains("a gift outlived its process's claim"), "{bad:?}");
}

#[test]
fn test_reject_thread_joining_a_dying_process_unread() {
    let bad = run(Break::JoinUnread, "thread spawn, leader's exit").bad;
    assert!(bad.contains("a thread lives in a process whose leader is gone"), "{bad:?}");
}

#[test]
fn test_reject_a_zombie_published_before_its_hart_left() {
    let bad = run(Break::PublishBeforeLeave, "exit, wait and reap").bad;
    assert!(bad.contains("a reaped task's hart was still on its space"), "{bad:?}");
    // A thread released by its own publish frees a space its hart still names.
    assert!(bad.contains("a task was released while its hart was on its space"), "{bad:?}");
}

#[test]
fn test_reject_a_freeze_that_downgrades_a_kill_between_its_read_and_its_write() {
    let bad = run(Break::FreezeReadsThenWrites, "freeze, kill, the target runs").bad;
    assert!(bad.contains("a kill was lost"), "{bad:?}");
}

#[test]
fn test_reject_a_dispatch_of_an_ordered_task() {
    let bad = run(Break::DispatchUnread, "a wait, its child's exit, the waiter's kill").bad;
    assert!(bad.contains("an ordered task reached user mode from a dispatch"), "{bad:?}");
}

#[test]
fn test_reject_a_start_of_a_claimed_task() {
    let bad = run(Break::StartUnread, "thread spawn, leader's exit").bad;
    assert!(bad.contains("a task in another's funnel was started"), "{bad:?}");
}

#[test]
fn test_reject_a_freeze_executed_after_its_thaw() {
    let bad = run(Break::ParkUnread, "freeze and thaw, thread spawn").bad;
    assert!(bad.contains("a thread's freeze differs from its process's"), "{bad:?}");
}

/// Pid 1 with its children 2 and 3 (a parent's claim meets one dead and one that runs).
fn parent_of_two() -> (Proc, Proc, Proc) {
    let (mut parent, mut dead, mut runs) =
        (Proc::new(Vec::new()), Proc::new(Vec::new()), Proc::new(Vec::new()));
    assert_eq!(parent.first(), Ok(()));
    assert_eq!(Life::birth(&mut parent, 1, &mut dead, 2, false), Ok(None));
    assert_eq!(Life::birth(&mut parent, 1, &mut runs, 3, false), Ok(None));
    (parent, dead, runs)
}

#[test]
fn a_dying_parent_releases_its_children() {
    let (mut parent, mut dead, mut runs) = parent_of_two();
    assert!(dead.claim_exit().is_some());
    assert_eq!(Life::publish(&mut dead, 2, None, 0, 9), Ok(Published::Zombie));
    let claim = parent.claim_exit().expect("the parent's claim");
    assert_eq!(claim.children, vec![2, 3]);
    // The zombie nobody will wait for is released by the parent's funnel, once.
    assert!(dead.disown(1));
    assert_eq!((dead.state(), dead.parent()), (State::Reaped, None));
    assert!(!dead.disown(1));
    // The child that runs is nobody's from here on, and its own publish releases it.
    assert!(!runs.disown(1));
    assert_eq!((runs.state(), runs.parent()), (State::Live, None));
    assert!(runs.claim_exit().is_some());
    assert_eq!(Life::publish(&mut runs, 3, None, 0, 9), Ok(Published::Released));
    assert_eq!(runs.orphan(), Ok(None));
}

#[test]
fn test_reject_disown_by_a_stranger() {
    let (_, mut dead, _) = parent_of_two();
    assert!(dead.claim_exit().is_some());
    assert_eq!(Life::publish(&mut dead, 2, None, 0, 9), Ok(Published::Zombie));
    assert!(!dead.disown(7));
    assert_eq!((dead.exit(), dead.parent()), (Some((0, 9)), Some(1)));
}
