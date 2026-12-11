// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The client of dsoftbusd's LOCAL API (RFC-0128 §7, TASK-0331 P0 S9): one `call` —
//! request `[D, S, 2, op, body…]`, answer `[D, S, 2, op|0x80, status, body…]` on the harness's
//! moved reply capability (`exchange::call_matching`, one call outstanding at a time; the answer
//! or dsoftbusd's death ends it, a remote call is bounded by dsoftbusd's own give-up) — and one
//! typed helper per op. Every answer body is parsed with checked slices: a short, long or
//! foreign answer is `BusErr::Malformed`, never a panic.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`, both nodes)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

extern crate alloc;

use alloc::vec::Vec;

use nexus_service_topology::slots::selftest_client::REPLY;

use crate::os_lite::ipc::clients::cached_dsoftbusd_client;

const MAGIC: [u8; 3] = [b'D', b'S', 2];

pub(crate) mod op {
    pub(crate) const PEERS: u8 = 1;
    pub(crate) const RESOLVE: u8 = 2;
    pub(crate) const BUNDLE_LIST: u8 = 3;
    pub(crate) const PKGFS: u8 = 4;
    pub(crate) const STATEFS: u8 = 5;
    pub(crate) const DIAG: u8 = 6;
    pub(crate) const PING: u8 = 7;
    pub(crate) const OBS_LOGS: u8 = 8;
    pub(crate) const OBS_METRICS: u8 = 9;
    pub(crate) const TRACE: u8 = 10;
    pub(crate) const STATS: u8 = 11;
}

const STATUS_OK: u8 = 0;
const STATUS_REFUSED: u8 = 5;

/// `REFUSED` reasons (`mux_v2::rst_reason`).
pub(crate) mod reason {
    pub(crate) const ACL: u8 = 2;
    pub(crate) const RATE_LIMIT: u8 = 3;
}

/// The largest answer: an obs page (≤ 4096 B) behind its header, with room to spare.
const ANSWER_MAX: usize = 8 * 1024 + 16;
/// The largest inner frame the API carries (PK, statefs, obs query).
const INNER_MAX: usize = 1024;
/// The largest service name (RESOLVE, TRACE).
const NAME_MAX: usize = 48;

/// Why a call did not answer OK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BusErr {
    /// No route to dsoftbusd, or the exchange failed (dsoftbusd gone).
    Ipc,
    /// The answer's body did not have the op's shape (or the request could not be built).
    Malformed,
    /// A status other than OK and REFUSED (FAIL, BUSY, NO_PEER, MALFORMED, UNSUPPORTED).
    Status(u8),
    /// `REFUSED` with its reason byte (0 when the answer carried none).
    Refused(u8),
}

/// One call: the OK answer's body, or why there was none.
pub(crate) fn call(opc: u8, body: &[u8]) -> Result<Vec<u8>, BusErr> {
    let send = cached_dsoftbusd_client().map_err(|_| BusErr::Ipc)?.slots().0;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&MAGIC);
    frame.push(opc);
    frame.extend_from_slice(body);
    let mut out = alloc::vec![0u8; ANSWER_MAX];
    let (status, rest) =
        nexus_ipc::exchange::call_matching(send, REPLY, &frame, &mut out, |rsp| match rsp {
            [m0, m1, m2, o, st, rest @ ..] if [*m0, *m1, *m2] == MAGIC && *o == opc | 0x80 => {
                Some((*st, rest.to_vec()))
            }
            _ => None,
        })
        .map_err(|_| BusErr::Ipc)?;
    let r = match status {
        STATUS_OK => Ok(rest),
        STATUS_REFUSED => Err(BusErr::Refused(rest.first().copied().unwrap_or(0))),
        other => Err(BusErr::Status(other)),
    };
    // Insight for a red 2-VM run: which op answered what (an op and a status, nothing else).
    if let Err(e) = &r {
        crate::markers::emit_line(&alloc::format!("selftest-client: bus call op={opc} {e:?}"));
    }
    r
}

/// A little-endian reader over an answer body: every take is checked.
struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BusErr> {
        if self.0.len() < n {
            return Err(BusErr::Malformed);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, BusErr> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Result<u16, BusErr> {
        let mut a = [0u8; 2];
        a.copy_from_slice(self.take(2)?);
        Ok(u16::from_le_bytes(a))
    }

    fn u32(&mut self) -> Result<u32, BusErr> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(a))
    }

    fn u64(&mut self) -> Result<u64, BusErr> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }

    /// Nothing may follow the op's shape.
    fn end(self) -> Result<(), BusErr> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(BusErr::Malformed)
        }
    }
}

/// The `PEERS` answer as the selftest reads it: announces refused by admission (acl) and the
/// device ids of the live admitted peers in table order (the index is the API's `peer`).
/// `{ip, port, flags}` of each entry and the rate/MSG1 counters are length-checked and skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Peers {
    pub(crate) refused_acl: u32,
    pub(crate) refused_rate: u32,
    pub(crate) msg1_refused: u32,
    /// Each id: 32 lowercase hex digits (the public key fingerprint).
    pub(crate) ids: Vec<[u8; 32]>,
}

impl Peers {
    /// The `peer` index of the peer whose id is `id`.
    pub(crate) fn index_of(&self, id: &[u8]) -> Option<u8> {
        let i = self.ids.iter().position(|p| p.as_slice() == id)?;
        u8::try_from(i).ok()
    }
}

pub(crate) fn peers() -> Result<Peers, BusErr> {
    let body = call(op::PEERS, &[])?;
    let mut r = Rd(&body);
    let refused_acl = r.u32()?;
    let refused_rate = r.u32()?;
    let msg1_refused = r.u32()?;
    let count = r.u8()?;
    let mut ids = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut id = [0u8; 32];
        id.copy_from_slice(r.take(32)?);
        // ip[4], port:u16, flags:u8
        r.take(4 + 2 + 1)?;
        ids.push(id);
    }
    r.end()?;
    Ok(Peers { refused_acl, refused_rate, msg1_refused, ids })
}

/// `[peer, len:u8, name]`.
fn named(peer: u8, prefix: &[u8], name: &[u8]) -> Result<Vec<u8>, BusErr> {
    if name.is_empty() || name.len() > NAME_MAX {
        return Err(BusErr::Malformed);
    }
    let mut body = Vec::with_capacity(2 + prefix.len() + name.len());
    body.push(peer);
    body.extend_from_slice(prefix);
    body.push(name.len() as u8);
    body.extend_from_slice(name);
    Ok(body)
}

/// RESOLVE: samgrd's status for `name` on the peer (0 = registered).
pub(crate) fn resolve(peer: u8, name: &[u8]) -> Result<u8, BusErr> {
    let body = call(op::RESOLVE, &named(peer, &[], name)?)?;
    let mut r = Rd(&body);
    let st = r.u8()?;
    r.end()?;
    Ok(st)
}

/// BUNDLE_LIST: the peer's bundle count (OK only when bundlemgrd answered OK).
pub(crate) fn bundle_list(peer: u8) -> Result<u16, BusErr> {
    let body = call(op::BUNDLE_LIST, &[peer])?;
    let mut r = Rd(&body);
    let count = r.u16()?;
    r.end()?;
    Ok(count)
}

/// An op carrying an inner frame (`peer, len:u16, frame`) answered by `len:u16, answer`.
pub(crate) fn inner(opc: u8, peer: u8, frame: &[u8]) -> Result<Vec<u8>, BusErr> {
    if frame.is_empty() || frame.len() > INNER_MAX {
        return Err(BusErr::Malformed);
    }
    let mut body = Vec::with_capacity(3 + frame.len());
    body.push(peer);
    body.extend_from_slice(&(frame.len() as u16).to_le_bytes());
    body.extend_from_slice(frame);
    let answer = call(opc, &body)?;
    let mut r = Rd(&answer);
    let n = r.u16()? as usize;
    let bytes = r.take(n)?;
    r.end()?;
    Ok(bytes.to_vec())
}

/// The DIAG answer: the transfer's own result and its session's counter deltas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Diag {
    /// Bytes the peer counted and pattern-checked.
    pub(crate) count: u32,
    /// The peer's verdict: every byte carried the pattern.
    pub(crate) ok: bool,
    pub(crate) elapsed_us: u32,
    pub(crate) retransmits: u32,
    pub(crate) lost: u32,
    pub(crate) pto: u32,
    pub(crate) send_full: u32,
}

pub(crate) fn diag(peer: u8, bytes: u32) -> Result<Diag, BusErr> {
    let mut body = [0u8; 5];
    body[0] = peer;
    body[1..].copy_from_slice(&bytes.to_le_bytes());
    let answer = call(op::DIAG, &body)?;
    let mut r = Rd(&answer);
    let d = Diag {
        count: r.u32()?,
        ok: r.u8()? == 1,
        elapsed_us: r.u32()?,
        retransmits: r.u32()?,
        lost: r.u32()?,
        pto: r.u32()?,
        send_full: r.u32()?,
    };
    r.end()?;
    Ok(d)
}

/// PING: the session's smoothed RTT in microseconds.
pub(crate) fn ping(peer: u8) -> Result<u32, BusErr> {
    let answer = call(op::PING, &[peer])?;
    let mut r = Rd(&answer);
    let srtt_us = r.u32()?;
    let _min_rtt_us = r.u32()?;
    r.end()?;
    Ok(srtt_us)
}

/// The TRACE answer: the context the resolve stream carried (`span` = the parent the peer's
/// span names). samgrd's status for the resolve itself is length-checked and skipped: the proof
/// is the peer's span record, not the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Traced {
    pub(crate) root: u32,
    pub(crate) trace: u64,
    pub(crate) span: u64,
}

pub(crate) fn trace(peer: u8, forced: bool, name: &[u8]) -> Result<Traced, BusErr> {
    let answer = call(op::TRACE, &named(peer, &[u8::from(forced)], name)?)?;
    let mut r = Rd(&answer);
    let _samgr_status = r.u8()?;
    let t = Traced { root: r.u32()?, trace: r.u64()?, span: r.u64()? };
    r.end()?;
    Ok(t)
}

/// STATS: the number of live sessions (dsoftbusd prints one `bus stats` line per session).
pub(crate) fn stats() -> Result<u8, BusErr> {
    let answer = call(op::STATS, &[])?;
    let mut r = Rd(&answer);
    let sessions = r.u8()?;
    for _ in 0..5 {
        r.u32()?;
    }
    r.end()?;
    Ok(sessions)
}
