// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the broker's queue, its cancel, its worker processes and its steady heap, proven
//! on the running system (RFC-0122 §3–§6, ADR-0074). The worker's own proof jobs
//! (`JOB_WORKER_PROBE`, which the broker takes from the harness alone) make each proof
//! deterministic without a clock: one job that runs until it is cancelled holds the
//! session's worker while others queue, the broker's counters answer as a barrier once it
//! has read them all, and the cancel then lets the queue run — in the order of the classes,
//! whatever the order they were sent in.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched queue ok` / `pinched cancel ok` /
//!   `pinched isolation ok` / `pinched heap steady ok`

use pinched::protocol as pn;

use super::pinched_session::{Object, Session};
use crate::markers::{emit_bytes, emit_line, emit_u64};

/// Jobs between the two heap readings.
const STEADY_JOBS: u32 = 10_000;

fn detail(what: &str, value: u64) {
    emit_bytes(b"pinched-probe: ");
    emit_bytes(what.as_bytes());
    emit_bytes(b"=");
    emit_u64(value);
    emit_line("");
}

/// One of the worker's proofs, to its event.
fn probe(session: &Session, what: u32, object: &Object) -> Option<pn::Event> {
    session.run(pn::CLASS_VISIBLE, pn::JOB_WORKER_PROBE, &what.to_le_bytes(), object.0)
}

/// Which process the session's worker is.
fn who(session: &Session, object: &Object) -> Option<u32> {
    probe(session, pn::WORKER_PROBE_WHO, object).filter(|e| e.status == pn::STATUS_OK).map(|e| e.a)
}

pub(crate) fn proofs(session: &Session) {
    let verdict = |ok: bool, pass: &'static str, fail: &'static str| {
        emit_line(if ok { pass } else { fail });
    };
    verdict(
        queue_and_cancel(session).is_some(),
        crate::markers::M_SELFTEST_PINCHED_QUEUE_OK,
        crate::markers::M_SELFTEST_PINCHED_QUEUE_FAIL,
    );
    verdict(
        isolation(session).is_some(),
        crate::markers::M_SELFTEST_PINCHED_ISOLATION_OK,
        crate::markers::M_SELFTEST_PINCHED_ISOLATION_FAIL,
    );
    verdict(
        heap_steady(session).is_some(),
        crate::markers::M_SELFTEST_PINCHED_HEAP_STEADY_OK,
        crate::markers::M_SELFTEST_PINCHED_HEAP_STEADY_FAIL,
    );
}

/// Class order, and both cancels: of a job that waits (answered at once, it never ran) and
/// of the one that runs (it stops at its next chunk and its worker lives on).
fn queue_and_cancel(session: &Session) -> Option<()> {
    let objects = [(); 6].map(|()| Object::new(pn::HDR_LEN));
    let [Some(holder), Some(background), Some(near), Some(visible), Some(dropped), Some(after)] =
        objects
    else {
        return None;
    };
    let chunks = pn::WORKER_PROBE_CHUNKS.to_le_bytes();
    let whoami = pn::WORKER_PROBE_WHO.to_le_bytes();
    let before = who(session, &after)?;

    // The holder runs until cancelled; everything after it waits for this session's worker.
    let held = session.submit(pn::CLASS_VISIBLE, pn::JOB_WORKER_PROBE, &chunks, holder.0)?;
    // Sent lowest class first: the order they run in is the classes', not this one.
    let b = session.submit(pn::CLASS_BACKGROUND, pn::JOB_WORKER_PROBE, &whoami, background.0)?;
    let d = session.submit(pn::CLASS_VISIBLE, pn::JOB_WORKER_PROBE, &whoami, dropped.0)?;
    let n = session.submit(pn::CLASS_NEAR, pn::JOB_WORKER_PROBE, &whoami, near.0)?;
    let v = session.submit(pn::CLASS_VISIBLE, pn::JOB_WORKER_PROBE, &whoami, visible.0)?;

    // A waiting job's cancel is answered at once — before the holder ends — and it never ran.
    session.numbered(pn::OP_CANCEL, d).then_some(())?;
    let cancelled = session.answer(d)?;
    let waiting_ok = cancelled.status == pn::STATUS_CANCELLED && cancelled.run_us == 0;
    // The barrier: the broker has read all five, and three wait.
    session.stats()?;

    session.numbered(pn::OP_CANCEL, held).then_some(())?;
    let stopped = session.answer(held)?;
    let running_ok = stopped.status == pn::STATUS_CANCELLED;
    // The queue runs in class order, each job having waited behind the holder.
    let order = [session.event()?, session.event()?, session.event()?];
    let ordered = order.iter().map(|e| e.job).eq([v, n, b])
        && order.iter().all(|e| e.status == pn::STATUS_OK && e.queue_us > 0);
    // The worker that was cancelled is the worker that ran them: a cancel ends a job, not
    // a process.
    let same = order.iter().all(|e| e.a == before);
    if !ordered {
        for event in &order {
            detail("queue ran job", u64::from(event.job));
        }
    }
    emit_line(if waiting_ok && running_ok && same {
        crate::markers::M_SELFTEST_PINCHED_CANCEL_OK
    } else {
        detail("cancel waiting status", u64::from(cancelled.status));
        detail("cancel running status", u64::from(stopped.status));
        crate::markers::M_SELFTEST_PINCHED_CANCEL_FAIL
    });
    ordered.then_some(())
}

/// A worker reaches nothing; its death and its silence cost its client one job each and
/// nobody else anything.
fn isolation(session: &Session) -> Option<()> {
    let object = Object::new(pn::HDR_LEN)?;
    // Nothing in its table answers a send or a receive but the done endpoint.
    let reach = probe(session, pn::WORKER_PROBE_REACH, &object)?;
    if reach.status != pn::STATUS_OK || reach.a != 0 {
        detail("worker reaches endpoints", u64::from(reach.a));
        return None;
    }
    let first = who(session, &object)?;
    // It dies in a job: that job is lost, the next one runs in a new process.
    let died = probe(session, pn::WORKER_PROBE_DIE, &object)?;
    if (died.status, died.a) != (pn::STATUS_WORKER_LOST, pn::LOST_EXITED) {
        detail("worker death status", u64::from(died.status));
        return None;
    }
    let second = who(session, &object)?;
    // It never answers: the broker's clock ends it, and the next job runs.
    let hung = probe(session, pn::WORKER_PROBE_HANG, &object)?;
    if (hung.status, hung.a) != (pn::STATUS_WORKER_LOST, pn::LOST_DEADLINE) {
        detail("worker hang status", u64::from(hung.status));
        return None;
    }
    let third = who(session, &object)?;
    // The broker served throughout: a trusted job still computes.
    let alive =
        session.run(pn::CLASS_VISIBLE, pn::JOB_MAP_MIX_U32, &1u32.to_le_bytes(), object.0)?;
    let distinct = first != second && second != third && first != third;
    if !distinct {
        detail("worker pid after its death", u64::from(second));
    }
    (distinct && alive.status == pn::STATUS_OK).then_some(())
}

/// The broker's heap after `STEADY_JOBS` more jobs is the heap before them: it allocates
/// nothing per job, in either tier.
fn heap_steady(session: &Session) -> Option<()> {
    let object = Object::new(pn::DATA_OFFSET + 64)?;
    let one = |i: u32| {
        // Every tenth job runs in the worker; the others on the broker's pool.
        let event = if i % 10 == 0 {
            probe(session, pn::WORKER_PROBE_WHO, &object)
        } else {
            session.run(pn::CLASS_NEAR, pn::JOB_MAP_MIX_U32, &8u32.to_le_bytes(), object.0)
        };
        event.filter(|e| e.status == pn::STATUS_OK).map(|_| ())
    };
    // Whatever is allocated once (the line's buffer, the worker) is allocated by now.
    for i in 0..20 {
        one(i)?;
    }
    let before = session.stats()?;
    for i in 0..STEADY_JOBS {
        one(i)?;
    }
    let after = session.stats()?;
    let answered = after.job.wrapping_sub(before.job);
    detail("heap steady jobs", u64::from(answered));
    if after.a != before.a || answered != STEADY_JOBS {
        detail("heap before", u64::from(before.a));
        detail("heap after", u64::from(after.a));
        return None;
    }
    Some(())
}
