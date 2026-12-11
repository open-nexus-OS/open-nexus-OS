// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Node A's remote file proofs over dsoftbusd's local API (TASK-0016/0017, RFC-0128 §7):
//! the read-only packagefs v1 frames (`PK`: STAT/OPEN/READ/CLOSE, carried opaquely in `PKGFS`)
//! and the statefs v1 frames (`statefs::protocol`, carried in `STATEFS`). Each answer is checked
//! for its magic, op and exact length before a field is read.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`, node A)
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

extern crate alloc;

use alloc::vec::Vec;

use statefs::protocol as sfp;

use super::bus::{self, op};
use crate::markers::emit_line;

const PK_MAGIC: [u8; 3] = [b'P', b'K', 1];
const PK_OP_STAT: u8 = 1;
const PK_OP_OPEN: u8 = 2;
const PK_OP_READ: u8 = 3;
const PK_OP_CLOSE: u8 = 4;
const PK_STATUS_OK: u8 = 0;
const PK_MAX_PATH: usize = 192;
const PK_MAX_READ: u16 = 128;
/// packagefs' kind of a regular file.
const PK_KIND_FILE: u16 = 0;

/// One PK exchange; the answer's body after `[P, K, 1, op|0x80, status=OK]`.
fn pk_call(peer: u8, frame: &[u8]) -> Result<Vec<u8>, ()> {
    let pk_op = *frame.get(3).ok_or(())?;
    let answer = bus::inner(op::PKGFS, peer, frame).map_err(|_| ())?;
    match answer.as_slice() {
        [m0, m1, m2, o, st, rest @ ..]
            if [*m0, *m1, *m2] == PK_MAGIC && *o == pk_op | 0x80 && *st == PK_STATUS_OK =>
        {
            Ok(rest.to_vec())
        }
        other => {
            // Insight for a red 2-VM run: the PK answer's head (magic, op, status), no data.
            let head = &other[..other.len().min(5)];
            emit_line(&alloc::format!(
                "selftest-client: remote pkgfs answer op={pk_op} head={head:?}"
            ));
            Err(())
        }
    }
}

fn pk_path_frame(pk_op: u8, path: &str) -> Result<Vec<u8>, ()> {
    let p = path.as_bytes();
    if p.is_empty() || p.len() > PK_MAX_PATH {
        return Err(());
    }
    let mut f = Vec::with_capacity(6 + p.len());
    f.extend_from_slice(&PK_MAGIC);
    f.push(pk_op);
    f.extend_from_slice(&(p.len() as u16).to_le_bytes());
    f.extend_from_slice(p);
    Ok(f)
}

/// STAT: `(size, kind)`.
fn pk_stat(peer: u8, path: &str) -> Result<(u64, u16), ()> {
    let body = pk_call(peer, &pk_path_frame(PK_OP_STAT, path)?)?;
    let [s0, s1, s2, s3, s4, s5, s6, s7, k0, k1] = body.as_slice() else { return Err(()) };
    let size = u64::from_le_bytes([*s0, *s1, *s2, *s3, *s4, *s5, *s6, *s7]);
    Ok((size, u16::from_le_bytes([*k0, *k1])))
}

/// OPEN: the handle (valid on this bus session).
fn pk_open(peer: u8, path: &str) -> Result<u32, ()> {
    let body = pk_call(peer, &pk_path_frame(PK_OP_OPEN, path)?)?;
    let [h0, h1, h2, h3] = body.as_slice() else { return Err(()) };
    Ok(u32::from_le_bytes([*h0, *h1, *h2, *h3]))
}

/// READ: up to `len` bytes at `offset`.
fn pk_read(peer: u8, handle: u32, offset: u32, len: u16) -> Result<Vec<u8>, ()> {
    if len == 0 || len > PK_MAX_READ {
        return Err(());
    }
    let mut f = [0u8; 14];
    f[..3].copy_from_slice(&PK_MAGIC);
    f[3] = PK_OP_READ;
    f[4..8].copy_from_slice(&handle.to_le_bytes());
    f[8..12].copy_from_slice(&offset.to_le_bytes());
    f[12..14].copy_from_slice(&len.to_le_bytes());
    let body = pk_call(peer, &f)?;
    let [n0, n1, data @ ..] = body.as_slice() else { return Err(()) };
    let n = u16::from_le_bytes([*n0, *n1]) as usize;
    if n > PK_MAX_READ as usize || data.len() != n {
        return Err(());
    }
    Ok(data.to_vec())
}

fn pk_close(peer: u8, handle: u32) -> Result<(), ()> {
    let mut f = [0u8; 8];
    f[..3].copy_from_slice(&PK_MAGIC);
    f[3] = PK_OP_CLOSE;
    f[4..8].copy_from_slice(&handle.to_le_bytes());
    let body = pk_call(peer, &f)?;
    if body.is_empty() {
        Ok(())
    } else {
        Err(())
    }
}

/// STAT → OPEN → READ → CLOSE of `path` on the peer, one step marker after each proven step;
/// `Ok(bytes)` = a non-empty read of a regular file, its handle closed again.
pub(crate) fn pkgfs_read_once(peer: u8, path: &str, len: u16) -> Result<Vec<u8>, ()> {
    let (_size, kind) = pk_stat(peer, path)?;
    if kind != PK_KIND_FILE {
        return Err(());
    }
    emit_line(crate::markers::M_SELFTEST_REMOTE_PKGFS_STAT_OK);
    let handle = pk_open(peer, path)?;
    emit_line(crate::markers::M_SELFTEST_REMOTE_PKGFS_OPEN_OK);
    let bytes = match pk_read(peer, handle, 0, len) {
        Ok(b) if !b.is_empty() => b,
        _ => {
            let _ = pk_close(peer, handle);
            return Err(());
        }
    };
    emit_line(crate::markers::M_SELFTEST_REMOTE_PKGFS_READ_STEP_OK);
    pk_close(peer, handle)?;
    emit_line(crate::markers::M_SELFTEST_REMOTE_PKGFS_CLOSE_OK);
    Ok(bytes)
}

fn statefs_call(peer: u8, frame: &[u8]) -> Result<Vec<u8>, ()> {
    bus::inner(op::STATEFS, peer, frame).map_err(|_| ())
}

/// PUT → GET (same bytes) → DELETE → GET (now absent) of one key under the peer's
/// `/state/shared/` (the remote ACL's prefix).
pub(crate) fn statefs_rw_roundtrip(peer: u8) -> Result<(), ()> {
    const KEY: &str = "/state/shared/selftest/remote-rw";
    const VALUE: &[u8] = b"remote-statefs-rw-v2";
    // Insight for a red 2-VM run: the step that failed (a step name and a status, no data).
    let fail =
        |step: &str| emit_line(&alloc::format!("selftest-client: remote statefs fail step={step}"));
    let put = sfp::encode_put_request(KEY, VALUE).map_err(|_| fail("put-encode"))?;
    let rsp = statefs_call(peer, &put)?;
    let st = sfp::decode_status_response(sfp::OP_PUT, &rsp).map_err(|_| fail("put-decode"))?;
    if st != sfp::STATUS_OK {
        emit_line(&alloc::format!("selftest-client: remote statefs fail step=put status={st}"));
        return Err(());
    }
    let get = sfp::encode_key_only_request(sfp::OP_GET, KEY).map_err(|_| fail("get-encode"))?;
    let got =
        sfp::decode_get_response(&statefs_call(peer, &get)?).map_err(|_| fail("get-decode"))?;
    if got.as_slice() != VALUE {
        fail("get-value");
        return Err(());
    }
    let del = sfp::encode_key_only_request(sfp::OP_DEL, KEY).map_err(|_| fail("del-encode"))?;
    let rsp = statefs_call(peer, &del)?;
    let st = sfp::decode_status_response(sfp::OP_DEL, &rsp).map_err(|_| fail("del-decode"))?;
    if st != sfp::STATUS_OK {
        emit_line(&alloc::format!("selftest-client: remote statefs fail step=del status={st}"));
        return Err(());
    }
    // Gone: the second GET answers, with a non-OK status (an answer that does not come back at
    // all is no proof of absence).
    match sfp::decode_get_response(&statefs_call(peer, &get)?) {
        Ok(_) => {
            fail("still-present");
            Err(())
        }
        Err(_) => Ok(()),
    }
}
