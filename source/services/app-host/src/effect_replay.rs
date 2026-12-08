// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a DSL effect whose service calls never wait (TASK-0367 P5). An effect is written
//! straight — build a request, take the reply, build the value — and is a deterministic function
//! of its arguments and the replies it gets. So an effect runs until its first reply it does not
//! have yet: the request is recorded, the effect stops with [`SUSPENDED`], the call goes out
//! without waiting (`svc_calls.rs`) and the runtime keeps the plan (`Answer::Pending`). When the
//! reply comes, the effect runs again with the replies so far: the ones it had are taken from the
//! record, and it goes on to its value or to its next call. An effect that loops over folders
//! asks one folder per reply; nothing is written twice.
//!
//! Before the event loop is armed (the boot's initial effects) an effect waits for its replies as
//! before (`svc_call::call_blocking`) — the first frame shows the answers. A host method the loop
//! calls directly, outside an effect (the clipboard's copy and paste on a key chord), waits too:
//! only an effect's run records and stops; every other exchange is counted by `ui_wait`.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the order of calls `svc_calls_tests.rs` (host); the plan's suspension
//!   `userspace/dsl/runtime/tests/effects_pending.rs` (host); QEMU the app ladder

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use crate::effect_host::AppEffectHost;
use crate::svc_calls::{Calls, Ended};
use alloc::{string::String, vec::Vec};
use core::cell::{Cell, RefCell};
use nexus_dsl_runtime::{Answer, EffectHost, Ticket, Value};

/// The code an effect returns when it stopped at a reply it does not have yet. Never a service's
/// error code (those are small numbers); it never reaches the DSL.
pub(crate) const SUSPENDED: u32 = u32::MAX - 1;

/// One effect a plan waits on: what it was asked, and the replies it got so far (`None`: the
/// service was gone).
pub(crate) struct Job {
    ticket: u64,
    service: String,
    method: String,
    args: Vec<Value>,
    replies: Vec<Option<Vec<u8>>>,
}

/// The record an effect runs against.
pub(crate) struct Replay {
    /// An effect runs against the record now (`run`); outside it every exchange waits.
    active: Cell<bool>,
    replies: RefCell<Vec<Option<Vec<u8>>>>,
    used: Cell<usize>,
    out: RefCell<Option<(u32, Vec<u8>)>>,
    next: Cell<u64>,
    pub(crate) calls: RefCell<Calls<Job>>,
}

impl Replay {
    pub(crate) const fn new() -> Self {
        Self {
            active: Cell::new(false),
            replies: RefCell::new(Vec::new()),
            used: Cell::new(0),
            out: RefCell::new(None),
            next: Cell::new(1),
            calls: RefCell::new(Calls::new()),
        }
    }
}

/// What a run of an effect came to.
enum Run {
    /// It stopped at a reply it does not have; its request is recorded.
    Asks(u32, Vec<u8>),
    /// Its value or its error.
    Done(Result<Value, u32>),
}

impl AppEffectHost {
    /// The one service exchange of an effect: the reply's length in `resp` (`None`: the service
    /// is gone, the effect renders its `Err` arm), or `Err(SUSPENDED)` inside an effect's run once
    /// the loop is armed and the reply has not come yet.
    pub(crate) fn call_reply(
        &self,
        slot: u32,
        req: &[u8],
        resp: &mut [u8],
    ) -> Result<Option<usize>, u32> {
        if !self.replay.active.get() {
            return Ok(crate::svc_call::call_blocking(slot, req, resp));
        }
        let at = self.replay.used.get();
        if let Some(reply) = self.replay.replies.borrow().get(at) {
            self.replay.used.set(at + 1);
            return Ok(reply.as_ref().map(|r| {
                let n = r.len().min(resp.len());
                resp[..n].copy_from_slice(&r[..n]);
                n
            }));
        }
        *self.replay.out.borrow_mut() = Some((slot, req.to_vec()));
        Err(SUSPENDED)
    }

    /// `EffectHost::begin_call`: at once before the loop is armed or for a call that asks no
    /// service; otherwise the first request is queued and the plan waits on a ticket.
    pub(crate) fn begin(&mut self, service: &str, method: &str, args: &[Value]) -> Answer<Value> {
        if !crate::ui_wait::armed() {
            return Answer::Now(self.call(service, method, args));
        }
        let mut job = Job {
            ticket: 0,
            service: String::from(service),
            method: String::from(method),
            args: args.to_vec(),
            replies: Vec::new(),
        };
        match self.run(&mut job) {
            Run::Done(result) => Answer::Now(result),
            Run::Asks(slot, req) => {
                job.ticket = self.replay.next.get();
                self.replay.next.set(job.ticket.wrapping_add(1).max(1));
                let ticket = job.ticket;
                self.ask(slot, req, job);
                Answer::Pending(Ticket(ticket))
            }
        }
    }

    /// A call ended: its reply is added to its effect's record and the effect runs again — to its
    /// value (`Some((ticket, result))`, the plan resumes) or to its next request (queued).
    pub(crate) fn advance(&mut self, ended: Ended<Job>) -> Option<(u64, Result<Value, u32>)> {
        let mut job = ended.finish;
        job.replies.push(ended.reply);
        match self.run(&mut job) {
            Run::Done(result) => Some((job.ticket, result)),
            Run::Asks(slot, req) => {
                self.ask(slot, req, job);
                None
            }
        }
    }

    fn run(&mut self, job: &mut Job) -> Run {
        *self.replay.replies.borrow_mut() = core::mem::take(&mut job.replies);
        self.replay.used.set(0);
        *self.replay.out.borrow_mut() = None;
        self.replay.active.set(true);
        let result = self.call(&job.service, &job.method, &job.args);
        self.replay.active.set(false);
        job.replies = core::mem::take(&mut *self.replay.replies.borrow_mut());
        match (result, self.replay.out.borrow_mut().take()) {
            (Err(SUSPENDED), Some((slot, req))) => Run::Asks(slot, req),
            (result, _) => Run::Done(result),
        }
    }

    fn ask(&self, slot: u32, req: Vec<u8>, job: Job) {
        let sid = nexus_sdk_routes::SERVICE_ROUTES
            .iter()
            .find(|r| r.child_slot == slot)
            .map_or(0, |r| nexus_abi::service_id_from_name(r.route.as_bytes()));
        self.replay.calls.borrow_mut().ask(slot, sid, req, job);
    }
}
