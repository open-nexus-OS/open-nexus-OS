// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: UDP records over an RFC-0125 ring (RFC-0105 §2, the UDP socket object): one record
//! is a 24-byte header `{len:u16, kind:u8, flags:u8, port:u16, 0:u16, addr[16]}` plus the
//! payload, padded to the ring's 8-byte slots, written slot by slot and published WHOLE (one
//! `publish` per record), so a consumer never sees half a record. The ring API copies per slot,
//! so a record may wrap physically — no pad record is needed (kind 0 stays reserved and is
//! skipped). UDP copies twice per direction by contract (the stack library picks its own TX
//! slot, M3); these records are the client-side copy.
//!
//! The reader trusts nothing: a length beyond the limit or beyond what was published, an
//! unknown kind or a dirty reserved field drops what is available and counts it
//! (`test_reject_udp_record_len_beyond_ring`) — the ring stays usable, the writer damaged only
//! its own stream.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below over `HostMem` (round trip, wrap, every reject)

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Producer, RingError};

use crate::layout::{udp_record_slots, UDP_PAYLOAD_MAX, UDP_RECORD_HEADER, UDP_SLOT_BYTES};
use crate::wire::WireAddr;

const KIND_PAD: u8 = 0;
const KIND_V4: u8 = 4;

/// Why a record was not written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    /// Not enough free slots now: wait for space (the ring's `wait_space_arm`).
    Full,
    /// The payload is above [`UDP_PAYLOAD_MAX`].
    TooBig,
    /// The peer broke the ring.
    Ring(RingError),
}

/// What the reader found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popped {
    /// Nothing published.
    Empty,
    /// One record: the peer's address and the payload length in `out`.
    Record { addr: WireAddr, len: usize, notify: bool },
    /// What was available was not a record and was dropped (counted by the caller).
    Dropped { notify: bool },
}

/// Writes one record and publishes it; `Ok(true)` = the consumer sleeps, send one notify.
pub fn push<M: SharedMem>(
    ring: &mut Producer<M>,
    addr: WireAddr,
    payload: &[u8],
) -> Result<bool, PushError> {
    if payload.len() > UDP_PAYLOAD_MAX {
        return Err(PushError::TooBig);
    }
    let need = udp_record_slots(payload.len());
    if ring.free().map_err(PushError::Ring)? < need {
        return Err(PushError::Full);
    }
    let mut header = [0u8; UDP_RECORD_HEADER];
    header[0..2].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    header[2] = KIND_V4;
    header[4..6].copy_from_slice(&addr.port.to_le_bytes());
    header[8..12].copy_from_slice(&addr.ip);
    // The record as a stream of slots: header, then payload, zero-padded.
    let total = UDP_RECORD_HEADER + payload.len();
    let mut slot = [0u8; UDP_SLOT_BYTES];
    for i in 0..need {
        let at = i as usize * UDP_SLOT_BYTES;
        for (k, b) in slot.iter_mut().enumerate() {
            let pos = at + k;
            *b = match pos {
                p if p < UDP_RECORD_HEADER => header[p],
                p if p < total => payload[p - UDP_RECORD_HEADER],
                _ => 0,
            };
        }
        ring.slot_write(i, &slot).map_err(PushError::Ring)?;
    }
    ring.publish(need).map_err(PushError::Ring)
}

/// Reads the next record's payload into `out` (at least [`UDP_PAYLOAD_MAX`] bytes) and gives
/// its slots back.
pub fn pop<M: SharedMem>(ring: &mut Consumer<M>, out: &mut [u8]) -> Result<Popped, RingError> {
    let available = ring.available()?;
    if available == 0 {
        return Ok(Popped::Empty);
    }
    let head_slots = (UDP_RECORD_HEADER / UDP_SLOT_BYTES) as u32;
    let mut header = [0u8; UDP_RECORD_HEADER];
    let parsed = if available >= head_slots {
        for i in 0..head_slots {
            let at = i as usize * UDP_SLOT_BYTES;
            ring.slot_read(i, &mut header[at..at + UDP_SLOT_BYTES])?;
        }
        parse_header(&header)
    } else {
        None
    };
    let Some((kind, len, addr)) = parsed else {
        return Ok(Popped::Dropped { notify: ring.consume(available)? });
    };
    let need = udp_record_slots(len);
    if need > available || out.len() < len {
        // A record is published whole: a shorter publication is not a record.
        return Ok(Popped::Dropped { notify: ring.consume(available)? });
    }
    if kind == KIND_PAD {
        return Ok(Popped::Dropped { notify: ring.consume(need)? });
    }
    let mut slot = [0u8; UDP_SLOT_BYTES];
    let total = UDP_RECORD_HEADER + len;
    for i in head_slots..need {
        ring.slot_read(i, &mut slot)?;
        let at = i as usize * UDP_SLOT_BYTES;
        for (k, b) in slot.iter().enumerate() {
            let pos = at + k;
            if pos < total {
                out[pos - UDP_RECORD_HEADER] = *b;
            }
        }
    }
    let notify = ring.consume(need)?;
    Ok(Popped::Record { addr, len, notify })
}

/// What the next record is, without taking it: the reader validates the header exactly as
/// [`pop`] does, so a sender that needs the destination before it has a slot (the stack
/// library's UDP send) copies the payload once, straight into that slot, with [`pop`] after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Peeked {
    /// Nothing published.
    Empty,
    /// The next record's destination and payload length; still in the ring.
    Record { addr: WireAddr, len: usize },
    /// What was available was not a record and was dropped (counted by the caller).
    Dropped { notify: bool },
}

/// Looks at the next record's header; drops what is not a record (as [`pop`] would).
pub fn peek<M: SharedMem>(ring: &mut Consumer<M>) -> Result<Peeked, RingError> {
    let available = ring.available()?;
    if available == 0 {
        return Ok(Peeked::Empty);
    }
    let head_slots = (UDP_RECORD_HEADER / UDP_SLOT_BYTES) as u32;
    let mut header = [0u8; UDP_RECORD_HEADER];
    let parsed = if available >= head_slots {
        for i in 0..head_slots {
            let at = i as usize * UDP_SLOT_BYTES;
            ring.slot_read(i, &mut header[at..at + UDP_SLOT_BYTES])?;
        }
        parse_header(&header)
    } else {
        None
    };
    match parsed {
        Some((KIND_V4, len, addr)) if udp_record_slots(len) <= available => {
            Ok(Peeked::Record { addr, len })
        }
        Some((KIND_PAD, len, _)) if udp_record_slots(len) <= available => {
            Ok(Peeked::Dropped { notify: ring.consume(udp_record_slots(len))? })
        }
        _ => Ok(Peeked::Dropped { notify: ring.consume(available)? }),
    }
}

/// Gives back the next record unread — one [`peek`] reported (`len` from it); `true` = the
/// producer sleeps for space, send one notify.
pub fn skip<M: SharedMem>(ring: &mut Consumer<M>, len: usize) -> Result<bool, RingError> {
    ring.consume(udp_record_slots(len))
}

/// `(kind, len, addr)` of a header copy, `None` when any field is out of the contract.
fn parse_header(h: &[u8; UDP_RECORD_HEADER]) -> Option<(u8, usize, WireAddr)> {
    let len = usize::from(u16::from_le_bytes([h[0], h[1]]));
    let kind = h[2];
    let clean = h[3] == 0 && h[6..8] == [0, 0] && h[12..] == [0u8; 12];
    if !clean || len > UDP_PAYLOAD_MAX || (kind != KIND_V4 && kind != KIND_PAD) {
        return None;
    }
    let addr = WireAddr { ip: [h[8], h[9], h[10], h[11]], port: u16::from_le_bytes([h[4], h[5]]) };
    Some((kind, len, addr))
}

#[cfg(all(test, nexus_env = "host"))]
mod tests {
    use super::*;
    use nexus_driverkit::shared_ring::{ring_bytes, HostMem, Ring};
    use std::sync::Arc;

    fn pair(slots: u32) -> (Producer<Arc<HostMem>>, Consumer<Arc<HostMem>>) {
        let bytes = ring_bytes(UDP_SLOT_BYTES, slots).expect("ring size");
        let mem = Arc::new(HostMem::new(bytes));
        let p = Ring::init(mem.clone(), 0, UDP_SLOT_BYTES, slots).expect("init").into_producer();
        let c = Ring::attach(mem, 0, UDP_SLOT_BYTES, slots).expect("attach").into_consumer();
        (p, c)
    }

    const PEER: WireAddr = WireAddr { ip: [10, 0, 2, 2], port: 53 };

    #[test]
    fn records_round_trip_and_wrap() {
        let (mut p, mut c) = pair(64);
        let mut out = [0u8; UDP_PAYLOAD_MAX];
        for round in 0..20u8 {
            let payload: Vec<u8> =
                (0..(round as usize * 17 % 200)).map(|i| i as u8 ^ round).collect();
            assert!(push(&mut p, PEER, &payload).is_ok());
            match pop(&mut c, &mut out).expect("pop") {
                Popped::Record { addr, len, .. } => {
                    assert_eq!(addr, PEER);
                    assert_eq!(&out[..len], &payload[..]);
                }
                other => panic!("expected a record, got {other:?}"),
            }
        }
        assert_eq!(pop(&mut c, &mut out), Ok(Popped::Empty));
    }

    #[test]
    fn a_full_ring_refuses_and_a_big_payload_is_refused() {
        let (mut p, _c) = pair(16);
        assert_eq!(push(&mut p, PEER, &[0u8; 200]), Err(PushError::Full));
        assert_eq!(push(&mut p, PEER, &[0u8; UDP_PAYLOAD_MAX + 1]), Err(PushError::TooBig));
    }

    #[test]
    fn test_reject_udp_record_len_beyond_ring() {
        let (mut p, mut c) = pair(16);
        // A header claiming 1000 bytes while only its own three slots are published.
        let mut h = [0u8; UDP_RECORD_HEADER];
        h[0..2].copy_from_slice(&1000u16.to_le_bytes());
        h[2] = KIND_V4;
        for i in 0..3 {
            p.slot_write(i, &h[i as usize * 8..i as usize * 8 + 8]).expect("write");
        }
        p.publish(3).expect("publish");
        let mut out = [0u8; UDP_PAYLOAD_MAX];
        assert!(matches!(pop(&mut c, &mut out), Ok(Popped::Dropped { .. })));
        assert_eq!(pop(&mut c, &mut out), Ok(Popped::Empty));
    }

    #[test]
    fn test_reject_udp_record_of_unknown_kind_or_dirty_reserved() {
        for (at, value) in [(2usize, 6u8), (3, 1), (6, 1), (20, 1)] {
            let (mut p, mut c) = pair(16);
            let mut h = [0u8; UDP_RECORD_HEADER];
            h[2] = KIND_V4;
            h[at] = value;
            for i in 0..3 {
                p.slot_write(i, &h[i as usize * 8..i as usize * 8 + 8]).expect("write");
            }
            p.publish(3).expect("publish");
            let mut out = [0u8; UDP_PAYLOAD_MAX];
            assert!(matches!(pop(&mut c, &mut out), Ok(Popped::Dropped { .. })), "field {at}");
        }
    }

    #[test]
    fn peek_names_the_record_and_leaves_it_for_pop_or_skip() {
        let (mut p, mut c) = pair(64);
        push(&mut p, PEER, b"hello").expect("push");
        push(&mut p, PEER, b"second").expect("push");
        assert_eq!(peek(&mut c), Ok(Peeked::Record { addr: PEER, len: 5 }));
        assert_eq!(peek(&mut c), Ok(Peeked::Record { addr: PEER, len: 5 }));
        let mut out = [0u8; UDP_PAYLOAD_MAX];
        assert!(matches!(pop(&mut c, &mut out), Ok(Popped::Record { len: 5, .. })));
        assert_eq!(&out[..5], b"hello");
        assert_eq!(peek(&mut c), Ok(Peeked::Record { addr: PEER, len: 6 }));
        assert!(skip(&mut c, 6).is_ok());
        assert_eq!(peek(&mut c), Ok(Peeked::Empty));
    }

    #[test]
    fn test_reject_peek_of_a_record_beyond_what_was_published() {
        let (mut p, mut c) = pair(16);
        let mut h = [0u8; UDP_RECORD_HEADER];
        h[0..2].copy_from_slice(&500u16.to_le_bytes());
        h[2] = KIND_V4;
        for i in 0..3 {
            p.slot_write(i, &h[i as usize * 8..i as usize * 8 + 8]).expect("write");
        }
        p.publish(3).expect("publish");
        assert!(matches!(peek(&mut c), Ok(Peeked::Dropped { .. })));
        assert_eq!(peek(&mut c), Ok(Peeked::Empty));
    }
}
