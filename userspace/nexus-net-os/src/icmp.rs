// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `PING` (RFC-0105 §2): an ICMP echo with a give-up time; the result is an event —
//! the round trip in µs, or `layout::PING_LOST` when no answer came in time. A ping's give-up
//! is part of the engine's ONE deadline (`Engine::next_deadline_ns`), not a timer of its own.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (a ping answered by the peer stack, one lost)
//!
//! INVARIANTS: at most [`MAX_PINGS`] outstanding (one more is refused, not queued); a reply
//! counts only when its source, identifier and sequence match an outstanding ping, so a
//! forged or late reply changes nothing; every ping ends in exactly one event.

use alloc::vec;
use alloc::vec::Vec;

use nexus_net::layout::PING_LOST;
use smoltcp::iface::SocketHandle;
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::icmp;
use smoltcp::wire::{Icmpv4Packet, Icmpv4Repr, IpAddress, Ipv4Address};

use crate::engine::{Which, SETS};
use crate::tcp::Sockets;

/// Pings outstanding at once.
pub const MAX_PINGS: usize = 16;
const IDENT: u16 = 0x4E58;
const PAYLOAD: &[u8] = b"open-nexus-ping!";

/// Why a ping was not started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingError {
    /// [`MAX_PINGS`] are outstanding.
    Busy,
}

/// A finished ping: the caller's tag, the sequence, the round trip in µs or [`PING_LOST`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PingDone {
    pub tag: u32,
    pub seq: u16,
    pub rtt_us: u32,
}

struct Ping {
    tag: u32,
    seq: u16,
    to: [u8; 4],
    which: Which,
    sent_ns: Option<u64>,
    give_up_ns: u64,
}

/// The outstanding pings and the ICMP socket of each interface (made at the first ping).
#[derive(Default)]
pub struct Pings {
    handles: [Option<SocketHandle>; SETS],
    out: Vec<Ping>,
}

impl Pings {
    /// Starts a ping of `to` over `which`; it gives up `give_up_ns` after `now_ns`.
    pub(crate) fn start(
        &mut self,
        to: [u8; 4],
        which: Which,
        seq: u16,
        tag: u32,
        now_ns: u64,
        give_up_ns: u64,
    ) -> Result<(), PingError> {
        if self.out.len() >= MAX_PINGS {
            return Err(PingError::Busy);
        }
        let give_up_ns = now_ns.saturating_add(give_up_ns);
        self.out.push(Ping { tag, seq, to, which, sent_ns: None, give_up_ns });
        Ok(())
    }

    /// The earliest give-up, if a ping is outstanding.
    pub(crate) fn next_deadline_ns(&self) -> Option<u64> {
        self.out.iter().map(|p| p.give_up_ns).min()
    }

    /// Before the poll: echo requests for pings not sent yet. Returns how many went out.
    pub(crate) fn before_poll(&mut self, sets: &mut [Sockets; SETS], now_ns: u64) -> u32 {
        let mut sent = 0;
        for p in self.out.iter_mut().filter(|p| p.sent_ns.is_none()) {
            let i = p.which.idx();
            let handle = *self.handles[i].get_or_insert_with(|| {
                let buf =
                    || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0; 512]);
                let mut s = icmp::Socket::new(buf(), buf());
                let _ = s.bind(icmp::Endpoint::Ident(IDENT));
                sets[i].add(s)
            });
            let Some(s) = sets[i].get_mut::<icmp::Socket>(handle) else { continue };
            let repr = Icmpv4Repr::EchoRequest { ident: IDENT, seq_no: p.seq, data: PAYLOAD };
            let to = IpAddress::Ipv4(Ipv4Address::from(p.to));
            if let Ok(buf) = s.send(repr.buffer_len(), to) {
                repr.emit(&mut Icmpv4Packet::new_unchecked(buf), &ChecksumCapabilities::default());
                p.sent_ns = Some(now_ns);
                sent += 1;
            }
        }
        sent
    }

    /// After the poll: replies matched, give-ups taken; `on` hears each finished ping.
    pub(crate) fn after_poll(
        &mut self,
        sets: &mut [Sockets; SETS],
        now_ns: u64,
        on: &mut dyn FnMut(PingDone),
    ) {
        for (i, handle) in self.handles.iter().enumerate() {
            let Some(s) = handle.and_then(|h| sets[i].get_mut::<icmp::Socket>(h)) else { continue };
            while let Ok((payload, from)) = s.recv() {
                let Ok(packet) = Icmpv4Packet::new_checked(payload) else { continue };
                let Ok(Icmpv4Repr::EchoReply { ident: IDENT, seq_no, .. }) =
                    Icmpv4Repr::parse(&packet, &ChecksumCapabilities::default())
                else {
                    continue;
                };
                let IpAddress::Ipv4(from) = from;
                let found = self.out.iter().position(|p| {
                    p.seq == seq_no
                        && p.to == from.octets()
                        && p.which.idx() == i
                        && p.sent_ns.is_some()
                });
                if let Some(at) = found {
                    let p = self.out.swap_remove(at);
                    let rtt = now_ns.saturating_sub(p.sent_ns.unwrap_or(now_ns)) / 1000;
                    let rtt_us = u32::try_from(rtt).unwrap_or(PING_LOST - 1).min(PING_LOST - 1);
                    on(PingDone { tag: p.tag, seq: p.seq, rtt_us });
                }
            }
        }
        let mut k = 0;
        while k < self.out.len() {
            if self.out[k].give_up_ns <= now_ns {
                let p = self.out.swap_remove(k);
                on(PingDone { tag: p.tag, seq: p.seq, rtt_us: PING_LOST });
            } else {
                k += 1;
            }
        }
    }
}
