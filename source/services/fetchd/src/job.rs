// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd's machine (ADR-0112): what a request is checked against and in which order,
//! the one running fetch with its phases (resolve, connect, handshake, response), the bounded
//! queue behind it and the one deadline. Pure: everything outside — policyd, the volume, the
//! stack, the reply capability — is the [`Env`] the loop implements and the tests fake.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/job.rs
//!
//! INVARIANTS:
//!   The order is frame bounds, `net.fetch`, the URL, the trust set, the host's pin entry,
//!   trusted time, the queue — a request refused at any of them causes no stack operation.
//!   An accepted request gets exactly one answer: when the response is complete, at its first
//!   failure, when the session ends or `GIVE_UP_NS` after acceptance. Its socket is retired
//!   before that answer goes out, on every path.
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use fetch::{Fetch, FetchError, Limits, Step, Target};
use nexus_net::wire::WireAddr;
use nexus_net::TcpStream;
use nexus_tls::{ClientContext, Clock, PinSet, TlsError, TlsStream};

use crate::wire::{self, reason, status, Reply, INLINE_BODY_MAX};

/// An accepted request is answered at the latest this long after its acceptance.
pub const GIVE_UP_NS: u64 = 20_000_000_000;
/// Requests that may wait behind the running one; one more is `BUSY` at once.
pub const MAX_WAITING: usize = 4;

/// The process's TLS client and what the gates read before a connection exists.
pub struct Tls {
    pub ctx: ClientContext,
    /// The image's pin set (the context holds its own copy for verification).
    pub pins: PinSet,
    /// The clock the context validates dates with.
    pub clock: Arc<dyn Clock>,
}

/// Where a connection attempt stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Pending,
    Up,
    Down,
}

/// Why the stack did not take an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackError {
    /// There is no session with the stack.
    NoSession,
    /// The stack refused the operation.
    Refused,
}

/// Everything outside the machine.
pub trait Env {
    /// A connected or connecting socket of the stack.
    type Stream: TcpStream;
    /// What an answer is sent on (the requester's reply capability).
    type Who;

    /// Whether the kernel-attributed `sender` holds `net.fetch`; anything but an allow is no.
    fn holds_net_fetch(&mut self, sender: u64) -> bool;
    /// Loads the image's trust set and builds the client; `None` = not available now.
    fn load_tls(&mut self) -> Option<Tls>;
    /// Asks for `host`'s address; the answer arrives as [`Fetcher::resolved`] with `tag`.
    fn resolve(&mut self, tag: u32, host: &str) -> Result<(), StackError>;
    /// Starts a connection.
    fn connect(&mut self, to: WireAddr) -> Result<Self::Stream, StackError>;
    fn link(&mut self, stream: &Self::Stream) -> Link;
    /// Ends the socket `handle` at the stack; its stream is dropped right after.
    fn retire(&mut self, handle: u32);
    /// Sends the one answer of a request.
    fn answer(&mut self, who: Self::Who, reply: &Reply);
    /// The time for a timing an answer carries. A pass does its work after its time was read (a
    /// handshake's signature check runs inside the pass), so the OS reads the clock again; the
    /// default is the pass's own time.
    fn stamp(&mut self, pass_ns: u64) -> u64 {
        pass_ns
    }
}

/// An accepted request that waits for the running one.
struct Queued<W> {
    who: W,
    nonce: u32,
    target: Target,
    via: Option<WireAddr>,
    accepted_ns: u64,
}

enum Phase<S> {
    Resolve { tag: u32 },
    Connect { stream: S },
    Handshake { tls: TlsStream<S> },
    Response { fetch: Fetch<S> },
}

/// The running fetch.
struct Job<S, W> {
    who: W,
    nonce: u32,
    target: Target,
    accepted_ns: u64,
    /// The socket to retire, once one exists.
    handle: Option<u32>,
    /// When the current timed phase (connect, handshake) began.
    since_ns: u64,
    connect_ms: u16,
    handshake_ms: u16,
    http_status: u16,
    body: Vec<u8>,
    /// `None` only while a step holds the phase.
    phase: Option<Phase<S>>,
}

/// What a step left: wait for the next event, or the job's one answer.
enum Turn {
    Wait,
    End(Reply),
}

fn ms(from_ns: u64, to_ns: u64) -> u16 {
    u16::try_from(to_ns.saturating_sub(from_ns) / 1_000_000).unwrap_or(u16::MAX)
}

impl<S: TcpStream, W> Job<S, W> {
    fn end(&self, now_ns: u64, status: u8, reason: u8) -> Turn {
        let inline = match (status, reason) {
            (status::OK, _) | (status::REFUSED, reason::BODY_OVER_CAP) => self.body.clone(),
            _ => Vec::new(),
        };
        Turn::End(Reply {
            status,
            nonce: self.nonce,
            reason,
            http_status: self.http_status,
            connect_ms: self.connect_ms,
            handshake_ms: self.handshake_ms,
            total_ms: ms(self.accepted_ns, now_ns),
            body_len: self.body.len() as u32,
            inline,
        })
    }

    fn end_fetch(&self, now_ns: u64, error: &FetchError) -> Turn {
        match error {
            FetchError::Net(_) => self.end(now_ns, status::UNREACHABLE, reason::NET),
            other => self.end(now_ns, status::REFUSED, reason::of_fetch(other)),
        }
    }

    fn end_stack(&self, now_ns: u64, error: StackError) -> Turn {
        match error {
            StackError::NoSession => self.end(now_ns, status::UNAVAILABLE, reason::NONE),
            StackError::Refused => self.end(now_ns, status::UNREACHABLE, reason::NONE),
        }
    }

    fn connect<E>(&mut self, env: &mut E, tls: &Tls, now_ns: u64, to: WireAddr) -> Turn
    where
        E: Env<Stream = S, Who = W>,
    {
        match env.connect(to) {
            Ok(stream) => {
                self.handle = Some(stream.handle());
                self.since_ns = now_ns;
                self.phase = Some(Phase::Connect { stream });
                self.advance(env, tls, now_ns)
            }
            Err(error) => self.end_stack(now_ns, error),
        }
    }

    /// Goes as far as the socket allows.
    fn advance<E>(&mut self, env: &mut E, tls: &Tls, now_ns: u64) -> Turn
    where
        E: Env<Stream = S, Who = W>,
    {
        loop {
            match self.phase.take() {
                None => return Turn::Wait,
                Some(Phase::Resolve { tag }) => {
                    self.phase = Some(Phase::Resolve { tag });
                    return Turn::Wait;
                }
                Some(Phase::Connect { stream }) => match env.link(&stream) {
                    Link::Pending => {
                        self.phase = Some(Phase::Connect { stream });
                        return Turn::Wait;
                    }
                    Link::Down => return self.end(now_ns, status::UNREACHABLE, reason::NET),
                    Link::Up => {
                        let at = env.stamp(now_ns);
                        self.connect_ms = ms(self.since_ns, at);
                        self.since_ns = at;
                        match tls.ctx.connect(self.target.host(), stream) {
                            Ok(tls) => self.phase = Some(Phase::Handshake { tls }),
                            Err(reject) => {
                                return self.end(now_ns, status::REFUSED, reason::of_reject(reject))
                            }
                        }
                    }
                },
                Some(Phase::Handshake { mut tls }) => match tls.handshake() {
                    Ok(()) if tls.is_established() => {
                        self.handshake_ms = ms(self.since_ns, env.stamp(now_ns));
                        let limits = Limits { body_cap: INLINE_BODY_MAX as u64 };
                        let fetch = Fetch::new(tls, &self.target, limits);
                        self.phase = Some(Phase::Response { fetch });
                    }
                    Ok(()) | Err(TlsError::WouldBlock) => {
                        self.phase = Some(Phase::Handshake { tls });
                        return Turn::Wait;
                    }
                    Err(TlsError::Reject(reject)) => {
                        let at = env.stamp(now_ns);
                        return self.end(at, status::REFUSED, reason::of_reject(reject));
                    }
                    Err(TlsError::Net(_)) => {
                        return self.end(now_ns, status::UNREACHABLE, reason::NET)
                    }
                    Err(TlsError::Closed) => {
                        return self.end(now_ns, status::REFUSED, reason::TRUNCATED)
                    }
                },
                Some(Phase::Response { mut fetch }) => {
                    let body = &mut self.body;
                    let step = fetch.step(&mut |chunk| {
                        let room = INLINE_BODY_MAX.saturating_sub(body.len());
                        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    });
                    match step {
                        Ok(Step::Pending) => {
                            self.phase = Some(Phase::Response { fetch });
                            return Turn::Wait;
                        }
                        Ok(Step::Head(head)) => {
                            self.http_status = head.code;
                            self.phase = Some(Phase::Response { fetch });
                        }
                        Ok(Step::Done) => {
                            return self.end(env.stamp(now_ns), status::OK, reason::NONE)
                        }
                        Err(error) => return self.end_fetch(now_ns, &error),
                    }
                }
            }
        }
    }
}

/// fetchd's state: the client, the running fetch and the requests behind it.
pub struct Fetcher<E: Env> {
    tls: Option<Tls>,
    running: Option<Box<Job<E::Stream, E::Who>>>,
    waiting: VecDeque<Queued<E::Who>>,
    next_tag: u32,
}

impl<E: Env> Default for Fetcher<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: Env> Fetcher<E> {
    pub fn new() -> Self {
        Self { tls: None, running: None, waiting: VecDeque::new(), next_tag: 1 }
    }

    /// Whether nothing runs and nothing waits.
    pub fn is_idle(&self) -> bool {
        self.running.is_none() && self.waiting.is_empty()
    }

    /// One request from `sender` (the kernel's attribution). It is answered here when a gate
    /// refuses it, else accepted: started, or queued behind the running one.
    pub fn request(&mut self, env: &mut E, now_ns: u64, sender: u64, frame: &[u8], who: E::Who) {
        let get = match wire::decode_get(frame) {
            Ok(get) => get,
            Err(nonce) => return env.answer(who, &Reply::plain(status::MALFORMED, nonce)),
        };
        let nonce = get.nonce;
        if !env.holds_net_fetch(sender) {
            return env.answer(who, &Reply::plain(status::DENIED, nonce));
        }
        let target = match Target::parse(get.url) {
            Ok(target) => target,
            Err(error) => return env.answer(who, &Reply::refused(nonce, reason::of_fetch(&error))),
        };
        if self.tls.is_none() {
            self.tls = env.load_tls();
        }
        let Some(tls) = self.tls.as_ref() else {
            return env.answer(who, &Reply::plain(status::UNAVAILABLE, nonce));
        };
        if tls.pins.for_host(target.host()).is_none() {
            return env.answer(who, &Reply::refused(nonce, reason::UNPINNED));
        }
        if tls.clock.unix_now().is_none() {
            return env.answer(who, &Reply::refused(nonce, reason::NO_TRUSTED_TIME));
        }
        let queued = Queued { who, nonce, target, via: get.via, accepted_ns: now_ns };
        if self.running.is_none() {
            let turn = self.start(env, now_ns, queued);
            self.settle(env, now_ns, turn);
        } else if self.waiting.len() < MAX_WAITING {
            self.waiting.push_back(queued);
        } else {
            env.answer(queued.who, &Reply::plain(status::BUSY, nonce));
        }
    }

    /// The stack's answer to a resolve: `addr` is `None` when the name has no address.
    pub fn resolved(&mut self, env: &mut E, now_ns: u64, tag: u32, addr: Option<[u8; 4]>) {
        let (Some(job), Some(tls)) = (self.running.as_mut(), self.tls.as_ref()) else { return };
        if !matches!(job.phase, Some(Phase::Resolve { tag: asked }) if asked == tag) {
            return;
        }
        job.phase = None;
        let turn = match addr {
            Some(ip) => {
                let to = WireAddr { ip, port: job.target.port() };
                job.connect(env, tls, now_ns, to)
            }
            None => job.end(now_ns, status::UNREACHABLE, reason::NONE),
        };
        self.settle(env, now_ns, turn);
    }

    /// An event of the running fetch's socket (or a rescan): go as far as the socket allows.
    pub fn drive(&mut self, env: &mut E, now_ns: u64) {
        let (Some(job), Some(tls)) = (self.running.as_mut(), self.tls.as_ref()) else { return };
        let turn = job.advance(env, tls, now_ns);
        self.settle(env, now_ns, turn);
    }

    /// The stack ended the session: the running fetch has lost its socket.
    pub fn session_lost(&mut self, env: &mut E, now_ns: u64) {
        let Some(job) = self.running.as_ref() else { return };
        let turn = job.end(now_ns, status::UNAVAILABLE, reason::NONE);
        self.settle(env, now_ns, turn);
    }

    /// The earliest moment an accepted request must be answered.
    pub fn deadline(&self) -> Option<u64> {
        let running = self.running.as_ref().map(|job| job.accepted_ns);
        let waiting = self.waiting.iter().map(|q| q.accepted_ns).min();
        let earliest = match (running, waiting) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b)?,
        };
        Some(earliest.saturating_add(GIVE_UP_NS))
    }

    /// The deadline fired: every accepted request that is due is answered `TIMEOUT`.
    pub fn expire(&mut self, env: &mut E, now_ns: u64) {
        let due = |accepted_ns: u64| accepted_ns.saturating_add(GIVE_UP_NS) <= now_ns;
        let mut kept = VecDeque::with_capacity(self.waiting.len());
        for queued in self.waiting.drain(..) {
            if due(queued.accepted_ns) {
                env.answer(queued.who, &Reply::plain(status::TIMEOUT, queued.nonce));
            } else {
                kept.push_back(queued);
            }
        }
        self.waiting = kept;
        let Some(job) = self.running.as_ref().filter(|job| due(job.accepted_ns)) else { return };
        let turn = job.end(now_ns, status::TIMEOUT, reason::NONE);
        self.settle(env, now_ns, turn);
    }

    /// Makes `queued` the running fetch and takes its first step.
    fn start(&mut self, env: &mut E, now_ns: u64, queued: Queued<E::Who>) -> Turn {
        let Queued { who, nonce, target, via, accepted_ns } = queued;
        let job = self.running.insert(Box::new(Job {
            who,
            nonce,
            target,
            accepted_ns,
            handle: None,
            since_ns: now_ns,
            connect_ms: 0,
            handshake_ms: 0,
            http_status: 0,
            body: Vec::new(),
            phase: None,
        }));
        let Some(tls) = self.tls.as_ref() else {
            return job.end(now_ns, status::UNAVAILABLE, reason::NONE);
        };
        match via {
            Some(to) => job.connect(env, tls, now_ns, to),
            None => {
                let tag = self.next_tag;
                self.next_tag = self.next_tag.wrapping_add(1);
                match env.resolve(tag, job.target.host()) {
                    Ok(()) => {
                        job.phase = Some(Phase::Resolve { tag });
                        Turn::Wait
                    }
                    Err(error) => job.end_stack(now_ns, error),
                }
            }
        }
    }

    /// Ends the running fetch with its answer — the socket first, then the answer — and starts
    /// the next waiting request, until one waits for an event or none is left.
    fn settle(&mut self, env: &mut E, now_ns: u64, mut turn: Turn) {
        loop {
            let Turn::End(reply) = turn else { return };
            let Some(job) = self.running.take() else { return };
            let Job { who, handle, phase, .. } = *job;
            if let Some(handle) = handle {
                env.retire(handle);
            }
            drop(phase);
            env.answer(who, &reply);
            let Some(next) = self.waiting.pop_front() else { return };
            turn = self.start(env, now_ns, next);
        }
    }
}
