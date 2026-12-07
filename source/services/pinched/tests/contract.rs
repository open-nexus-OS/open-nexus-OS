// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the broker's contract on the host (RFC-0122) — the whole of its deciding half
//! driven through a recording system: the order jobs start in, the bounds that answer
//! `STATUS_BUSY`, what a cancel reaches, whose objects a worker is ever granted, and what
//! becomes of a worker that dies, hangs or answers out of turn.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file

mod support;

use pinched::dispatch::{
    Verdict, JOB_DEADLINE_NS, MAX_CLIENTS, MAX_QUEUED, MAX_QUEUED_PER_CLIENT, MAX_WORKER_PROCESSES,
};
use pinched::protocol::{self as pn, Header, Submit};
use support::*;

#[test]
fn classes_are_served_in_order_and_clients_take_turns() {
    let mut b = Bench::new();
    let (one, two) = (b.open(1), b.open(2));
    b.source(1, 1);
    b.source(2, 1);
    // Client 1 floods the background class, then both ask for what the screen shows.
    for job in 0..6 {
        b.decode(1, job, pn::CLASS_BACKGROUND, 1);
    }
    b.decode(2, 100, pn::CLASS_BACKGROUND, 1);
    b.decode(1, 50, pn::CLASS_VISIBLE, 1);
    b.decode(2, 150, pn::CLASS_VISIBLE, 1);
    b.decode(1, 60, pn::CLASS_NEAR, 1);
    // One job per worker process: each client's visible job starts first.
    b.dispatch();
    assert_eq!(b.sys.grants.len(), 2);
    let mut order = Vec::new();
    while let Some(grant) = b.sys.grants.first().copied() {
        b.sys.grants.remove(0);
        b.finish(grant, pn::STATUS_OK);
        b.dispatch();
        order.push(grant);
    }
    let of_one: Vec<u32> = b.answers(one).iter().map(|(job, _)| *job).collect();
    assert_eq!(of_one, [50, 60, 0, 1, 2, 3, 4, 5], "visible, then near, then background in order");
    assert_eq!(b.answers(two), [(150, pn::STATUS_OK), (100, pn::STATUS_OK)]);
    // A worker per client, each frozen whenever its job was answered.
    assert_eq!(b.sys.spawned.len(), 2);
    assert_eq!(b.sys.frozen.len(), order.len());
    assert_eq!(b.broker.queued(), 0);
}

#[test]
fn trusted_jobs_take_turns_between_clients_within_a_class() {
    let mut b = Bench::new();
    let (one, two) = (b.open(1), b.open(2));
    for job in 0..3 {
        b.submit(1, job, pn::CLASS_BACKGROUND, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    }
    for job in 10..13 {
        b.submit(2, job, pn::CLASS_BACKGROUND, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    }
    // One trusted job per call: requests are read between them.
    assert!(b.broker.dispatch(&mut b.sys));
    assert_eq!(b.sys.trusted.len(), 1);
    b.dispatch();
    let order: Vec<(u32, u32)> = b
        .sys
        .events
        .iter()
        .filter(|(_, e)| e.op == pn::OP_SUBMIT)
        .map(|(to, e)| (*to, e.job))
        .collect();
    assert_eq!(order, [(two, 10), (one, 0), (two, 11), (one, 1), (two, 12), (one, 2)]);
    // No worker process for the system's own input.
    assert!(b.sys.spawned.is_empty());
}

#[test]
fn test_reject_queue_over_bound() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    for job in 0..MAX_QUEUED_PER_CLIENT as u32 {
        b.decode(1, job, pn::CLASS_BACKGROUND, 1);
    }
    // The client's share is full: answered at once, nothing queued, its object released.
    let refused = b.decode(1, 999, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(one), [(999, pn::STATUS_BUSY)]);
    assert_eq!(b.broker.queued(), MAX_QUEUED_PER_CLIENT);
    assert!(b.sys.closed.contains(&refused));
    assert!(b.sys.headers.contains(&(refused, Header::of(pn::STATUS_BUSY))));
    // The queue as a whole: two more clients fill it, the fourth is refused.
    b.open(2);
    b.source(2, 1);
    for job in 0..MAX_QUEUED_PER_CLIENT as u32 {
        b.decode(2, job, pn::CLASS_BACKGROUND, 1);
    }
    assert_eq!(b.broker.queued(), MAX_QUEUED);
    let three = b.open(3);
    b.source(3, 1);
    b.decode(3, 1, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(three), [(1, pn::STATUS_BUSY)]);
    assert_eq!(b.broker.queued(), MAX_QUEUED);
}

#[test]
fn test_reject_job_number_in_flight() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    let first = b.decode(1, 7, pn::CLASS_VISIBLE, 1);
    // Waiting: a second job of the number is refused, the first is untouched.
    let second = b.decode(1, 7, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(one), [(7, pn::STATUS_DUPLICATE)]);
    assert!(b.sys.closed.contains(&second) && !b.sys.closed.contains(&first));
    // Running: the same.
    b.dispatch();
    b.decode(1, 7, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(one), [(7, pn::STATUS_DUPLICATE), (7, pn::STATUS_DUPLICATE)]);
    // Another client's job of the same number is its own.
    let two = b.open(2);
    b.source(2, 1);
    b.decode(2, 7, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(two), []);
    // Answered: the number is free again.
    let grant = b.sys.grants[0];
    b.finish(grant, pn::STATUS_OK);
    b.decode(1, 7, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(one).last(), Some(&(7, pn::STATUS_OK)));
    assert_eq!(b.broker.queued(), 2, "client 2's job and client 1's new one");
}

#[test]
fn a_cancel_removes_a_waiting_job_and_reaches_a_running_one() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    let running = b.decode(1, 1, pn::CLASS_VISIBLE, 1);
    let waiting = b.decode(1, 2, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    b.numbered(1, pn::OP_CANCEL, 2);
    assert_eq!(b.answers(one), [(2, pn::STATUS_CANCELLED)]);
    assert!(b.sys.closed.contains(&waiting));
    // The running job's word is set; its worker answers for it at its next chunk.
    b.numbered(1, pn::OP_CANCEL, 1);
    assert_eq!(b.sys.cancels, [running]);
    let grant = b.sys.grants[0];
    b.finish(grant, pn::STATUS_CANCELLED);
    assert_eq!(b.answers(one), [(2, pn::STATUS_CANCELLED), (1, pn::STATUS_CANCELLED)]);
    // A cancel of a job that is gone answers nothing.
    b.numbered(1, pn::OP_CANCEL, 1);
    assert_eq!(b.answers(one).len(), 2);
}

#[test]
fn test_reject_cancel_of_another_clients_job() {
    let mut b = Bench::new();
    let (one, two) = (b.open(1), b.open(2));
    b.source(1, 1);
    b.decode(1, 5, pn::CLASS_VISIBLE, 1);
    b.decode(1, 6, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    // Client 2 names client 1's running job and its waiting one: neither is touched.
    b.numbered(2, pn::OP_CANCEL, 5);
    b.numbered(2, pn::OP_CANCEL, 6);
    assert!(b.sys.cancels.is_empty());
    assert_eq!(b.broker.queued(), 1);
    assert_eq!(b.answers(one), []);
    assert_eq!(b.answers(two), []);
}

#[test]
fn test_reject_cross_client_object() {
    let mut b = Bench::new();
    let mut own: Vec<(u64, Vec<u32>)> = Vec::new();
    for sid in 1..=3u64 {
        b.open(sid);
        let mut objects = vec![b.source(sid, 1), b.source(sid, 2)];
        for job in 0..4 {
            objects.push(b.decode(sid, job, pn::CLASS_VISIBLE, 1 + job % 2));
        }
        own.push((sid, objects));
    }
    // Client 2 names a source number only client 3 could mean differently: numbers are per
    // session, so it gets its own source 2 — and a number it never registered is refused.
    let stray = b.decode(2, 99, pn::CLASS_VISIBLE, 7);
    while b.broker.queued() > 0 || !b.sys.grants.is_empty() {
        b.dispatch();
        let Some(grant) = b.sys.grants.first().copied() else { break };
        // Every object a worker is ever granted belongs to ONE client — the one whose
        // worker it is.
        let owner = own
            .iter()
            .find(|(_, objects)| objects.contains(&grant.object))
            .map(|(sid, _)| *sid)
            .expect("a granted job object belongs to a client");
        let source = grant.source.expect("a decode names a source");
        assert!(own.iter().any(|(sid, objects)| *sid == owner && objects.contains(&source)));
        let others = b.sys.grants.iter().filter(|g| g.worker == grant.worker);
        assert_eq!(others.count(), 1, "one job at a time in a worker");
        b.sys.grants.remove(0);
        b.finish(grant, pn::STATUS_OK);
    }
    assert_eq!(b.sys.spawned.len(), 3, "a worker process per client");
    assert!(b.sys.headers.contains(&(stray, Header::of(pn::STATUS_MALFORMED))));
}

#[test]
fn test_reject_worker_ipc() {
    // The whole of a worker's table (the topology declares it, the broker grants nothing
    // else): one endpoint — SEND to the broker's done endpoint — and no route to a service.
    use nexus_service_topology::slots::pinched_worker as slots;
    assert_eq!(
        slots::ALL,
        [slots::WAKE_FENCE, slots::DONE_SEND, slots::CONTROL, slots::JOB, slots::SOURCE]
    );
    // What a worker says on that endpoint is believed only as the answer of the job it
    // runs: another worker's id, a job it does not run, or a status outside the contract
    // answer nobody's job.
    let mut b = Bench::new();
    let (one, two) = (b.open(1), b.open(2));
    b.source(1, 1);
    b.source(2, 1);
    let object = b.decode(1, 1, pn::CLASS_VISIBLE, 1);
    b.decode(2, 2, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    let at = b.sys.grants.iter().position(|g| g.object == object).expect("client 1's job runs");
    let (first, second) = (b.sys.grants[at], b.sys.grants[1 - at]);
    // Worker 0 claims worker 1's job by its sequence number, then a job of its own that it
    // does not run; a stranger claims worker 0's.
    b.broker.worker_done(
        &mut b.sys,
        worker_sid(first.worker),
        &pn::encode_worker_done(second.seq + 5, 0, 0, 0, 0),
    );
    b.broker.worker_done(&mut b.sys, 0xDEAD, &pn::encode_worker_done(first.seq, 0, 0, 0, 0));
    assert_eq!(b.answers(one), []);
    assert_eq!(b.answers(two), []);
    assert_eq!(b.broker.stats.dropped, 2);
    // An answer without the finished header, or with a status no job may answer: the worker
    // is ended and its job answered as lost.
    b.broker.worker_done(
        &mut b.sys,
        worker_sid(first.worker),
        &pn::encode_worker_done(first.seq, 0, 0, 0, 0),
    );
    assert_eq!(b.answers(one), [(1, pn::STATUS_WORKER_LOST)]);
    assert_eq!(b.sys.killed, [first.worker]);
    b.sys.done_by_worker.push(second.object);
    b.broker.worker_done(
        &mut b.sys,
        worker_sid(second.worker),
        &pn::encode_worker_done(second.seq, pn::STATUS_WORKER_LOST, 0, 0, 0),
    );
    assert_eq!(b.answers(two), [(2, pn::STATUS_WORKER_LOST)]);
}

#[test]
fn a_worker_that_dies_or_hangs_loses_its_job_and_the_next_job_gets_a_new_one() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    b.decode(1, 1, pn::CLASS_VISIBLE, 1);
    b.decode(1, 2, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    // It dies: the job is lost, the waiting job starts in a new process.
    b.broker.child_exited(&mut b.sys, 101);
    assert_eq!(b.answers(one), [(1, pn::STATUS_WORKER_LOST)]);
    b.dispatch();
    assert_eq!(b.sys.spawned.len(), 2);
    // It hangs: the deadline ends it.
    let armed = b.sys.deadline.expect("a running job arms the clock");
    b.sys.now = armed;
    b.broker.clock(&mut b.sys);
    assert_eq!(b.answers(one), [(1, pn::STATUS_WORKER_LOST), (2, pn::STATUS_WORKER_LOST)]);
    assert_eq!(b.sys.deadline, None);
    let lost: Vec<u32> = b
        .sys
        .events
        .iter()
        .filter(|(_, e)| e.status == pn::STATUS_WORKER_LOST)
        .map(|(_, e)| e.a)
        .collect();
    assert_eq!(lost, [pn::LOST_EXITED, pn::LOST_DEADLINE]);
    assert!(armed >= JOB_DEADLINE_NS);
    assert!(pinched::dispatch::deadline_ns(pn::JOB_WORKER_PROBE) < JOB_DEADLINE_NS);
    // A death of a process the broker ended itself names nobody.
    b.broker.child_exited(&mut b.sys, 102);
    assert_eq!(b.answers(one).len(), 2);
    // A worker whose table refuses a job's grant kept what it had to release.
    b.sys.refuse_grant.push(0);
    b.decode(1, 3, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    assert_eq!(b.answers(one).last(), Some(&(3, pn::STATUS_WORKER_LOST)));
}

#[test]
fn the_ninth_client_takes_the_longest_idle_worker() {
    let mut b = Bench::new();
    for sid in 1..=MAX_WORKER_PROCESSES as u64 + 1 {
        b.open(sid);
        b.source(sid, 1);
    }
    for sid in 1..=MAX_WORKER_PROCESSES as u64 {
        b.decode(sid, 1, pn::CLASS_VISIBLE, 1);
    }
    b.dispatch();
    assert_eq!(b.broker.workers_alive(), MAX_WORKER_PROCESSES);
    // Every worker busy: the ninth client's job waits, nobody is ended for it.
    b.decode(MAX_WORKER_PROCESSES as u64 + 1, 1, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    assert_eq!(b.broker.queued(), 1);
    assert!(b.sys.killed.is_empty());
    // Two finish; the one idle longest gives its place.
    let (first, second) = (b.sys.grants[2], b.sys.grants[5]);
    b.finish(first, pn::STATUS_OK);
    b.finish(second, pn::STATUS_OK);
    b.dispatch();
    assert_eq!(b.sys.killed, [first.worker]);
    assert_eq!(b.broker.queued(), 0);
    assert_eq!(b.broker.workers_alive(), MAX_WORKER_PROCESSES);
    // Pressure: every idle worker goes, the busy ones stay.
    assert_eq!(b.broker.release_idle_workers(&mut b.sys), 1);
    assert_eq!(b.broker.workers_alive(), MAX_WORKER_PROCESSES - 1);
}

#[test]
fn an_event_is_owed_while_the_clients_queue_is_full_and_a_dead_client_is_closed() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    b.sys.full.push(one);
    for job in 0..3 {
        b.submit(1, job, pn::CLASS_VISIBLE, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    }
    b.dispatch();
    assert_eq!(b.answers(one), []);
    assert!(b.sys.armed.contains(&one));
    // Room again: everything owed arrives, in order.
    b.sys.full.clear();
    b.broker.flush(&mut b.sys);
    assert_eq!(b.answers(one), [(0, 0), (1, 0), (2, 0)]);
    // The client dies with a job running and one waiting: its worker is ended, its objects
    // and its endpoint released, nobody is answered.
    let running = b.decode(1, 10, pn::CLASS_VISIBLE, 1);
    let waiting = b.decode(1, 11, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    b.sys.dead.push(one);
    b.submit(1, 12, pn::CLASS_VISIBLE, 200, &[]);
    assert_eq!(b.sys.killed, [0]);
    for cap in [running, waiting, one] {
        assert!(b.sys.closed.contains(&cap), "capability {cap} released");
    }
    assert_eq!(b.broker.queued(), 0);
    assert_eq!(b.broker.workers_alive(), 0);
}

#[test]
fn requests_are_refused_by_name() {
    let mut b = Bench::new();
    // Before OPEN: dropped with what it moved.
    let early = b.decode(1, 1, pn::CLASS_VISIBLE, 1);
    assert!(b.sys.closed.contains(&early));
    assert_eq!(b.broker.stats.dropped, 1);
    let one = b.open(1);
    assert_eq!(b.sys.events[0].1.op, pn::OP_OPEN);
    assert_eq!(b.sys.events[0].1.a, MAX_QUEUED_PER_CLIENT as u32);
    // A kind that does not exist, a class that does not exist, a version 1 frame.
    b.submit(1, 1, pn::CLASS_VISIBLE, 200, &[]);
    b.submit(1, 2, 9, pn::JOB_MAP_MIX_U32, &[]);
    b.broker.request(&mut b.sys, 1, &[pn::MAGIC0, pn::MAGIC1, 1, 1, 1, 0, 0, 0, 0], None);
    // The remote backend, by name.
    let object = b.cap();
    let mut remote = Submit::new(3, pn::CLASS_VISIBLE, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    remote.backend = pn::BACKEND_REMOTE;
    let (frame, len) = remote.encode(b.session);
    b.broker.request(&mut b.sys, 1, &frame[..len], Some(object));
    // The worker's own proof and the crash: the harness alone.
    b.submit(1, 4, pn::CLASS_VISIBLE, pn::JOB_WORKER_PROBE, &pn::WORKER_PROBE_REACH.to_le_bytes());
    assert_eq!(
        b.broker.request(&mut b.sys, 1, &pn::encode_bare(pn::OP_SELFTEST_CRASH), None),
        Verdict::Handled
    );
    assert_eq!(
        b.answers(one),
        [
            (1, pn::STATUS_BAD_KIND),
            (2, pn::STATUS_MALFORMED),
            (3, pn::STATUS_BACKEND_UNBUILT),
            (4, pn::STATUS_DENIED)
        ]
    );
    let other: Vec<(u8, u32)> = b
        .sys
        .events
        .iter()
        .filter(|(_, e)| e.op != pn::OP_SUBMIT && e.op != pn::OP_OPEN)
        .map(|(_, e)| (e.op, e.status))
        .collect();
    assert_eq!(other, [(0, pn::STATUS_MALFORMED), (pn::OP_SELFTEST_CRASH, pn::STATUS_DENIED)]);
    b.open(HARNESS);
    assert_eq!(
        b.broker.request(&mut b.sys, HARNESS, &pn::encode_bare(pn::OP_SELFTEST_CRASH), None),
        Verdict::Crash
    );
    // Without the worker image an untrusted job is unavailable — and never run inline.
    b.sys.no_image = true;
    b.source(1, 1);
    b.decode(1, 5, pn::CLASS_VISIBLE, 1);
    assert_eq!(b.answers(one).last(), Some(&(5, pn::STATUS_UNAVAILABLE)));
    assert!(b.sys.trusted.is_empty() && b.sys.spawned.is_empty());
}

#[test]
fn sessions_and_sources_are_bounded() {
    let mut b = Bench::new();
    let mut endpoints = Vec::new();
    for sid in 1..=MAX_CLIENTS as u64 {
        endpoints.push(b.open(sid));
    }
    // Every session has a job waiting: nobody can make room, the newcomer hears BUSY.
    for sid in 1..=MAX_CLIENTS as u64 {
        b.submit(sid, 1, pn::CLASS_BACKGROUND, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    }
    let refused = b.open(99);
    assert!(b.sys.events.iter().any(|(to, e)| *to == refused && e.status == pn::STATUS_BUSY));
    assert!(b.sys.closed.contains(&refused));
    // Idle sessions: the one heard of least recently is told and makes room.
    b.dispatch();
    b.open(99);
    assert!(b.sys.events.iter().any(|(to, e)| *to == endpoints[0] && e.op == pn::OP_CLOSE));
    assert!(b.sys.closed.contains(&endpoints[0]));
    // A process opening its session again replaces it: the old endpoint is released.
    let first = b.sys.events.iter().rev().find(|(_, e)| e.op == pn::OP_OPEN).map(|(to, _)| *to);
    let again = b.open(99);
    assert!(!b.sys.closed.contains(&again));
    assert!(first.is_some_and(|first| b.sys.closed.contains(&first)));
    // Sources: eight a session; a ninth is refused, a number registered again replaces.
    let mut sources = Vec::new();
    for number in 1..=8 {
        sources.push(b.source(99, number));
    }
    let ninth = b.source(99, 9);
    assert!(b.sys.closed.contains(&ninth));
    assert!(b.sys.events.iter().any(|(_, e)| e.op == pn::OP_SOURCE && e.status == pn::STATUS_BUSY));
    b.source(99, 3);
    assert!(b.sys.closed.contains(&sources[2]));
    // An input somebody can still write is no source.
    let writable = b.next_cap + 1;
    b.sys.unsealable.push(writable);
    assert_eq!(b.source(99, 5), writable);
    assert!(b.sys.closed.contains(&writable));
    assert!(b
        .sys
        .events
        .iter()
        .any(|(_, e)| e.op == pn::OP_SOURCE && e.status == pn::STATUS_DENIED));
    b.numbered(99, pn::OP_SOURCE_DROP, 4);
    assert!(b.sys.closed.contains(&sources[3]));
    // CLOSE releases the rest.
    b.broker.request(&mut b.sys, 99, &pn::encode_plain(b.session, pn::OP_CLOSE), None);
    for (i, source) in sources.iter().enumerate() {
        assert!(b.sys.closed.contains(source), "source {} released", i + 1);
    }
}

#[test]
fn the_job_line_counts_a_window() {
    let mut b = Bench::new();
    b.open(1);
    for round in 0..3u32 {
        for job in 0..MAX_QUEUED_PER_CLIENT as u32 {
            b.submit(
                1,
                round * 100 + job,
                pn::CLASS_NEAR,
                pn::JOB_MAP_MIX_U32,
                &16u32.to_le_bytes(),
            );
        }
        b.sys.now += 2_000_000_000;
        b.dispatch();
    }
    assert_eq!(b.sys.lines.len(), 1);
    assert!(
        b.sys.lines[0].starts_with("pinched: jobs n=64 class=0/64/0 queue_us="),
        "{}",
        b.sys.lines[0]
    );
    assert!(b.sys.lines[0].ends_with("cancelled=0 lost=0 workers=0"), "{}", b.sys.lines[0]);
}

/// Two processes of one app carry one kernel id (board, 2026-12-07: the second instance's
/// `OPEN` ended the first's session, its worker and its sources). Each holds its own session,
/// named by its number; neither's requests reach the other's jobs.
#[test]
fn two_processes_of_one_app_each_hold_their_session() {
    const APP: u64 = 0xd398;
    let mut b = Bench::new();
    let first = b.open(APP);
    b.source(APP, 1);
    let held = b.decode(APP, 1, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    // The second process opens, registers a source of the same number and submits a job of
    // the same number: nothing of the first is touched.
    b.session = 2;
    let second = b.open(APP);
    assert!(!b.sys.closed.contains(&first), "the first session's endpoint lives");
    assert!(!b.sys.closed.contains(&held), "its running job's object too");
    assert_eq!(b.broker.workers_alive(), 1, "and its worker");
    let opened: Vec<(u32, u32)> = b
        .sys
        .events
        .iter()
        .filter(|(_, e)| e.op == pn::OP_OPEN && e.status == pn::STATUS_OK)
        .map(|(to, e)| (*to, e.job))
        .collect();
    assert_eq!(opened, [(first, 1), (second, 2)], "each OPEN answers its session's number");
    b.source(APP, 1);
    b.decode(APP, 1, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    assert_eq!(b.broker.workers_alive(), 2, "a worker process per session");
    // The second's cancel of job 1 is its own job 1: the first's keeps running.
    b.numbered(APP, pn::OP_CANCEL, 1);
    assert_eq!(b.sys.cancels.len(), 1);
    assert!(!b.sys.cancels.contains(&held));
    // Each is answered on its own endpoint.
    for grant in b.sys.grants.clone() {
        b.finish(grant, pn::STATUS_OK);
    }
    assert_eq!(b.answers(first).len(), 1);
    assert_eq!(b.answers(second).len(), 1);
}

#[test]
fn test_reject_a_session_number_of_another_client() {
    let mut b = Bench::new();
    let one = b.open(1);
    b.source(1, 1);
    let running = b.decode(1, 5, pn::CLASS_VISIBLE, 1);
    b.dispatch();
    // Client 2 has no session 1: naming client 1's number reaches nothing of client 1's.
    let dropped = b.broker.stats.dropped;
    b.numbered(2, pn::OP_CANCEL, 5);
    b.numbered(2, pn::OP_SOURCE_DROP, 1);
    let stolen = b.decode(2, 6, pn::CLASS_VISIBLE, 1);
    b.broker.request(&mut b.sys, 2, &pn::encode_plain(1, pn::OP_CLOSE), None);
    assert!(b.sys.cancels.is_empty() && !b.sys.closed.contains(&running));
    assert!(b.sys.closed.contains(&stolen), "what it moved is released");
    assert_eq!(b.broker.stats.dropped, dropped + 4);
    assert!(!b.sys.closed.contains(&one), "client 1's session lives");
    // Session 0 is no session, for anybody — an OPEN of it too.
    b.session = 0;
    let none = b.open(1);
    assert!(b.sys.closed.contains(&none));
    assert!(!b.sys.events.iter().any(|(to, _)| *to == none));
}

/// A client's processes share its bound of sessions: one more makes the client's own
/// longest-idle session give way — never another client's — and is refused while all work.
#[test]
fn test_reject_sessions_of_one_client_over_its_bound() {
    use pinched::dispatch::MAX_SESSIONS_PER_CLIENT;
    let mut b = Bench::new();
    let other = b.open(7);
    let mut own = Vec::new();
    for session in 1..=MAX_SESSIONS_PER_CLIENT as u32 {
        b.session = session;
        own.push(b.open(1));
        b.submit(1, 1, pn::CLASS_BACKGROUND, pn::JOB_MAP_MIX_U32, &16u32.to_le_bytes());
    }
    // Every session of the client has a job waiting: the newcomer hears BUSY, although the
    // table has room and another client's session is idle.
    b.session = 100;
    let refused = b.open(1);
    assert!(b.sys.events.iter().any(|(to, e)| *to == refused && e.status == pn::STATUS_BUSY));
    assert!(b.sys.closed.contains(&refused) && !b.sys.closed.contains(&other));
    // Idle: the client's own session heard of least recently is told and gives way.
    b.dispatch();
    let admitted = b.open(1);
    assert!(b.sys.events.iter().any(|(to, e)| *to == own[0] && e.op == pn::OP_CLOSE));
    assert!(b.sys.closed.contains(&own[0]) && !b.sys.closed.contains(&other));
    assert!(b
        .sys
        .events
        .iter()
        .any(|(to, e)| *to == admitted && e.op == pn::OP_OPEN && e.status == pn::STATUS_OK));
}
