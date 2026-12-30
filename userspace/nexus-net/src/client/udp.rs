// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one UDP socket as a client holds it (RFC-0105 §2 "UDP socket object"): the stack
//! made both record rings (`[4096 header][rx ring][tx ring]`); the client attaches the RX ring
//! as its consumer and the TX ring as its producer — each header checked ONCE against the
//! geometry the stack granted (the header's `SIZES` word, itself checked against the object's
//! length) — and moves whole records with `records`. A record
//! that does not decode is dropped and counted, never parsed further. Every call reports
//! whether the stack must be kicked (a ring end found it asleep).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below over `HostMem` with the stack's ring ends

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, RingError, HEADER_BYTES};

use crate::layout::{
    udp as word, udp_object, udp_ring_slots, udp_sizes, UDP_PAYLOAD_MAX, UDP_SLOT_BYTES,
};
use crate::records::{self, Popped, PushError};
use crate::wire::WireAddr;

/// Records dropped in one `recv_from` before it reports `Ok(None)` (each counted).
const DROPS_PER_CALL: usize = 8;

/// One UDP socket of a session.
pub struct UdpSocket<M> {
    handle: u32,
    rx: Consumer<M>,
    tx: Producer<M>,
    dropped: u32,
    /// What the stack granted, as read once at `granted`.
    sizes: (u8, u8),
}

/// One received datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Datagram {
    pub from: WireAddr,
    /// The datagram's length (bytes beyond the caller's buffer are cut).
    pub len: usize,
}

impl<M: SharedMem + Clone> UdpSocket<M> {
    /// Attaches to the object of socket `handle`, whose rings have the sizes the stack granted:
    /// the header's `SIZES` word, read ONCE here. `Err` = the object is not that socket — the
    /// word names a size outside the contract's range or a bit it does not know, describes an
    /// object of another length than `mem`, or a ring's header does not check; no ring end is
    /// kept then.
    pub fn granted(handle: u32, mem: M) -> Result<Self, RingError> {
        let sizes = udp_sizes(mem.load32(word::SIZES), mem.len(), HEADER_BYTES);
        let (rx_log2, tx_log2) = sizes.ok_or(RingError::Range)?;
        let (rx_at, tx_at, end) =
            udp_object(rx_log2, tx_log2, HEADER_BYTES).ok_or(RingError::Range)?;
        if end > mem.len() {
            return Err(RingError::Range);
        }
        let ring = |at, log2| Ring::attach(mem.clone(), at, UDP_SLOT_BYTES, udp_ring_slots(log2));
        let rx = ring(rx_at, rx_log2)?.into_consumer();
        let tx = ring(tx_at, tx_log2)?.into_producer();
        Ok(Self { handle, rx, tx, dropped: 0, sizes: (rx_log2, tx_log2) })
    }

    /// `(rx_log2, tx_log2)` the stack granted: what was asked for, or less.
    pub fn sizes(&self) -> (u8, u8) {
        self.sizes
    }

    /// The stack's handle.
    pub fn handle(&self) -> u32 {
        self.handle
    }

    /// Queues one datagram to `to`. `Ok(kick)`; `Err(Full)` = wait for room (`WRITABLE` is not
    /// raised for UDP: retry after the next `READABLE`/any event of the socket or a kick).
    pub fn send_to(&mut self, to: WireAddr, payload: &[u8]) -> Result<bool, PushError> {
        records::push(&mut self.tx, to, payload)
    }

    /// The next datagram into `out`. `Ok((None, kick))` = nothing (more) there.
    pub fn recv_from(&mut self, out: &mut [u8]) -> Result<(Option<Datagram>, bool), RingError> {
        let mut scratch = [0u8; UDP_PAYLOAD_MAX];
        let mut kick = false;
        for _ in 0..DROPS_PER_CALL {
            match records::pop(&mut self.rx, &mut scratch)? {
                Popped::Empty => return Ok((None, kick)),
                Popped::Record { addr, len, notify } => {
                    let n = len.min(out.len());
                    out[..n].copy_from_slice(&scratch[..n]);
                    return Ok((Some(Datagram { from: addr, len }), kick | notify));
                }
                Popped::Dropped { notify } => {
                    self.dropped = self.dropped.wrapping_add(1);
                    kick |= notify;
                }
            }
        }
        Ok((None, kick))
    }

    /// Records that did not decode, so far.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

#[cfg(all(test, nexus_env = "host"))]
mod tests {
    use super::*;
    use crate::layout::sizes_word;
    use nexus_driverkit::shared_ring::HostMem;

    const LOG2: u8 = 12;

    /// The stack's side: makes the object's two rings (RX it produces, TX it consumes).
    fn stack(mem: &HostMem) -> (Producer<&HostMem>, Consumer<&HostMem>) {
        let (rx_at, tx_at, _) = udp_object(LOG2, LOG2, HEADER_BYTES).expect("geometry");
        let ring = |at| Ring::init(mem, at, UDP_SLOT_BYTES, udp_ring_slots(LOG2)).expect("init");
        (ring(rx_at).into_producer(), ring(tx_at).into_consumer())
    }

    /// An object as the stack makes it: zeroed, with the sizes it granted.
    fn object() -> HostMem {
        let mem = HostMem::new(udp_object(LOG2, LOG2, HEADER_BYTES).expect("geometry").2);
        mem.store32(word::SIZES, sizes_word(LOG2, LOG2));
        mem
    }

    #[test]
    fn a_datagram_crosses_both_rings() {
        let mem = object();
        let (mut stack_rx, mut stack_tx) = stack(&mem);
        let mut sock = UdpSocket::granted(5, &mem).expect("attach");
        assert_eq!(sock.sizes(), (LOG2, LOG2));
        let dns = WireAddr { ip: [10, 0, 2, 3], port: 53 };
        sock.send_to(dns, b"query").expect("send");
        let mut buf = [0u8; UDP_PAYLOAD_MAX];
        match records::pop(&mut stack_tx, &mut buf).expect("pop") {
            Popped::Record { addr, len, .. } => {
                assert_eq!((addr, &buf[..len]), (dns, &b"query"[..]))
            }
            other => panic!("stack saw {other:?}"),
        }
        records::push(&mut stack_rx, dns, b"answer").expect("push");
        let mut out = [0u8; 16];
        let (got, _) = sock.recv_from(&mut out).expect("recv");
        assert_eq!(got, Some(Datagram { from: dns, len: 6 }));
        assert_eq!(&out[..6], b"answer");
        assert_eq!(sock.recv_from(&mut out).expect("recv").0, None);
    }

    #[test]
    fn test_reject_an_object_that_is_not_its_granted_sizes() {
        // Sizes whose rings would lie past the mapping.
        let small = HostMem::new(4096);
        small.store32(word::SIZES, sizes_word(LOG2, LOG2));
        assert_eq!(UdpSocket::granted(1, &small).err(), Some(RingError::Range));
        let mem = object();
        // No rings made by the stack: the header does not check.
        assert_eq!(UdpSocket::granted(1, &mem).err(), Some(RingError::BadHeader));
        // Nobody wrote the word; out of range; a reserved bit; a valid pair of another length.
        for bad in [
            0,
            sizes_word(11, LOG2),
            sizes_word(LOG2, 21),
            sizes_word(LOG2, LOG2) | 1 << 16,
            sizes_word(LOG2 + 1, LOG2),
            sizes_word(20, 20),
        ] {
            let _ = stack(&mem);
            mem.store32(word::SIZES, bad);
            assert_eq!(UdpSocket::granted(1, &mem).err(), Some(RingError::Range), "{bad:#x}");
        }
    }
}
