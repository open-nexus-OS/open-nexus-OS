// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The GET step machine (RFC-0129 §Fetch): handshake → request → response, over a TlsStream the
//! caller connected. No clock and no deadline here: the caller's service loop owns the deadline
//! and calls `close()` when it passes (TASK-0370). Redirects are returned, never followed.
//!
//! Driving: `Step::Pending` = wait for the next event on `handle()`, then call `step` again.
//! `Step::Head` is NOT a wait: decrypted bytes may already be held, so call `step` again at once.
//! Body bytes go to the callback as they arrive; the bytes that came in the same record as the head
//! are delivered before `Head` is returned.

use crate::response::{ResponseParser, Status};
use crate::target::Target;
use crate::{FetchError, MAX_BODY_BYTES};
use alloc::vec::Vec;
use nexus_net::TcpStream;
use nexus_tls::{TlsError, TlsStream};

/// Plaintext read per call into the parser.
const READ_CHUNK: usize = 4096;

/// The caller's bounds for one fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Body bytes accepted at most; above it the fetch fails `BodyOverCap`. Clamped to
    /// `MAX_BODY_BYTES`.
    pub body_cap: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { body_cap: MAX_BODY_BYTES }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Waiting on the socket: drive again on its next event.
    Pending,
    /// The response head; call `step` again at once for the body.
    Head(Status),
    /// The response is complete and the connection closed.
    Done,
}

enum Phase {
    Handshake,
    Request { sent: usize },
    Response,
    Finished,
    Failed(FetchError),
}

pub struct Fetch<S> {
    tls: TlsStream<S>,
    request: Vec<u8>,
    parser: ResponseParser,
    phase: Phase,
}

impl<S: TcpStream> Fetch<S> {
    pub fn new(tls: TlsStream<S>, target: &Target, limits: Limits) -> Self {
        Self {
            tls,
            request: target.request(),
            parser: ResponseParser::new(limits.body_cap.min(MAX_BODY_BYTES)),
            phase: Phase::Handshake,
        }
    }

    /// The socket's handle: its events drive the fetch.
    pub fn handle(&self) -> u32 {
        self.tls.handle()
    }

    /// Ends the fetch now (the caller's deadline passed, or it lost interest).
    pub fn close(&mut self) {
        if !matches!(self.phase, Phase::Finished | Phase::Failed(_)) {
            self.tls.close();
            self.phase = Phase::Failed(FetchError::Truncated);
        }
    }

    /// Advances as far as the socket allows. A failure is sticky.
    pub fn step(&mut self, body: &mut dyn FnMut(&[u8])) -> Result<Step, FetchError> {
        loop {
            match &mut self.phase {
                Phase::Finished => return Ok(Step::Done),
                Phase::Failed(e) => return Err(e.clone()),
                Phase::Handshake => match self.tls.handshake() {
                    Ok(()) if self.tls.is_established() => {
                        self.phase = Phase::Request { sent: 0 };
                    }
                    Ok(()) | Err(TlsError::WouldBlock) => return Ok(Step::Pending),
                    Err(e) => return self.fail_tls(e),
                },
                Phase::Request { sent } if *sent < self.request.len() => {
                    match self.tls.write(&self.request[*sent..]) {
                        Ok(n) => *sent += n,
                        Err(TlsError::WouldBlock) => return Ok(Step::Pending),
                        Err(e) => return self.fail_tls(e),
                    }
                }
                Phase::Request { .. } => match self.tls.flush() {
                    Ok(()) => self.phase = Phase::Response,
                    Err(TlsError::WouldBlock) => return Ok(Step::Pending),
                    Err(e) => return self.fail_tls(e),
                },
                Phase::Response => {
                    let mut buf = [0u8; READ_CHUNK];
                    let got = self.tls.read(&mut buf);
                    let outcome = match got {
                        Ok(n) => self.parser.push(&buf[..n], body),
                        Err(TlsError::Closed) => match self.parser.eof() {
                            Ok(()) => return self.finish(),
                            Err(e) => return self.fail(e),
                        },
                        Err(TlsError::WouldBlock) => return Ok(Step::Pending),
                        Err(e) => return self.fail_tls(e),
                    };
                    match outcome {
                        Err(e) => return self.fail(e),
                        Ok(push) => {
                            let head = push.head;
                            if push.done {
                                self.finish()?;
                            }
                            if let Some(status) = head {
                                return Ok(Step::Head(status));
                            }
                            if push.done {
                                return Ok(Step::Done);
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish(&mut self) -> Result<Step, FetchError> {
        self.tls.close();
        self.phase = Phase::Finished;
        Ok(Step::Done)
    }

    fn fail(&mut self, e: FetchError) -> Result<Step, FetchError> {
        self.tls.close();
        self.phase = Phase::Failed(e.clone());
        Err(e)
    }

    fn fail_tls(&mut self, e: TlsError) -> Result<Step, FetchError> {
        let e = match e {
            TlsError::Reject(r) => FetchError::Tls(r),
            TlsError::Net(n) => FetchError::Net(n),
            // A clean close before the response began: nothing to complete.
            TlsError::Closed | TlsError::WouldBlock => FetchError::Truncated,
        };
        self.fail(e)
    }
}
