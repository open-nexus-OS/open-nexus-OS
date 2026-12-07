// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the compute broker itself (RFC-0122) — its sessions, its queue and what it
//! answers, with every effect behind [`Sys`]. A client is a kernel-attributed id; it names
//! only its own jobs and sources, because every lookup starts at a session of its own id.
//! An id holds a session per process (two instances of an app share the id; each names its
//! session by a number of its choosing), bounded — one more makes its longest-idle give way. Every
//! table is an array and every list is allocated once at its bound: a request beyond a
//! bound is answered `STATUS_BUSY` at once, and a job allocates nothing in the broker. An
//! answer is the job's header, then the object's release, then the event — owed, never
//! waited for, when the client's queue is full.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/contract.rs (`test_reject_queue_over_bound`,
//!   `test_reject_job_number_in_flight`, `test_reject_cancel_of_another_clients_job`,
//!   `test_reject_remote_backend_until_built`, `test_reject_cross_client_object`,
//!   `test_reject_worker_ipc`, `test_reject_a_session_number_of_another_client`,
//!   `two_processes_of_one_app_each_hold_their_session`)
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

mod sched;
pub mod stats;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::backend::Backend;
use crate::protocol::{self as pn, Event, Header, Submit, Trust};
use crate::sys::{Sent, Sys, WorkerIds};
use stats::{Stats, Times};

/// Sessions open at once.
pub const MAX_CLIENTS: usize = 16;
/// Sessions one kernel id holds at once — its processes', one each.
pub const MAX_SESSIONS_PER_CLIENT: usize = 4;
/// Jobs waiting, of all clients.
pub const MAX_QUEUED: usize = 64;
/// Jobs waiting, of one client.
pub const MAX_QUEUED_PER_CLIENT: usize = 32;
/// Worker processes alive.
pub const MAX_WORKER_PROCESSES: usize = 8;
/// Input objects one client keeps registered.
pub const MAX_SOURCES: usize = 8;
/// Events owed to one client whose queue is full: one per job it may have waiting or
/// running, and room for the refusals around them.
pub const MAX_OWED_EVENTS: usize = MAX_QUEUED_PER_CLIENT + 16;
/// The longest an untrusted job may run before its worker is ended.
pub const JOB_DEADLINE_NS: u64 = 30_000_000_000;
/// The same for the worker's own proofs: the one that never answers is waited for this long.
pub const PROBE_DEADLINE_NS: u64 = 2_000_000_000;

/// The deadline of a job of `kind`, from its start.
#[must_use]
pub const fn deadline_ns(kind: u8) -> u64 {
    if kind == pn::JOB_WORKER_PROBE {
        PROBE_DEADLINE_NS
    } else {
        JOB_DEADLINE_NS
    }
}

/// What the caller of [`Broker::request`] still has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Handled,
    /// The proof harness asked the broker to exit non-zero.
    Crash,
}

#[derive(Clone, Copy)]
struct Source {
    number: u32,
    object: u32,
    len: u32,
    serial: u32,
}

struct Client {
    sid: u64,
    /// The number its process chose: tells the sessions of one `sid` apart.
    session: u32,
    /// SEND to the endpoint its events arrive on.
    events: u32,
    sources: [Option<Source>; MAX_SOURCES],
    owed: VecDeque<Event>,
    /// Its worker process's table slot.
    worker: Option<u8>,
    last_ns: u64,
}

#[derive(Clone, Copy)]
struct Job {
    client: u8,
    submit: Submit,
    object: u32,
    received_ns: u64,
}

#[derive(Clone, Copy)]
struct Running {
    job: Job,
    seq: u32,
    started_ns: u64,
}

impl Running {
    fn deadline(&self) -> u64 {
        self.started_ns.saturating_add(deadline_ns(self.job.submit.kind))
    }
}

struct Worker {
    client: u8,
    ids: WorkerIds,
    running: Option<Running>,
    last_ns: u64,
    seq: u32,
    /// When the broker set out to make it: its first answer says what a start costs.
    made_ns: u64,
}

/// The broker.
pub struct Broker {
    /// Kernel ids that may ask for the crash and submit the worker's own proofs.
    harness: [u64; 2],
    clients: [Option<Client>; MAX_CLIENTS],
    queue: Vec<Job>,
    workers: [Option<Worker>; MAX_WORKER_PROCESSES],
    /// Per class: the client served last (the next pick starts after it).
    served: [u8; pn::CLASSES],
    source_serial: u32,
    pub stats: Stats,
}

fn micros(ns: u64) -> u32 {
    u32::try_from(ns / 1000).unwrap_or(u32::MAX)
}

impl Broker {
    /// A broker without a session. `harness`: the proof harness's kernel ids.
    #[must_use]
    pub fn new(harness: [u64; 2]) -> Self {
        Self {
            harness,
            clients: [const { None }; MAX_CLIENTS],
            queue: Vec::with_capacity(MAX_QUEUED),
            workers: [const { None }; MAX_WORKER_PROCESSES],
            served: [0; pn::CLASSES],
            source_serial: 0,
            stats: Stats::new(),
        }
    }

    /// The session `session` of the client `sid`: the number selects among the sessions the
    /// kernel's id owns, so a number of another client's session finds nothing.
    fn client_of(&self, sid: u64, session: u32) -> Option<usize> {
        self.clients
            .iter()
            .position(|c| c.as_ref().is_some_and(|c| c.sid == sid && c.session == session))
    }

    /// Worker processes alive.
    #[must_use]
    pub fn workers_alive(&self) -> usize {
        self.workers.iter().flatten().count()
    }

    /// Jobs waiting.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// One request of the client `sid`, with the capability it moved (if any).
    pub fn request<S: Sys>(
        &mut self,
        sys: &mut S,
        sid: u64,
        frame: &[u8],
        cap: Option<u32>,
    ) -> Verdict {
        let op = pn::op_of(frame);
        if op == Some(pn::OP_SELFTEST_CRASH) && frame.len() == pn::HEAD_LEN {
            if self.harness.contains(&sid) {
                return Verdict::Crash;
            }
            if let Some(cap) = cap {
                sys.close(cap);
            }
            self.crash_denied(sys, sid);
            return Verdict::Handled;
        }
        let session = pn::session_of(frame);
        if op == Some(pn::OP_OPEN) && frame.len() == pn::BODY_AT {
            self.open(sys, sid, session, cap);
            return Verdict::Handled;
        }
        let Some(ix) = session.and_then(|session| self.client_of(sid, session)) else {
            // Nobody to answer: a request before OPEN, or of a session that is not the
            // sender's, is dropped with what it moved.
            if let Some(cap) = cap {
                sys.close(cap);
            }
            self.stats.dropped += 1;
            return Verdict::Handled;
        };
        let now = sys.now_ns();
        if let Some(client) = self.clients[ix].as_mut() {
            client.last_ns = now;
        }
        match op {
            Some(pn::OP_SUBMIT) => self.submit(sys, ix, frame, cap, now),
            Some(pn::OP_SOURCE) => self.source(sys, ix, frame, cap),
            _ => {
                if let Some(cap) = cap {
                    sys.close(cap);
                }
                self.bare(sys, ix, op, frame);
            }
        }
        Verdict::Handled
    }

    /// The requests that move nothing.
    fn bare<S: Sys>(&mut self, sys: &mut S, ix: usize, op: Option<u8>, frame: &[u8]) {
        match (op, pn::decode_numbered(frame)) {
            (Some(pn::OP_CANCEL), Some(job)) => self.cancel(sys, ix, job),
            (Some(pn::OP_SOURCE_DROP), Some(number)) => {
                if let Some(client) = self.clients[ix].as_mut() {
                    for slot in &mut client.sources {
                        if slot.is_some_and(|s| s.number == number) {
                            if let Some(source) = slot.take() {
                                sys.close(source.object);
                            }
                        }
                    }
                }
            }
            (Some(pn::OP_CLOSE), None) if frame.len() == pn::BODY_AT => self.close_client(sys, ix),
            (Some(pn::OP_STATS), None) if frame.len() == pn::BODY_AT => {
                let event = Event {
                    op: pn::OP_STATS,
                    job: self.stats.answered,
                    status: pn::STATUS_OK,
                    a: sys.heap_bytes(),
                    b: self.workers_alive() as u32,
                    queue_us: self.stats.dropped,
                    run_us: 0,
                };
                self.owe(sys, ix, event);
            }
            (op, _) => self.refuse(sys, ix, op.unwrap_or(0), 0, pn::STATUS_MALFORMED),
        }
    }

    /// The crash asked for by somebody who is not the harness: said, and refused on every
    /// session the sender holds (the request names none). A sender without a session hears
    /// nothing.
    fn crash_denied<S: Sys>(&mut self, sys: &mut S, sid: u64) {
        let of_sid = |c: &Option<Client>| c.as_ref().is_some_and(|c| c.sid == sid);
        if !self.clients.iter().any(of_sid) {
            self.stats.dropped += 1;
            return;
        }
        sys.line(format_args!("pinched: crash denied (foreign sender)"));
        for ix in 0..MAX_CLIENTS {
            if of_sid(&self.clients[ix]) {
                self.refuse(sys, ix, pn::OP_SELFTEST_CRASH, 0, pn::STATUS_DENIED);
            }
        }
    }

    /// An event that refuses a request.
    fn refuse<S: Sys>(&mut self, sys: &mut S, ix: usize, op: u8, number: u32, status: u32) {
        self.owe(sys, ix, Event { op, job: number, status, ..Event::default() });
    }

    fn open<S: Sys>(&mut self, sys: &mut S, sid: u64, session: Option<u32>, cap: Option<u32>) {
        let Some(events) = cap else {
            self.stats.dropped += 1;
            return;
        };
        // A client without a kernel-attributed name has no session: its jobs could not be
        // told from another nameless process's. Neither has a frame that names none.
        let Some(session) = session.filter(|_| sid != 0) else {
            sys.close(events);
            self.stats.dropped += 1;
            return;
        };
        // A process opening its session again replaces it.
        if let Some(old) = self.client_of(sid, session) {
            self.close_client(sys, old);
        }
        // Room: a free slot, unless the client holds its bound of sessions — then, and when
        // the table is full, the longest idle session (the client's own at its bound) gives
        // way. It is told, and opens again when it has work.
        let own = self.clients.iter().flatten().filter(|c| c.sid == sid).count();
        let free = self.clients.iter().position(Option::is_none);
        let slot = match free.filter(|_| own < MAX_SESSIONS_PER_CLIENT) {
            Some(slot) => Some(slot),
            None => {
                let idle = self.idle_client((own >= MAX_SESSIONS_PER_CLIENT).then_some(sid));
                if let Some(client) = idle.and_then(|idle| self.clients[idle].as_ref()) {
                    let gone = Event { op: pn::OP_CLOSE, job: client.session, ..Event::default() };
                    let _ = sys.send_event(client.events, &gone);
                }
                idle.inspect(|&idle| self.close_client(sys, idle))
            }
        };
        let Some(slot) = slot else {
            let busy = Event {
                op: pn::OP_OPEN,
                job: session,
                status: pn::STATUS_BUSY,
                ..Event::default()
            };
            let _ = sys.send_event(events, &busy);
            sys.close(events);
            return;
        };
        self.clients[slot] = Some(Client {
            sid,
            session,
            events,
            sources: [None; MAX_SOURCES],
            owed: VecDeque::with_capacity(MAX_OWED_EVENTS),
            worker: None,
            last_ns: sys.now_ns(),
        });
        let opened = Event {
            op: pn::OP_OPEN,
            job: session,
            status: pn::STATUS_OK,
            a: MAX_QUEUED_PER_CLIENT as u32,
            b: MAX_SOURCES as u32,
            ..Event::default()
        };
        self.owe(sys, slot, opened);
    }

    /// The session without a job waiting or running that was heard of least recently — of
    /// the client `of` alone, when one is named.
    fn idle_client(&self, of: Option<u64>) -> Option<usize> {
        let busy = |ix: usize| {
            self.queue.iter().any(|j| usize::from(j.client) == ix)
                || self
                    .workers
                    .iter()
                    .flatten()
                    .any(|w| usize::from(w.client) == ix && w.running.is_some())
        };
        (0..MAX_CLIENTS)
            .filter(|&ix| {
                self.clients[ix].as_ref().is_some_and(|c| of.is_none_or(|sid| c.sid == sid))
                    && !busy(ix)
            })
            .min_by_key(|&ix| self.clients[ix].as_ref().map_or(0, |c| c.last_ns))
    }

    fn source<S: Sys>(&mut self, sys: &mut S, ix: usize, frame: &[u8], cap: Option<u32>) {
        let parsed = pn::decode_source(frame);
        let (Some((number, len)), Some(object)) = (parsed, cap) else {
            if let Some(cap) = cap {
                sys.close(cap);
            }
            return self.refuse(
                sys,
                ix,
                pn::OP_SOURCE,
                parsed.map_or(0, |p| p.0),
                pn::STATUS_MALFORMED,
            );
        };
        let status = if number == 0 || len == 0 {
            pn::STATUS_MALFORMED
        } else if len as usize > pn::MAX_SOURCE_BYTES {
            pn::STATUS_OVERSIZED
        } else if !sys.seal(object) {
            // An input somebody can still write is not parsed.
            pn::STATUS_DENIED
        } else {
            pn::STATUS_OK
        };
        let Some(client) = self.clients[ix].as_mut().filter(|_| status == pn::STATUS_OK) else {
            sys.close(object);
            return self.refuse(sys, ix, pn::OP_SOURCE, number, status);
        };
        let slot = client
            .sources
            .iter()
            .position(|s| s.is_some_and(|s| s.number == number))
            .or_else(|| client.sources.iter().position(Option::is_none));
        let Some(slot) = slot else {
            sys.close(object);
            return self.refuse(sys, ix, pn::OP_SOURCE, number, pn::STATUS_BUSY);
        };
        if let Some(old) = client.sources[slot].take() {
            sys.close(old.object);
        }
        self.source_serial = self.source_serial.wrapping_add(1);
        client.sources[slot] = Some(Source { number, object, len, serial: self.source_serial });
    }

    fn submit<S: Sys>(&mut self, sys: &mut S, ix: usize, frame: &[u8], cap: Option<u32>, now: u64) {
        let Some(submit) = Submit::decode(frame) else {
            if let Some(cap) = cap {
                sys.close(cap);
            }
            let job = frame
                .get(pn::BODY_AT..pn::BODY_AT + 4)
                .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            return self.refuse(sys, ix, pn::OP_SUBMIT, job, pn::STATUS_MALFORMED);
        };
        let Some(object) = cap else {
            return self.refuse(sys, ix, pn::OP_SUBMIT, submit.job, pn::STATUS_MALFORMED);
        };
        let job = Job { client: ix as u8, submit, object, received_ns: now };
        let sid = self.clients[ix].as_ref().map_or(0, |c| c.sid);
        let status = if usize::from(submit.class) >= pn::CLASSES {
            pn::STATUS_MALFORMED
        } else if self.in_flight(ix, submit.job) {
            pn::STATUS_DUPLICATE
        } else {
            match (pn::trust_of(submit.kind), Backend::select(submit.backend)) {
                (None, _) => pn::STATUS_BAD_KIND,
                (_, Err(status)) => status,
                (Some(_), Ok(_))
                    if submit.kind == pn::JOB_WORKER_PROBE && !self.harness.contains(&sid) =>
                {
                    pn::STATUS_DENIED
                }
                (Some(Trust::Untrusted), Ok(_)) if !sys.has_worker_image() => {
                    pn::STATUS_UNAVAILABLE
                }
                (Some(_), Ok(_)) => pn::STATUS_OK,
            }
        };
        if status != pn::STATUS_OK {
            return self.answer(sys, job, Header::of(status), None, 0, true);
        }
        let own = self.queue.iter().filter(|j| usize::from(j.client) == ix).count();
        if self.queue.len() >= MAX_QUEUED || own >= MAX_QUEUED_PER_CLIENT {
            return self.answer(sys, job, Header::of(pn::STATUS_BUSY), None, 0, true);
        }
        self.queue.push(job);
    }

    /// Whether the client has a job of this number waiting or running.
    fn in_flight(&self, ix: usize, number: u32) -> bool {
        self.queue.iter().any(|j| usize::from(j.client) == ix && j.submit.job == number)
            || self.workers.iter().flatten().any(|w| {
                usize::from(w.client) == ix && w.running.is_some_and(|r| r.job.submit.job == number)
            })
    }

    /// A cancel reaches a job of the caller's own session and no other: the lookup is by the
    /// session's index, which came from the kernel's id of the sender.
    fn cancel<S: Sys>(&mut self, sys: &mut S, ix: usize, number: u32) {
        if let Some(at) =
            self.queue.iter().position(|j| usize::from(j.client) == ix && j.submit.job == number)
        {
            let job = self.queue.remove(at);
            self.stats.cancelled();
            return self.answer(sys, job, Header::of(pn::STATUS_CANCELLED), None, 0, true);
        }
        let running = self
            .workers
            .iter()
            .flatten()
            .filter(|w| usize::from(w.client) == ix)
            .find_map(|w| w.running.filter(|r| r.job.submit.job == number));
        if let Some(running) = running {
            // The worker reads the word between two chunks and answers for itself.
            sys.set_cancel(running.job.object);
        }
    }

    /// Answers a job: its header (unless its worker wrote it), its object's release, its
    /// event. `started_ns`: when it began to run, if it did.
    fn answer<S: Sys>(
        &mut self,
        sys: &mut S,
        job: Job,
        header: Header,
        started_ns: Option<u64>,
        run_us: u32,
        write: bool,
    ) {
        if write {
            sys.write_header(job.object, &header);
        }
        sys.close(job.object);
        let now = sys.now_ns();
        let total = micros(now.saturating_sub(job.received_ns));
        let queue_us =
            started_ns.map_or(0, |s| micros(s.saturating_sub(job.received_ns))).min(total);
        let run_us = run_us.min(total - queue_us);
        let event = Event {
            op: pn::OP_SUBMIT,
            job: job.submit.job,
            status: header.status,
            a: header.a,
            b: header.b,
            queue_us,
            run_us,
        };
        let times = Times { queue_us, run_us, overhead_us: total - queue_us - run_us };
        let workers = self.workers_alive();
        if started_ns.is_some() || header.status == pn::STATUS_CANCELLED {
            self.stats.answered(sys, job.submit.class, times, workers, now);
        } else {
            self.stats.answered = self.stats.answered.wrapping_add(1);
        }
        self.owe(sys, usize::from(job.client), event);
    }

    /// Queues an event for a client and sends what its endpoint takes.
    fn owe<S: Sys>(&mut self, sys: &mut S, ix: usize, event: Event) {
        let Some(client) = self.clients[ix].as_mut() else { return };
        if client.owed.len() >= MAX_OWED_EVENTS {
            self.stats.dropped += 1;
        } else {
            client.owed.push_back(event);
        }
        self.flush_client(sys, ix);
    }

    fn flush_client<S: Sys>(&mut self, sys: &mut S, ix: usize) {
        loop {
            let Some(client) = self.clients[ix].as_mut() else { return };
            let Some(event) = client.owed.front() else { return };
            match sys.send_event(client.events, event) {
                Sent::Delivered => {
                    client.owed.pop_front();
                }
                Sent::Full => return sys.arm_writable(client.events),
                Sent::Dead => return self.close_client(sys, ix),
            }
        }
    }

    /// Sends every owed event its client's endpoint takes now (a queue reported room).
    pub fn flush<S: Sys>(&mut self, sys: &mut S) {
        for ix in 0..MAX_CLIENTS {
            self.flush_client(sys, ix);
        }
    }

    /// Ends a session: its waiting jobs are dropped unanswered, its sources and its event
    /// endpoint released, its worker ended with whatever it ran.
    fn close_client<S: Sys>(&mut self, sys: &mut S, ix: usize) {
        let Some(client) = self.clients[ix].take() else { return };
        self.queue.retain(|job| {
            let own = usize::from(job.client) == ix;
            if own {
                sys.close(job.object);
            }
            !own
        });
        if let Some(worker) = client.worker {
            self.end_worker(sys, usize::from(worker), None);
        }
        for source in client.sources.iter().flatten() {
            sys.close(source.object);
        }
        sys.close(client.events);
        self.rearm(sys);
    }
}
