// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the bench the broker's contract is tested on — a `Sys` that records every effect
//! the deciding half asks for (grants, kills, events, closes) and lets a test decide what the
//! system answers, and a `Bench` that speaks the wire to a broker over it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: used by tests/contract.rs

use pinched::dispatch::Broker;
use pinched::protocol::{self as pn, Event, Header, Submit, WorkerJob};
use pinched::sys::{Sent, Sys, WorkerIds};

pub const HARNESS: u64 = 0xAAAA;
/// The kernel id of the worker in table slot `index`, as the recorder names it.
pub fn worker_sid(index: usize) -> u64 {
    0x5000 + index as u64
}

/// A grant the broker made to a worker process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub worker: usize,
    pub seq: u32,
    pub object: u32,
    pub source: Option<u32>,
}

/// The system as a record of what the broker did to it.
#[derive(Default)]
pub struct Recorder {
    pub now: u64,
    pub closed: Vec<u32>,
    pub headers: Vec<(u32, Header)>,
    /// Objects whose header a worker finished.
    pub done_by_worker: Vec<u32>,
    pub cancels: Vec<u32>,
    /// Input objects that still have a writer.
    pub unsealable: Vec<u32>,
    pub events: Vec<(u32, Event)>,
    /// Event endpoints that take nothing now / are gone.
    pub full: Vec<u32>,
    pub dead: Vec<u32>,
    pub armed: Vec<u32>,
    pub trusted: Vec<u8>,
    pub no_image: bool,
    pub spawned: Vec<usize>,
    pub next_pid: u32,
    pub grants: Vec<Grant>,
    /// Workers whose table refuses the next grant.
    pub refuse_grant: Vec<usize>,
    pub frozen: Vec<usize>,
    pub killed: Vec<usize>,
    pub deadline: Option<u64>,
    pub lines: Vec<String>,
}

impl Sys for Recorder {
    fn now_ns(&mut self) -> u64 {
        self.now += 1000;
        self.now
    }
    fn close(&mut self, cap: u32) {
        assert!(!self.closed.contains(&cap), "capability {cap} released twice");
        self.closed.push(cap);
    }
    fn write_header(&mut self, object: u32, header: &Header) {
        self.headers.push((object, *header));
    }
    fn header_done(&mut self, object: u32) -> bool {
        self.done_by_worker.contains(&object)
    }
    fn seal(&mut self, object: u32) -> bool {
        !self.unsealable.contains(&object)
    }
    fn set_cancel(&mut self, object: u32) {
        self.cancels.push(object);
    }
    fn send_event(&mut self, events: u32, event: &Event) -> Sent {
        if self.dead.contains(&events) {
            Sent::Dead
        } else if self.full.contains(&events) {
            Sent::Full
        } else {
            self.events.push((events, *event));
            Sent::Delivered
        }
    }
    fn arm_writable(&mut self, events: u32) {
        self.armed.push(events);
    }
    fn run_trusted(&mut self, kind: u8, _params: &[u8], _object: u32) -> Header {
        self.trusted.push(kind);
        Header { status: pn::STATUS_OK, a: 1, b: 2, c: 0, d: 0 }
    }
    fn has_worker_image(&mut self) -> bool {
        !self.no_image
    }
    fn spawn_worker(&mut self, index: usize) -> Option<WorkerIds> {
        self.spawned.push(index);
        self.next_pid += 1;
        Some(WorkerIds { pid: 100 + self.next_pid, sid: worker_sid(index) })
    }
    fn start_job(
        &mut self,
        index: usize,
        job: &WorkerJob,
        object: u32,
        source: Option<u32>,
    ) -> bool {
        if self.refuse_grant.contains(&index) {
            return false;
        }
        self.grants.push(Grant { worker: index, seq: job.seq, object, source });
        true
    }
    fn freeze(&mut self, index: usize) {
        self.frozen.push(index);
    }
    fn kill(&mut self, index: usize) {
        self.killed.push(index);
    }
    fn arm_deadline(&mut self, at_ns: Option<u64>) {
        self.deadline = at_ns;
    }
    fn heap_bytes(&mut self) -> u32 {
        4096
    }
    fn line(&mut self, text: core::fmt::Arguments<'_>) {
        self.lines.push(text.to_string());
    }
}

/// A broker, its recorder and the capability numbers a test hands out (each one once).
pub struct Bench {
    pub broker: Broker,
    pub sys: Recorder,
    pub next_cap: u32,
    /// The session the helpers speak for: a process's number among its client's sessions
    /// (a second process of the same app sets another).
    pub session: u32,
}

impl Bench {
    pub fn new() -> Self {
        Self {
            broker: Broker::new([HARNESS, 0]),
            sys: Recorder::default(),
            next_cap: 1000,
            session: 1,
        }
    }

    pub fn cap(&mut self) -> u32 {
        self.next_cap += 1;
        self.next_cap
    }

    /// Opens the session of `sid`; answers its event endpoint.
    pub fn open(&mut self, sid: u64) -> u32 {
        let events = self.cap();
        let open = pn::encode_plain(self.session, pn::OP_OPEN);
        self.broker.request(&mut self.sys, sid, &open, Some(events));
        events
    }

    /// Submits a job; answers its object.
    pub fn submit(&mut self, sid: u64, job: u32, class: u8, kind: u8, params: &[u8]) -> u32 {
        let object = self.cap();
        let (frame, len) = Submit::new(job, class, kind, params).encode(self.session);
        self.broker.request(&mut self.sys, sid, &frame[..len], Some(object));
        object
    }

    /// A picture decode of source `source`.
    pub fn decode(&mut self, sid: u64, job: u32, class: u8, source: u32) -> u32 {
        let params = pn::PictureDecode { source, width: 64, height: 64, ..Default::default() };
        self.submit(sid, job, class, pn::JOB_PICTURE_DECODE, &params.encode())
    }

    pub fn source(&mut self, sid: u64, number: u32) -> u32 {
        let object = self.cap();
        let source = pn::encode_source(self.session, number, 4096);
        self.broker.request(&mut self.sys, sid, &source, Some(object));
        object
    }

    /// A request of the session that moves nothing and names one number.
    pub fn numbered(&mut self, sid: u64, op: u8, number: u32) {
        let frame = pn::encode_numbered(self.session, op, number);
        self.broker.request(&mut self.sys, sid, &frame, None);
    }

    pub fn dispatch(&mut self) {
        while self.broker.dispatch(&mut self.sys) {}
    }

    /// The worker that runs `grant` answers it in contract.
    pub fn finish(&mut self, grant: Grant, status: u32) {
        self.sys.done_by_worker.push(grant.object);
        let frame = pn::encode_worker_done(grant.seq, status, 64, 64, 500);
        self.broker.worker_done(&mut self.sys, worker_sid(grant.worker), &frame);
    }

    /// The events `events` received that answer jobs, as `(job, status)`.
    pub fn answers(&self, events: u32) -> Vec<(u32, u32)> {
        self.sys
            .events
            .iter()
            .filter(|(to, e)| *to == events && e.op == pn::OP_SUBMIT)
            .map(|(_, e)| (e.job, e.status))
            .collect()
    }
}
