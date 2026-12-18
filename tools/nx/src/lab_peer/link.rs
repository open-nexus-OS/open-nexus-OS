// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — one session with the pinned device and the mux over it (TASK-0331
//! P1; the desk-side counterpart of dsoftbusd's `os/sessions.rs` slot and `os/streams.rs`). The
//! session's one ordered byte stream carries mux frames; this module moves bytes transport →
//! frames → mux and back, and serves the streams the device opens. This node has ONE service
//! behind it — the `bus/diag` sink, the core's own definition — and fakes no other: a stream of
//! the wrong parity is reset `protocol`, any other name `unknown_service`.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (two nodes over loopback sockets, both dial directions)

use std::net::SocketAddrV4;

use dsoftbus_core::diag::{decode_answer, Sink};
use dsoftbus_core::discovery::DeviceId;
use dsoftbus_core::mux_v2::wire::{decode_frame, encode_frame, Decoded, MAX_FRAME_BYTES};
use dsoftbus_core::mux_v2::{
    rst_reason, MuxHostEndpoint, MuxWireEvent, PriorityClass, SendBudgetOutcome, StreamId,
    StreamState,
};
use dsoftbus_core::transport::{Session, MAX_DATAGRAM};

use super::io::Io;
use super::summary::Served;

/// The stream-name prefix of the diag sink (RFC-0128 §7).
pub(crate) const DIAG: &str = "bus/diag";
/// Transport bytes held unframed at most: one whole frame and the next one's start.
const RX_CAP: usize = 2 * MAX_FRAME_BYTES;
/// Encoded frames held for the transport at most before the mux is drained again.
const TX_HIGH: usize = 16 * 1024;
/// Streams served at once (`RST{busy}` above).
const MAX_SERVING: usize = 16;

/// The name of this node's `n`-th stream to the service `prefix`.
pub(crate) fn stream_name(prefix: &str, n: u32) -> String {
    format!("{prefix}#{n:x}")
}

/// `true` if `name` is `<prefix>#<1..=8 lowercase hex>`.
fn names(name: &str, prefix: &str) -> bool {
    name.split_once('#').is_some_and(|(p, counter)| {
        p == prefix
            && (1..=8).contains(&counter.len())
            && counter.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// One diag stream this node serves.
struct Serving {
    sid: StreamId,
    pri: PriorityClass,
    sink: Sink,
    /// The answer not yet queued (credit).
    pending: Option<Vec<u8>>,
    answered: bool,
}

/// The session with the pinned device.
pub(crate) struct Link {
    pub(crate) id: DeviceId,
    pub(crate) key: [u8; 32],
    pub(crate) addr: SocketAddrV4,
    /// This node dialed (it opens odd stream ids).
    pub(crate) initiator: bool,
    pub(crate) session: Box<Session>,
    /// Exists only once the session is established AND bound to the admitted peer.
    pub(crate) mux: Option<MuxHostEndpoint>,
    tx: Vec<u8>,
    rx: Vec<u8>,
    serving: Vec<Serving>,
    next_stream: u32,
    /// When the session was created (the handshake's start).
    pub(crate) since: u64,
}

impl Link {
    pub(crate) fn new(
        id: DeviceId,
        key: [u8; 32],
        addr: SocketAddrV4,
        initiator: bool,
        session: Session,
        now: u64,
    ) -> Self {
        Self {
            id,
            key,
            addr,
            initiator,
            session: Box::new(session),
            mux: None,
            tx: Vec::new(),
            rx: Vec::new(),
            serving: Vec::new(),
            next_stream: if initiator { 1 } else { 2 },
            since: now,
        }
    }

    pub(crate) fn is_up(&self) -> bool {
        self.mux.is_some() && !self.session.is_closed()
    }

    /// The next stream id this node opens (initiator odd, responder even).
    pub(crate) fn next_stream_id(&mut self) -> Option<StreamId> {
        let id = StreamId::new(self.next_stream)?;
        self.next_stream = self.next_stream.checked_add(2)?;
        Some(id)
    }

    /// Transport bytes → mux frames → the mux. A byte stream the codec cannot frame closes the
    /// session; a frame the mux refuses resets only its stream.
    pub(crate) fn ingest(&mut self) {
        let Some(mux) = self.mux.as_mut() else { return };
        let mut buf = [0u8; 2048];
        loop {
            let mut moved = false;
            while self.rx.len() < RX_CAP && self.session.readable() > 0 {
                let room = (RX_CAP - self.rx.len()).min(buf.len());
                let n = self.session.read(&mut buf[..room]);
                if n == 0 {
                    break;
                }
                self.rx.extend_from_slice(&buf[..n]);
                moved = true;
            }
            loop {
                match decode_frame(&self.rx) {
                    Ok(Decoded::Frame { event, consumed }) => {
                        let (sid, pri, is_open) = ids(&event);
                        if mux.ingest(event).is_err()
                            && (is_open || mux.stream_state(sid).is_some())
                        {
                            mux.reset_rejected(sid, pri);
                        }
                        self.rx.drain(..consumed);
                        moved = true;
                    }
                    Ok(Decoded::ResetStream { stream_id, priority, consumed, .. }) => {
                        mux.reset_rejected(stream_id, priority);
                        self.rx.drain(..consumed);
                        moved = true;
                    }
                    Ok(Decoded::Incomplete) => break,
                    Err(_) => {
                        self.session.close();
                        self.rx.clear();
                        return;
                    }
                }
            }
            if !moved || self.session.readable() == 0 {
                return;
            }
        }
    }

    /// The streams the device opened: the diag sink is served, everything else is reset with
    /// its reason (bytes already sent are dropped unread).
    pub(crate) fn accept(&mut self, served: &mut Served) {
        let opener_is_initiator = !self.initiator;
        let Some(mux) = self.mux.as_mut() else { return };
        while let Some(acc) = mux.accept_stream() {
            let reason = if (acc.stream_id.get() % 2 == 1) != opener_is_initiator {
                Some(rst_reason::PROTOCOL)
            } else if !names(acc.name.as_str(), DIAG) {
                Some(rst_reason::UNKNOWN_SERVICE)
            } else if self.serving.len() >= MAX_SERVING {
                Some(rst_reason::BUSY)
            } else {
                None
            };
            match reason {
                None => self.serving.push(Serving {
                    sid: acc.stream_id,
                    pri: acc.priority,
                    sink: Sink::new(),
                    pending: None,
                    answered: false,
                }),
                Some(reason) => {
                    let mut unread = [0u8; 1024];
                    while mux.read(acc.stream_id, &mut unread).is_ok_and(|n| n > 0) {}
                    let _ = mux.reset_stream_with_reason(acc.stream_id, acc.priority, reason);
                    let _ = mux.release_stream(acc.stream_id);
                    served.refused_streams = served.refused_streams.saturating_add(1);
                }
            }
        }
    }

    /// Moves every served stream on: bytes into the sink, the answer after the opener's FIN,
    /// the stream forgotten when it ended. `true` when a sink was answered in this call.
    pub(crate) fn serve(&mut self, served: &mut Served) -> bool {
        let Some(mux) = self.mux.as_mut() else { return false };
        let mut answered_now = false;
        self.serving.retain_mut(|st| {
            match mux.stream_state(st.sid) {
                None => return false,
                Some(StreamState::Reset) => {
                    let _ = mux.release_stream(st.sid);
                    return false;
                }
                Some(StreamState::Closed) if st.answered => {
                    let _ = mux.release_stream(st.sid);
                    return false;
                }
                _ => {}
            }
            let mut buf = [0u8; 4096];
            while mux.readable(st.sid) > 0 {
                match mux.read(st.sid, &mut buf) {
                    Ok(n) if n > 0 => st.sink.feed(&buf[..n]),
                    _ => break,
                }
            }
            let fin = matches!(mux.stream_state(st.sid), Some(StreamState::HalfClosedRemote));
            if fin && !st.answered && st.pending.is_none() {
                let answer = st.sink.answer();
                if let Some((count, ok)) = decode_answer(&answer) {
                    served.diag_bytes = count;
                    served.diag_ok = ok;
                }
                st.pending = Some(answer.to_vec());
            }
            if let Some(answer) = st.pending.take() {
                match mux.send_data(st.sid, st.pri, &answer) {
                    Ok(SendBudgetOutcome::Sent { .. }) => {
                        let _ = mux.close_stream(st.sid, st.pri);
                        st.answered = true;
                        answered_now = true;
                    }
                    Ok(SendBudgetOutcome::WouldBlock { .. }) => st.pending = Some(answer),
                    Err(_) => {
                        let _ = mux.reset_stream_with_reason(st.sid, st.pri, rst_reason::PROTOCOL);
                    }
                }
            }
            true
        });
        answered_now
    }

    /// The mux's queued frames → bytes → the transport, as far as its send buffer takes them.
    pub(crate) fn flush(&mut self) {
        let Some(mux) = self.mux.as_mut() else { return };
        if self.tx.len() < TX_HIGH {
            for ev in mux.drain_outbound() {
                if encode_frame(&ev, &mut self.tx).is_err() {
                    self.session.close();
                    return;
                }
            }
        }
        if !self.tx.is_empty() && self.session.send_room() > 0 {
            let n = self.session.write(&self.tx);
            self.tx.drain(..n);
        }
    }

    /// `true` while frames wait for the transport (the pump runs again).
    pub(crate) fn has_backlog(&self) -> bool {
        !self.tx.is_empty() && self.session.send_room() > 0
    }

    /// Every datagram the session owes, to the device's session endpoint.
    pub(crate) fn transmit(&mut self, io: &Io, now: u64) {
        let mut out = [0u8; MAX_DATAGRAM];
        while let Some(n) = self.session.poll_transmit(now, &mut out) {
            io.send_session(self.addr, &out[..n]);
        }
    }
}

fn ids(ev: &MuxWireEvent) -> (StreamId, PriorityClass, bool) {
    match ev {
        MuxWireEvent::Open { stream_id, priority, .. } => (*stream_id, *priority, true),
        MuxWireEvent::OpenAck { stream_id, priority }
        | MuxWireEvent::Data { stream_id, priority, .. }
        | MuxWireEvent::WindowUpdate { stream_id, priority, .. }
        | MuxWireEvent::Rst { stream_id, priority }
        | MuxWireEvent::RstWithReason { stream_id, priority, .. }
        | MuxWireEvent::Close { stream_id, priority } => (*stream_id, *priority, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_name_is_prefix_and_counter() {
        assert_eq!(stream_name(DIAG, 0x1f), "bus/diag#1f");
        assert!(names("bus/diag#1f", DIAG));
        for bad in ["bus/diag", "bus/diag#", "bus/diag#1F", "bus/diag#123456789", "samgr#1"] {
            assert!(!names(bad, DIAG), "{bad}");
        }
    }
}
