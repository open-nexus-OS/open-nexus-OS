// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A TLS 1.3 client stream over `nexus_net::TcpStream` (RFC-0129 §Seams): rustls's sans-IO
//! client driven by our own bounded buffers. It keeps the socket's `WouldBlock` contract: a call
//! that cannot progress returns `WouldBlock`, and the caller drives the stream again on ANY event
//! of `handle()` (a read can be waiting on a flush, a write on a read). No clock and no deadline in
//! here: the caller's service loop owns them.
//!
//! Bounds: incoming TLS bytes at most `MAX_TLS_IN` (one handshake message of rustls's own limit
//! plus framing), outgoing at most `MAX_TLS_OUT`; above either the stream fails `Oversize`. A
//! refusal is sticky: every later call returns the same `Reject`.

use crate::Reject;
use alloc::boxed::Box;
use alloc::vec::Vec;
use nexus_net::{NetError, TcpStream};
use rustls::client::UnbufferedClientConnection;
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError};

/// Incoming TLS bytes held at most: a 64 KiB handshake message, its record headers, one record.
pub const MAX_TLS_IN: usize = 64 * 1024 + 4 * 1024 + 16 * 1024 + 256;
/// Outgoing TLS bytes held at most before a write waits for the socket.
pub const MAX_TLS_OUT: usize = 64 * 1024;
/// Plaintext encrypted per `write` call: one record.
const MAX_PLAIN_RECORD: usize = 16 * 1024;
/// Bytes asked from the socket per read.
const READ_CHUNK: usize = 16 * 1024 + 256;
const _: () = assert!(MAX_PLAIN_RECORD + 256 <= MAX_TLS_OUT && READ_CHUNK <= MAX_TLS_IN);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsError {
    /// Nothing can progress now; drive again on the socket's next event.
    WouldBlock,
    /// The peer closed cleanly (close_notify) and every byte it sent was read.
    Closed,
    /// The connection was refused or broke; the label says why. Sticky.
    Reject(Reject),
    /// The socket failed.
    Net(NetError),
}

impl From<Reject> for TlsError {
    fn from(r: Reject) -> Self {
        Self::Reject(r)
    }
}

/// What the caller wants from one drive.
#[derive(Clone, Copy)]
enum Want<'a> {
    Handshake,
    Read,
    Write(&'a [u8]),
}

/// How one drive ended.
enum Outcome {
    Established,
    PlainReady,
    Wrote(usize),
    PeerClosed,
}

pub struct TlsStream<S> {
    tcp: S,
    conn: Box<UnbufferedClientConnection>,
    /// Incoming TLS bytes not yet consumed by rustls.
    rx: Vec<u8>,
    /// Outgoing TLS bytes; `tx[tx_sent..]` is still to be written.
    tx: Vec<u8>,
    tx_sent: usize,
    /// Decrypted application data; `plain[plain_pos..]` is still to be read.
    plain: Vec<u8>,
    plain_pos: usize,
    established: bool,
    peer_closed: bool,
    failed: Option<TlsError>,
}

impl<S: TcpStream> TlsStream<S> {
    pub(crate) fn new(tcp: S, conn: UnbufferedClientConnection) -> Self {
        Self {
            tcp,
            conn: Box::new(conn),
            rx: Vec::new(),
            tx: Vec::new(),
            tx_sent: 0,
            plain: Vec::new(),
            plain_pos: 0,
            established: false,
            peer_closed: false,
            failed: None,
        }
    }

    /// The socket's handle: its events are the stream's events.
    pub fn handle(&self) -> u32 {
        self.tcp.handle()
    }

    pub fn is_established(&self) -> bool {
        self.established
    }

    /// Drives the handshake. `Ok` once it completed and the server was accepted; `WouldBlock`
    /// while it waits on the socket.
    pub fn handshake(&mut self) -> Result<(), TlsError> {
        if self.established {
            return self.flush();
        }
        match self.drive(Want::Handshake)? {
            Outcome::Established => Ok(()),
            Outcome::PeerClosed => self.fail(TlsError::Reject(Reject::Truncated)),
            Outcome::PlainReady | Outcome::Wrote(_) => Ok(()),
        }
    }

    /// Reads application data. `Ok(0)` never happens for an open stream: the clean end is
    /// `Err(Closed)`; an end without close_notify is `Reject(Truncated)`.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, TlsError> {
        if self.plain_pos == self.plain.len() {
            if self.peer_closed {
                return Err(TlsError::Closed);
            }
            match self.drive(Want::Read)? {
                Outcome::PeerClosed if self.plain_pos == self.plain.len() => {
                    return Err(TlsError::Closed)
                }
                _ => {}
            }
        }
        let n = buf.len().min(self.plain.len() - self.plain_pos);
        buf[..n].copy_from_slice(&self.plain[self.plain_pos..self.plain_pos + n]);
        self.plain_pos += n;
        if self.plain_pos == self.plain.len() {
            self.plain.clear();
            self.plain_pos = 0;
        }
        Ok(n)
    }

    /// Encrypts up to one record of `buf`; returns how much was taken. The bytes are written to
    /// the socket as far as it takes them; the rest goes out on the next drive.
    pub fn write(&mut self, buf: &[u8]) -> Result<usize, TlsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        match self.drive(Want::Write(buf))? {
            Outcome::Wrote(n) => match self.flush() {
                Ok(()) | Err(TlsError::WouldBlock) => Ok(n),
                Err(e) => Err(e),
            },
            Outcome::PeerClosed => self.fail(TlsError::Net(NetError::Disconnected)),
            Outcome::Established | Outcome::PlainReady => Err(TlsError::WouldBlock),
        }
    }

    /// Writes what is pending. `WouldBlock` while the socket has no room.
    pub fn flush(&mut self) -> Result<(), TlsError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        while self.tx_sent < self.tx.len() {
            match self.tcp.write(&self.tx[self.tx_sent..]) {
                Ok(0) => return self.fail(TlsError::Net(NetError::Disconnected)),
                Ok(n) => self.tx_sent += n,
                Err(NetError::WouldBlock) => return Err(TlsError::WouldBlock),
                Err(e) => return self.fail(TlsError::Net(e)),
            }
        }
        self.tx.clear();
        self.tx_sent = 0;
        Ok(())
    }

    /// Sends close_notify when the session is up (best effort, no wait) and closes the socket.
    pub fn close(&mut self) {
        if self.established && self.failed.is_none() {
            let status = self.conn.process_tls_records(&mut self.rx[..]);
            if let Ok(ConnectionState::WriteTraffic(mut w)) = status.state {
                let start = self.tx.len();
                self.tx.resize(start + 64, 0);
                let n = w.queue_close_notify(&mut self.tx[start..]).unwrap_or(0);
                self.tx.truncate(start + n);
            }
            let _ = self.flush();
        }
        self.tcp.close();
    }

    fn fail<T>(&mut self, e: TlsError) -> Result<T, TlsError> {
        self.failed = Some(e.clone());
        Err(e)
    }

    /// The one loop over rustls's states: flush, let rustls consume what arrived, act on the
    /// state, read more when rustls is blocked on input.
    fn drive(&mut self, want: Want<'_>) -> Result<Outcome, TlsError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        loop {
            self.flush()?;
            let mut need_input = false;
            let mut done: Option<Outcome> = None;
            let mut err: Option<TlsError> = None;

            let status = self.conn.process_tls_records(&mut self.rx[..]);
            let discard = status.discard;
            match status.state {
                Err(e) => err = Some(TlsError::Reject(crate::reject_from_rustls(&e))),
                Ok(ConnectionState::EncodeTlsData(mut enc)) => {
                    let start = self.tx.len();
                    let mut room = 4096;
                    loop {
                        if start + room > MAX_TLS_OUT {
                            err = Some(TlsError::Reject(Reject::Oversize));
                            break;
                        }
                        self.tx.resize(start + room, 0);
                        match enc.encode(&mut self.tx[start..]) {
                            Ok(n) => {
                                self.tx.truncate(start + n);
                                break;
                            }
                            Err(EncodeError::InsufficientSize(s)) => room = s.required_size,
                            Err(EncodeError::AlreadyEncoded) => {
                                self.tx.truncate(start);
                                break;
                            }
                        }
                    }
                }
                // The encoded bytes are in `tx`, which this stream writes exactly once.
                Ok(ConnectionState::TransmitTlsData(t)) => t.done(),
                Ok(ConnectionState::BlockedHandshake) => need_input = true,
                Ok(ConnectionState::WriteTraffic(mut w)) => {
                    self.established = true;
                    match want {
                        Want::Handshake => done = Some(Outcome::Established),
                        Want::Read => need_input = true,
                        Want::Write(buf) => {
                            let chunk = &buf[..buf.len().min(MAX_PLAIN_RECORD)];
                            let start = self.tx.len();
                            let room = chunk.len() + 256;
                            if start + room > MAX_TLS_OUT {
                                // The socket has not taken enough yet: wait for it.
                                err = Some(TlsError::WouldBlock);
                            } else {
                                self.tx.resize(start + room, 0);
                                match w.encrypt(chunk, &mut self.tx[start..]) {
                                    Ok(n) => {
                                        self.tx.truncate(start + n);
                                        done = Some(Outcome::Wrote(chunk.len()));
                                    }
                                    Err(EncryptError::InsufficientSize(_)) => {
                                        self.tx.truncate(start);
                                        err = Some(TlsError::Reject(Reject::Oversize));
                                    }
                                    Err(EncryptError::EncryptExhausted) => {
                                        self.tx.truncate(start);
                                        err = Some(TlsError::Reject(Reject::Malformed));
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(ConnectionState::ReadTraffic(mut r)) => {
                    while let Some(rec) = r.next_record() {
                        match rec {
                            Ok(rec) => self.plain.extend_from_slice(rec.payload),
                            Err(e) => {
                                err = Some(TlsError::Reject(crate::reject_from_rustls(&e)));
                                break;
                            }
                        }
                    }
                    if err.is_none()
                        && matches!(want, Want::Read)
                        && self.plain_pos < self.plain.len()
                    {
                        done = Some(Outcome::PlainReady);
                    }
                }
                Ok(ConnectionState::PeerClosed) | Ok(ConnectionState::Closed) => {
                    self.peer_closed = true;
                    done = Some(Outcome::PeerClosed);
                }
                // Early data is a server-side state; anything new is refused, not guessed at.
                Ok(_) => err = Some(TlsError::Reject(Reject::Malformed)),
            }
            self.rx.drain(..discard.min(self.rx.len()));

            match err {
                Some(TlsError::WouldBlock) => return Err(TlsError::WouldBlock),
                Some(e) => return self.fail(e),
                None => {}
            }
            if let Some(outcome) = done {
                return Ok(outcome);
            }
            if need_input {
                self.fill()?;
            }
        }
    }

    /// Reads from the socket into `rx`. EOF without close_notify is `Truncated`.
    fn fill(&mut self) -> Result<(), TlsError> {
        let start = self.rx.len();
        if start + READ_CHUNK > MAX_TLS_IN {
            return self.fail(TlsError::Reject(Reject::Oversize));
        }
        self.rx.resize(start + READ_CHUNK, 0);
        let got = self.tcp.read(&mut self.rx[start..]);
        match got {
            Ok(0) | Err(NetError::Disconnected) => {
                self.rx.truncate(start);
                self.fail(TlsError::Reject(Reject::Truncated))
            }
            Ok(n) => {
                self.rx.truncate(start + n);
                Ok(())
            }
            Err(NetError::WouldBlock) => {
                self.rx.truncate(start);
                Err(TlsError::WouldBlock)
            }
            Err(e) => {
                self.rx.truncate(start);
                self.fail(TlsError::Net(e))
            }
        }
    }
}
