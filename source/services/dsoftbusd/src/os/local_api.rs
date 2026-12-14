// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's local API (the one selftest-client calls; RFC-0128 §7): a bounded codec
//! and the fixed table of calls that answer later. Pure — host-tested through `#[path]`.
//!
//! WIRE (little-endian). Request `[b'D', b'S', 2, op, body…]`; answer
//! `[b'D', b'S', 2, op|0x80, status, body…]`, sent ONLY on the reply capability the caller moved
//! (a caller that moved none gets no answer). `peer` is an index into the `PEERS` answer.
//!
//! | op | request body | answer body (status OK) |
//! |---|---|---|
//! | 1 PEERS | — | `refused_acl:u32, refused_rate:u32, msg1_refused:u32, count:u8,` count × `{id[32] hex, ip[4], port:u16, flags:u8}` (bit0 session up, bit1 identity bound, bit2 this node initiates) |
//! | 2 RESOLVE | `peer:u8, len:u8 (1..=48), name` | `samgr_status:u8` |
//! | 3 BUNDLE_LIST | `peer:u8` | `count:u16` |
//! | 4 PKGFS | `peer:u8, len:u16 (1..=1024), PK frame` | `len:u16, PK answer` |
//! | 5 STATEFS | `peer:u8, len:u16 (1..=1024), statefs v1 frame` | `len:u16, statefs answer` |
//! | 6 DIAG | `peer:u8, bytes:u32 (1..=4 MiB)` | `count:u32, ok:u8, elapsed_us:u32, retransmits:u32, lost:u32, pto:u32, send_full:u32` |
//! | 7 PING | `peer:u8` | `srtt_us:u32, min_rtt_us:u32` (the transport's RTT) |
//! | 8 OBS_LOGS | `peer:u8, len:u16 (1..=1024), LogsQuery` | `len:u16, LogsPage` |
//! | 9 OBS_METRICS | `peer:u8, len:u16 (1..=1024), MetricsQuery` | `len:u16, MetricsPage` |
//! | 10 TRACE | `peer:u8, flags:u8 (bit0 forced), len:u8 (1..=48), name` | `samgr_status:u8, root:u32, trace:u64, span:u64` |
//! | 11 STATS | — | `sessions:u8, retransmits:u32, lost:u32, pto:u32, send_full:u32, rejected:u32` (and one `bus stats` line per live session) |
//! | 0x7f LOG_PROBE | — | — |
//!
//! Status: 0 OK, 1 FAIL (the session or the remote service failed), 2 BUSY (16 calls already
//! pending), 3 NO_PEER, 4 MALFORMED, 5 REFUSED (followed by `reason:u8`, `mux_v2::rst_reason`),
//! 6 UNSUPPORTED. A remote call is pending until its stream ends or its session closes (give-up
//! 10 s, idle 30 s) — no timer of its own.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/local_api_contract.rs` (host, via #[path])
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

pub(crate) const MAGIC0: u8 = b'D';
pub(crate) const MAGIC1: u8 = b'S';
pub(crate) const VERSION: u8 = 2;

/// Calls answered later, at most (`BUSY` above).
pub(crate) const MAX_PENDING: usize = 16;
/// An inner frame (PK, statefs, obs query) is at most this long.
pub(crate) const MAX_INNER: usize = 1024;
/// A service name (samgr resolve, trace) is at most this long.
pub(crate) const MAX_NAME: usize = 48;
/// A diag transfer moves at most this many bytes.
pub(crate) const DIAG_MAX_BYTES: u32 = 4 * 1024 * 1024;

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
    pub(crate) const LOG_PROBE: u8 = 0x7f;
}

pub(crate) mod status {
    pub(crate) const OK: u8 = 0;
    pub(crate) const FAIL: u8 = 1;
    pub(crate) const BUSY: u8 = 2;
    pub(crate) const NO_PEER: u8 = 3;
    pub(crate) const MALFORMED: u8 = 4;
    pub(crate) const REFUSED: u8 = 5;
    pub(crate) const UNSUPPORTED: u8 = 6;
}

/// Which remote stream a remote call opens; the inner frame rides as the request bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Remote {
    Resolve,
    BundleList,
    Pkgfs,
    Statefs,
    ObsLogs,
    ObsMetrics,
}

/// One decoded local request; byte slices borrow the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalRequest<'a> {
    Peers,
    /// A request/answer stream to `peer`'s service `remote` carrying `frame`.
    Call {
        peer: u8,
        remote: Remote,
        frame: &'a [u8],
    },
    Diag {
        peer: u8,
        bytes: u32,
    },
    Ping {
        peer: u8,
    },
    Trace {
        peer: u8,
        forced: bool,
        name: &'a [u8],
    },
    Stats,
    LogProbe,
}

/// Decodes one request. `Err(status)`: `MALFORMED` for a bad shape, `UNSUPPORTED` for an
/// unknown op or version.
pub(crate) fn decode(frame: &[u8]) -> Result<LocalRequest<'_>, u8> {
    let [m0, m1, ver, op, body @ ..] = frame else {
        return Err(status::MALFORMED);
    };
    if (*m0, *m1) != (MAGIC0, MAGIC1) {
        return Err(status::MALFORMED);
    }
    if *ver != VERSION {
        return Err(status::UNSUPPORTED);
    }
    match *op {
        op::PEERS => empty(body, LocalRequest::Peers),
        op::STATS => empty(body, LocalRequest::Stats),
        op::LOG_PROBE => empty(body, LocalRequest::LogProbe),
        op::RESOLVE => {
            let [peer, rest @ ..] = body else { return Err(status::MALFORMED) };
            let name = name(rest)?;
            Ok(LocalRequest::Call { peer: *peer, remote: Remote::Resolve, frame: name })
        }
        op::BUNDLE_LIST => match body {
            [peer] => {
                Ok(LocalRequest::Call { peer: *peer, remote: Remote::BundleList, frame: &[] })
            }
            _ => Err(status::MALFORMED),
        },
        op::PKGFS => call(Remote::Pkgfs, body),
        op::STATEFS => call(Remote::Statefs, body),
        op::OBS_LOGS => call(Remote::ObsLogs, body),
        op::OBS_METRICS => call(Remote::ObsMetrics, body),
        op::DIAG => match body {
            [peer, b0, b1, b2, b3] => {
                let bytes = u32::from_le_bytes([*b0, *b1, *b2, *b3]);
                if bytes == 0 || bytes > DIAG_MAX_BYTES {
                    return Err(status::MALFORMED);
                }
                Ok(LocalRequest::Diag { peer: *peer, bytes })
            }
            _ => Err(status::MALFORMED),
        },
        op::PING => match body {
            [peer] => Ok(LocalRequest::Ping { peer: *peer }),
            _ => Err(status::MALFORMED),
        },
        op::TRACE => {
            let [peer, flags, rest @ ..] = body else { return Err(status::MALFORMED) };
            if flags & !1 != 0 {
                return Err(status::MALFORMED);
            }
            let name = name(rest)?;
            Ok(LocalRequest::Trace { peer: *peer, forced: flags & 1 != 0, name })
        }
        _ => Err(status::UNSUPPORTED),
    }
}

fn call(remote: Remote, body: &[u8]) -> Result<LocalRequest<'_>, u8> {
    inner(body).map(|(peer, frame)| LocalRequest::Call { peer, remote, frame })
}

fn empty<'a>(body: &[u8], req: LocalRequest<'a>) -> Result<LocalRequest<'a>, u8> {
    if body.is_empty() {
        Ok(req)
    } else {
        Err(status::MALFORMED)
    }
}

/// `len:u8 (1..=48), name` with nothing after it.
fn name(body: &[u8]) -> Result<&[u8], u8> {
    let [len, rest @ ..] = body else { return Err(status::MALFORMED) };
    let len = *len as usize;
    if len == 0 || len > MAX_NAME || rest.len() != len {
        return Err(status::MALFORMED);
    }
    Ok(rest)
}

/// `peer:u8, len:u16 (1..=1024), bytes` with nothing after them.
fn inner(body: &[u8]) -> Result<(u8, &[u8]), u8> {
    let [peer, l0, l1, rest @ ..] = body else { return Err(status::MALFORMED) };
    let len = u16::from_le_bytes([*l0, *l1]) as usize;
    if len == 0 || len > MAX_INNER || rest.len() != len {
        return Err(status::MALFORMED);
    }
    Ok((*peer, rest))
}

/// The op a request frame names, for an answer to a frame that did not decode.
pub(crate) fn op_of(frame: &[u8]) -> u8 {
    frame.get(3).copied().unwrap_or(0)
}

/// An answer under construction: `[D, S, 2, op|0x80, status, body…]`.
pub(crate) struct Reply(Vec<u8>);

impl Reply {
    pub(crate) fn new(op: u8, status: u8) -> Self {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, op | 0x80, status]);
        Self(out)
    }

    /// `true` for a `status::FAIL` answer. Only the OS call path reads it; the host contract test
    /// that includes this file never does.
    #[cfg(nexus_env = "os")]
    pub(crate) fn is_fail(&self) -> bool {
        self.0.get(4) == Some(&status::FAIL)
    }

    /// `status::REFUSED` with its reason byte.
    pub(crate) fn refused(op: u8, reason: u8) -> Self {
        Self::new(op, status::REFUSED).u8(reason)
    }

    pub(crate) fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }

    pub(crate) fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub(crate) fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub(crate) fn u64(mut self, v: u64) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub(crate) fn bytes(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }

    /// `len:u16, bytes` (cut at `MAX_INNER * 8`, far above any answer the bus carries).
    pub(crate) fn sized(self, v: &[u8]) -> Self {
        let n = v.len().min(MAX_INNER * 8);
        self.u16(n as u16).bytes(&v[..n])
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// The fixed table of calls answered later. `insert` refuses the 17th (`BUSY`); nothing grows.
pub(crate) struct Pending<T> {
    slots: [Option<T>; MAX_PENDING],
}

impl<T> Pending<T> {
    pub(crate) fn new() -> Self {
        Self { slots: core::array::from_fn(|_| None) }
    }

    /// Stores `call`; `Err(call)` when all 16 places are taken (the caller answers `BUSY`).
    pub(crate) fn insert(&mut self, call: T) -> Result<usize, T> {
        match self.slots.iter().position(Option::is_none) {
            Some(i) => {
                self.slots[i] = Some(call);
                Ok(i)
            }
            None => Err(call),
        }
    }

    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.slots.get_mut(index)?.as_mut()
    }

    pub(crate) fn take(&mut self, index: usize) -> Option<T> {
        self.slots.get_mut(index)?.take()
    }

    /// Indices of the calls `select` picks (a snapshot: the caller may take them).
    pub(crate) fn indices(
        &self,
        mut select: impl FnMut(&T) -> bool,
    ) -> [Option<usize>; MAX_PENDING] {
        let mut out = [None; MAX_PENDING];
        let mut n = 0;
        for (i, slot) in self.slots.iter().enumerate() {
            if slot.as_ref().is_some_and(&mut select) {
                out[n] = Some(i);
                n += 1;
            }
        }
        out
    }
}
