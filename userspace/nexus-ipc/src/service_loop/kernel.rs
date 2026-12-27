// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The kernel half of the ONE service loop (TASK-0370 P0): applies the decisions of
//! `service_loop` (pure, host-tested) to the kernel's endpoints. Two forms, chosen by what the
//! service declared:
//!   - request endpoint only: the blocking one-trap form (`KernelServer::serve_next` — the
//!     answer to the previous request rides out with the wait for the next);
//!   - notify endpoints and/or deadline sources: one waitset over the request endpoint, every
//!     notify endpoint and ONE one-shot timer. Requests are answered at once there (a loop
//!     with other members must never wait with an answer parked).
//!
//! The loop parks in exactly one place per form — the blocking receive or the waitset wait —
//! and nowhere else: a transient error simply returns to it. A disconnected request endpoint,
//! an endpoint defect or a failed setup ends the service by `exit` after one line.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU — every service that runs on the loop (pilots: samgrd, clipboardd);
//!   the decisions it applies are host-tested in `service_loop`.

use alloc::vec::Vec;

use nexus_service_topology::SlotPair;

use super::{
    arm_value, member_count, on_receive_error, pass, run_due, AfterDrain, DeadlineSource,
    DrainedHook, ErrorStep, ExitCause, PassOps, DEFECT_LIMIT, ERROR_LINES_MAX, MAX_MEMBERS,
};
use crate::resilience::CircuitBreaker;
use crate::timer::{NotifyTimer, Waitset};
use crate::{IpcError, KernelServer, PendingReply, ReplyCap, Wait};

/// Requests served per wake of the waitset form before the other members get their turn (a
/// flooding client must not hold back a notify or a deadline; the waitset reports the request
/// endpoint again while frames remain).
const REQUEST_BURST: usize = 16;

/// Notify frames drained per wake of one notify endpoint.
const NOTIFY_BURST: usize = 16;

/// One received request. `sender_service_id` is the kernel's attribution — the only identity
/// a handler may trust.
pub struct Request<'a> {
    /// The message header (`dst` carries the kernel-attested sender PID).
    pub hdr: nexus_abi::MsgHeader,
    /// The request bytes, bounded by the transport cap.
    pub frame: &'a [u8],
    /// The kernel-attributed sender service id.
    pub sender_service_id: u64,
}

/// The answer side of one request: the reply capability the requester moved, if it moved one.
/// A capability the handler neither answers nor takes is closed when the handler returns.
pub struct Responder<'a> {
    cap: Option<ReplyCap>,
    /// `Some` in the one-trap form (the answer is parked for the next receive), `None` in the
    /// waitset form (the answer goes out at once).
    park: Option<&'a mut PendingReply>,
}

impl Responder<'_> {
    /// Whether the requester moved a reply capability (and it is still unanswered).
    pub fn has_cap(&self) -> bool {
        self.cap.is_some()
    }

    /// Answers on the moved reply capability; `false` when there is none (a requester that
    /// moved no capability is not answered — a fire-and-forget frame has no reply). A
    /// requester that is gone or not reading loses its answer, never the service.
    pub fn reply(&mut self, bytes: &[u8]) -> bool {
        match (self.cap.take(), self.park.as_mut()) {
            (Some(cap), Some(pending)) => {
                pending.park(cap, bytes);
                true
            }
            (Some(cap), None) => {
                let _ = cap.reply_and_close(bytes);
                true
            }
            (None, _) => false,
        }
    }

    /// Hands the reply capability to the handler: an answer owed later (after an event), or a
    /// capability that is data. The handler then owns answering and closing it.
    pub fn take_cap(&mut self) -> Option<ReplyCap> {
        self.cap.take()
    }
}

/// Handles one request of a service with state `S`.
pub type RequestHandler<S> = fn(&mut S, &Request<'_>, &mut Responder<'_>);

/// Handles one frame of a notify endpoint.
pub type NotifyHandler<S> = fn(&mut S, &nexus_abi::MsgHeader, &[u8]);

/// Handles the end of the notify endpoint with this index (in declaration order).
pub type ClosedHook<S> = fn(&mut S, usize);

/// A declared notify endpoint (an interrupt, a ring's doorbell, a death notice). The loop
/// drains it — every wake, so its member can never stay ready — and hands each frame to
/// `on_frame`.
pub struct NotifySource<S> {
    /// The RECV slot of the declared notify endpoint.
    pub recv_slot: u32,
    /// Called once per drained frame.
    pub on_frame: NotifyHandler<S>,
}

/// A service's loop: its request endpoint, `N` notify endpoints and `D` deadline sources.
pub struct ServiceLoop<S, const N: usize, const D: usize> {
    name: &'static str,
    server: SlotPair,
    on_request: RequestHandler<S>,
    notifies: [NotifySource<S>; N],
    deadlines: [DeadlineSource<S>; D],
    timer: Option<SlotPair>,
    drained: Option<DrainedHook<S>>,
    closed: Option<ClosedHook<S>>,
    /// Frames are wiped from the receive buffer once they are handled.
    wipes: bool,
    breaker: CircuitBreaker,
}

impl<S> ServiceLoop<S, 0, 0> {
    /// A loop over the declared server pair of the service `name` (the prefix of its lines).
    pub fn new(name: &'static str, server: SlotPair, on_request: RequestHandler<S>) -> Self {
        Self {
            name,
            server,
            on_request,
            notifies: [],
            deadlines: [],
            timer: None,
            drained: None,
            closed: None,
            wipes: false,
            breaker: CircuitBreaker::new(DEFECT_LIMIT, ERROR_LINES_MAX),
        }
    }
}

impl<S, const D: usize> ServiceLoop<S, 0, D> {
    /// Declares the notify endpoints the loop also waits on.
    pub fn with_notifies<const N: usize>(
        self,
        notifies: [NotifySource<S>; N],
    ) -> ServiceLoop<S, N, D> {
        ServiceLoop {
            name: self.name,
            server: self.server,
            on_request: self.on_request,
            notifies,
            deadlines: self.deadlines,
            timer: self.timer,
            drained: self.drained,
            closed: self.closed,
            wipes: self.wipes,
            breaker: self.breaker,
        }
    }
}

impl<S, const N: usize> ServiceLoop<S, N, 0> {
    /// Declares the deadline sources and the notify pair (`slots::<svc>::TIMER_*`) the loop's
    /// ONE one-shot timer fires on.
    pub fn with_deadlines<const D: usize>(
        self,
        timer: SlotPair,
        deadlines: [DeadlineSource<S>; D],
    ) -> ServiceLoop<S, N, D> {
        ServiceLoop {
            name: self.name,
            server: self.server,
            on_request: self.on_request,
            notifies: self.notifies,
            deadlines,
            timer: Some(timer),
            drained: self.drained,
            closed: self.closed,
            wipes: self.wipes,
            breaker: self.breaker,
        }
    }
}

impl<S, const N: usize, const D: usize> ServiceLoop<S, N, D> {
    /// The member bound, checked when the loop is instantiated (RFC-0033 §1).
    const MEMBERS_OK: () = assert!(
        member_count(N, D) <= MAX_MEMBERS,
        "a service loop waits on at most 16 members (RFC-0033 §1)"
    );

    /// Declares the hook a ring consumer runs once per wake, last before the park decision
    /// (`AfterDrain`). A loop with a hook always takes the waitset form.
    pub fn on_drained(mut self, hook: DrainedHook<S>) -> Self {
        self.drained = Some(hook);
        self
    }

    /// Declares the hook that hears of a notify endpoint nobody can send on any more: the peer
    /// that held its SEND half died (RFC-0079). An interrupt's endpoint never had a sender and
    /// never ends. It runs once per wake that finds the endpoint so; a service whose peer is its
    /// reason to live ends in it.
    pub fn on_notify_closed(mut self, hook: ClosedHook<S>) -> Self {
        self.closed = Some(hook);
        self
    }

    /// For a service whose requests, or the answers it gets on a notify endpoint, carry secrets:
    /// once a frame is handled its bytes are cleared. The loop has one receive buffer for its
    /// lifetime, so the last frame would otherwise lie there until a longer one comes.
    pub fn wiping_frames(mut self) -> Self {
        self.wipes = true;
        self
    }

    /// Runs the service until its request endpoint is disconnected or defective; then the
    /// process exits. Never returns.
    pub fn run(self, state: &mut S) -> ! {
        let () = Self::MEMBERS_OK;
        if N == 0 && D == 0 && self.drained.is_none() {
            self.run_blocking(state)
        } else {
            self.run_waitset(state)
        }
    }

    /// Request endpoint only: answer the previous request and wait for the next in one trap.
    fn run_blocking(mut self, state: &mut S) -> ! {
        let Ok(server) = KernelServer::new_with_slots(self.server.recv, self.server.send) else {
            exit_with(self.name, ExitCause::Setup)
        };
        // ONE request buffer for the service lifetime: a receive allocates nothing.
        let mut recv_frame = request_buffer();
        let mut pending = PendingReply::new();
        loop {
            match server.serve_next(&mut pending, Wait::Blocking, &mut recv_frame) {
                Ok((hdr, len, sender_service_id, cap)) => {
                    self.breaker.on_success();
                    let frame = &recv_frame[..len.min(recv_frame.len())];
                    let request = Request { hdr, frame, sender_service_id };
                    dispatch(self.on_request, state, &request, cap, Some(&mut pending));
                    self.wipe(&mut recv_frame, len);
                }
                Err(err) => self.on_error(err, "serve"),
            }
        }
    }

    /// More than the request endpoint: one waitset, one one-shot timer at the earliest
    /// declared deadline.
    fn run_waitset(mut self, state: &mut S) -> ! {
        let Ok(server) = KernelServer::new_with_slots(self.server.recv, self.server.send) else {
            exit_with(self.name, ExitCause::Setup)
        };
        let Some((waitset, mut timer)) = self.members() else {
            exit_with(self.name, ExitCause::Setup)
        };
        let mut recv_frame = request_buffer();
        loop {
            let mut ops = Pass {
                svc: &mut self,
                state: &mut *state,
                server: &server,
                waitset: &waitset,
                timer: &mut timer,
                recv_frame: &mut recv_frame,
            };
            pass(&mut ops);
        }
    }

    /// Builds the waitset in member order — request endpoint, notify endpoints, timer — and
    /// the timer when deadlines are declared. `None` = the declared slots do not work.
    fn members(&self) -> Option<(Waitset, Option<NotifyTimer>)> {
        let mut waitset = Waitset::new().ok()?;
        waitset.add(self.server.recv).ok()?;
        for notify in &self.notifies {
            waitset.add(notify.recv_slot).ok()?;
        }
        if D == 0 {
            return Some((waitset, None));
        }
        let timer = NotifyTimer::bind(self.timer?).ok()?;
        waitset.add(timer.recv_slot()).ok()?;
        Some((waitset, Some(timer)))
    }

    fn wipe(&self, recv_frame: &mut [u8], len: usize) {
        if self.wipes {
            let end = len.min(recv_frame.len());
            recv_frame[..end].fill(0);
        }
    }

    /// The request endpoint is ready: serve what is queued, bounded per wake.
    fn serve_requests(&mut self, server: &KernelServer, state: &mut S, recv_frame: &mut [u8]) {
        for _ in 0..REQUEST_BURST {
            match server.recv_request_with_header_into(Wait::NonBlocking, recv_frame) {
                Ok((hdr, len, sender_service_id, cap)) => {
                    self.breaker.on_success();
                    let frame = &recv_frame[..len.min(recv_frame.len())];
                    let request = Request { hdr, frame, sender_service_id };
                    dispatch(self.on_request, state, &request, cap, None);
                    self.wipe(recv_frame, len);
                }
                // Drained: back to the wait.
                Err(IpcError::WouldBlock) => return,
                Err(err) => {
                    self.on_error(err, "requests");
                    return;
                }
            }
        }
    }

    /// A notify endpoint is ready: drain it (the first receive also clears a last-sender
    /// latch that woke the wait without a frame) and hand each frame to its handler.
    fn drain_notify(&mut self, index: usize, state: &mut S, recv_frame: &mut [u8]) {
        let Some(notify) = self.notifies.get(index) else {
            return;
        };
        let mut flags = nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE;
        if self.closed.is_some() {
            flags |= nexus_abi::IPC_SYS_EOF;
        }
        for _ in 0..NOTIFY_BURST {
            let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
            let got = nexus_abi::ipc_recv_v1(notify.recv_slot, &mut hdr, recv_frame, flags, 0);
            let len = match got {
                Ok(len) => len,
                Err(nexus_abi::IpcError::PeerClosed) => {
                    if let Some(closed) = self.closed {
                        closed(state, index);
                    }
                    return;
                }
                Err(_) => return,
            };
            self.breaker.on_success();
            (notify.on_frame)(state, &hdr, &recv_frame[..len.min(recv_frame.len())]);
            self.wipe(recv_frame, len);
        }
    }

    /// The timer's member is ready. Only a confirmed fire runs sources, and only those whose
    /// `next()` the clock has reached — a stale fire of an earlier arm runs nothing early.
    fn fire(&mut self, timer: &mut NotifyTimer, state: &mut S) {
        if !timer.drain() {
            return;
        }
        match nexus_abi::nsec() {
            Ok(now_ns) => {
                self.breaker.on_success();
                let _ = run_due(&self.deadlines, state, now_ns);
            }
            // Without the clock no source can be proven due; none is run on a guess.
            Err(_) => self.on_error(IpcError::Unsupported, "clock"),
        }
    }

    /// One failed receive or wait: continue (the next blocking call parks) or end the service.
    /// `at` names the step that failed (the line says which, and with which error).
    fn on_error(&mut self, err: IpcError, at: &'static str) {
        match on_receive_error(&mut self.breaker, err) {
            ErrorStep::Continue { log: true } => {
                emit(self.name, &alloc::format!("recv error (transient at={at} err={err:?})"))
            }
            ErrorStep::Continue { log: false } => {}
            ErrorStep::Exit(cause) => exit_with(self.name, cause),
        }
    }
}

/// One pass of the waitset form over the loop's parts (the order is `service_loop::pass`).
struct Pass<'a, S, const N: usize, const D: usize> {
    svc: &'a mut ServiceLoop<S, N, D>,
    state: &'a mut S,
    server: &'a KernelServer,
    waitset: &'a Waitset,
    timer: &'a mut Option<NotifyTimer>,
    recv_frame: &'a mut [u8],
}

impl<S, const N: usize, const D: usize> PassOps for Pass<'_, S, N, D> {
    fn has_hook(&self) -> bool {
        self.svc.drained.is_some()
    }

    fn now(&mut self) -> Option<u64> {
        nexus_abi::nsec().ok()
    }

    fn drained(&mut self, now: u64) -> AfterDrain {
        match self.svc.drained {
            Some(hook) => hook(self.state, now),
            None => AfterDrain::Park,
        }
    }

    fn serve_all(&mut self, now: u64) {
        self.svc.serve_requests(self.server, self.state, self.recv_frame);
        for index in 0..N {
            self.svc.drain_notify(index, self.state, self.recv_frame);
        }
        let _ = run_due(&self.svc.deadlines, self.state, now);
    }

    fn arm(&mut self) -> bool {
        match self.timer.as_mut() {
            Some(timer) => {
                let want = arm_value(&self.svc.deadlines, self.state);
                timer.arm_at(want);
                timer.armed_ns() == want
            }
            None => true,
        }
    }

    fn wait_and_serve(&mut self) {
        let member = match self.waitset.wait() {
            Ok(member) => member as usize,
            Err(err) => {
                self.svc.on_error(err, "wait");
                return;
            }
        };
        if member == 0 {
            self.svc.serve_requests(self.server, self.state, self.recv_frame);
        } else if member <= N {
            self.svc.drain_notify(member - 1, self.state, self.recv_frame);
        } else if let (true, Some(timer)) = (member == N + 1, self.timer.as_mut()) {
            self.svc.fire(timer, self.state);
        } else {
            // A member nobody declared: the waitset is not the one built above.
            self.svc.on_error(IpcError::Unsupported, "member");
        }
    }

    fn error(&mut self) {
        self.svc.on_error(IpcError::Unsupported, "arm");
    }
}

/// Hands one request to the handler; closes a reply capability it left unanswered (it is
/// one-shot and consumed here — nobody could close it later).
fn dispatch<S>(
    on_request: RequestHandler<S>,
    state: &mut S,
    request: &Request<'_>,
    cap: Option<ReplyCap>,
    park: Option<&mut PendingReply>,
) {
    let mut responder = Responder { cap, park };
    on_request(state, request, &mut responder);
    if let Some(cap) = responder.cap.take() {
        cap.close();
    }
}

fn request_buffer() -> Vec<u8> {
    alloc::vec![0u8; nexus_abi::IPC_PAYLOAD_MAX]
}

fn emit(name: &str, text: &str) {
    let _ = nexus_abi::debug_println(&alloc::format!("{name}: {text}"));
}

/// The service ends: one line naming the cause, then `exit`. What follows is the supervisor's
/// decision.
fn exit_with(name: &str, cause: ExitCause) -> ! {
    emit(name, cause.line());
    nexus_abi::exit(cause.code())
}
