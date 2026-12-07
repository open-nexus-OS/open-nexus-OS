// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the compute broker's trusted job kinds, proven over the whole path (RFC-0122):
//! a session, a job object moved with its submit, the computation on the broker's pool, the
//! header written last and the event that says so. The expected output is computed here with
//! the SAME `pinched::broker::mix_u32` the service uses (one source — the proof cannot
//! drift), and the event's `b` is the honest count of pool workers that ran the job (0 would
//! be the inline path, which the determinism marker refuses). The queue, the cancel, the
//! worker processes and the steady heap are proven in `pinched_jobs`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched determinism ok` / `pinched bounded ok` /
//!   `pinched svg ok` / `inet bounded ok` / `inet determinism ok` / `inet parallel exec ok`
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

extern crate alloc;

use alloc::vec::Vec;

use pinched::broker::mix_u32;
use pinched::protocol as pn;

use super::pinched_session::{Object, Session};
use crate::markers::{emit_bytes, emit_hex_u64, emit_line};

/// Elements for the determinism run (well under `MAX_JOB_ELEMS`).
const N: usize = 1024;

/// SVG proof workload: shared with the broker crate — source, size and the HOST-PINNED
/// raster digest (pinched's host test `proof_svg_digest_matches_pinned` regenerates it, so
/// the constant cannot drift from the library).
use pinched::broker::{fnv1a, PROOF_SVG, PROOF_SVG_DIGEST, PROOF_SVG_H, PROOF_SVG_W};

pub(crate) fn pinched_selftest() {
    let Some(session) = Session::open() else {
        emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_ROUTE);
        return;
    };

    // Bounded contract: an oversized job is refused by its event and its header.
    let oversized = (pinched::MAX_JOB_ELEMS as u32 + 1).to_le_bytes();
    match job(&session, pn::JOB_MAP_MIX_U32, &oversized, &[], 4) {
        Some((event, _)) if event.status == pn::STATUS_OVERSIZED => {
            emit_line(crate::markers::M_SELFTEST_PINCHED_BOUNDED_OK);
        }
        Some(_) => emit_line(crate::markers::M_SELFTEST_PINCHED_BOUNDED_FAIL_STATUS),
        None => emit_line(crate::markers::M_SELFTEST_PINCHED_BOUNDED_FAIL_NO_COMPLETION),
    }

    svg_proof(&session);
    inet_proof(&session);
    determinism(&session);
    super::pinched_jobs::proofs(&session);
    super::pinched_pictures::proofs(&session);
    session.end();
}

/// One trusted job: `input` staged at the data offset of an object with room for `out_len`
/// result bytes there; its event and, when it succeeded, the result bytes.
fn job(
    session: &Session,
    kind: u8,
    params: &[u8],
    input: &[u8],
    out_len: usize,
) -> Option<(pn::Event, Vec<u8>)> {
    let object = Object::new(pn::DATA_OFFSET + input.len().max(out_len))?;
    if !input.is_empty() && nexus_abi::vmo_write(object.0, pn::DATA_OFFSET, input).is_err() {
        emit_line("pinched-probe: FAIL (object write)");
        return None;
    }
    let event = session.run(pn::CLASS_VISIBLE, kind, params, object.0)?;
    let mut out = Vec::new();
    if event.status == pn::STATUS_OK {
        // The header says what the event said: it was written before the event left.
        let mut header = [0u8; pn::HDR_LEN];
        let read = nexus_abi::vmo_read(object.0, 0, &mut header).is_ok();
        let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        if !read || magic != pn::DONE_MAGIC {
            emit_line("pinched-probe: FAIL (header not done at the event)");
            return None;
        }
        out.resize(out_len, 0);
        nexus_abi::vmo_read(object.0, pn::DATA_OFFSET, &mut out).ok()?;
    }
    Some((event, out))
}

/// Determinism and dispatch: the result equals the local reference and the broker's pool
/// ran it.
fn determinism(session: &Session) {
    let input: Vec<u8> = (0..N as u32).flat_map(u32::to_le_bytes).collect();
    match job(session, pn::JOB_MAP_MIX_U32, &(N as u32).to_le_bytes(), &input, N * 4) {
        Some((pn::Event { status: pn::STATUS_OK, a: elems, b: workers, .. }, data)) => {
            if elems as usize != N {
                emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_ELEMS);
                return;
            }
            for (i, chunk) in data.chunks_exact(4).enumerate() {
                let got = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if got != mix_u32(i as u32) {
                    emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_MISMATCH);
                    return;
                }
            }
            if workers == 0 {
                emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_INLINE_FALLBACK);
                return;
            }
            emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_OK);
        }
        Some(_) => emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_STATUS),
        None => emit_line(crate::markers::M_SELFTEST_PINCHED_DETERMINISM_FAIL_NO_COMPLETION),
    }
}

/// The broker's banded raster equals the pinned digest, and the pool ran it.
fn svg_proof(session: &Session) {
    let mut params = [0u8; 8];
    params[..2].copy_from_slice(&(PROOF_SVG_W as u16).to_le_bytes());
    params[2..4].copy_from_slice(&(PROOF_SVG_H as u16).to_le_bytes());
    params[4..].copy_from_slice(&(PROOF_SVG.len() as u32).to_le_bytes());
    let out_len = PROOF_SVG_W * PROOF_SVG_H * 4;
    match job(session, pn::JOB_SVG_RASTER, &params, PROOF_SVG.as_bytes(), out_len) {
        Some((pn::Event { status: pn::STATUS_OK, a: elems, b: workers, .. }, data)) => {
            if elems as usize != PROOF_SVG_W * PROOF_SVG_H {
                emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_FAIL_ELEMS);
                return;
            }
            let digest = fnv1a(&data);
            if digest != PROOF_SVG_DIGEST {
                emit_bytes(b"pinched-probe: svg digest=0x");
                emit_hex_u64(digest);
                emit_line("");
                emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_FAIL_DIGEST);
                return;
            }
            if workers == 0 {
                emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_FAIL_INLINE_FALLBACK);
                return;
            }
            emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_OK);
        }
        Some(_) => emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_FAIL_STATUS),
        None => emit_line(crate::markers::M_SELFTEST_PINCHED_SVG_FAIL_NO_COMPLETION),
    }
}

/// The interaction-net job: bounded, exact, and run on the pool.
fn inet_proof(session: &Session) {
    // Bounded: an over-deep tree is refused.
    match job(session, pn::JOB_INET_TREE_SUM, &99u32.to_le_bytes(), &[], 16) {
        Some((event, _)) if event.status == pn::STATUS_OVERSIZED => {
            emit_line(crate::markers::M_SELFTEST_INET_BOUNDED_OK);
        }
        Some(_) => emit_line(crate::markers::M_SELFTEST_INET_BOUNDED_FAIL_STATUS),
        None => emit_line(crate::markers::M_SELFTEST_INET_BOUNDED_FAIL_NO_COMPLETION),
    }

    // Determinism: a depth-6 add-tree of the leaves 1..=64 folds to EXACTLY 2080 (the normal
    // form — confluence makes it independent of the order), with interactions counted and
    // the pool engaged.
    match job(session, pn::JOB_INET_TREE_SUM, &6u32.to_le_bytes(), &[], 16) {
        Some((pn::Event { status: pn::STATUS_OK, a: reds, b: workers, .. }, out)) => {
            let word =
                |at: usize| u32::from_le_bytes([out[at], out[at + 1], out[at + 2], out[at + 3]]);
            let result = i64::from(word(0)) | i64::from(word(4)) << 32;
            let (w0, w1) = (word(8), word(12));
            if result != 2080 {
                emit_line(crate::markers::M_SELFTEST_INET_DETERMINISM_FAIL_VALUE);
                return;
            }
            if reds == 0 {
                emit_line(crate::markers::M_SELFTEST_INET_DETERMINISM_FAIL_NO_INTERACTIONS);
                return;
            }
            emit_line(crate::markers::M_SELFTEST_INET_DETERMINISM_OK);
            // Dispatch on the pool: the first chunk's worker reduced, and on a pool of more
            // than one worker the others too (one CPU gives one worker).
            if workers >= 1 && w0 > 0 && (workers == 1) == (w1 == 0) {
                emit_line(crate::markers::M_SELFTEST_INET_PARALLEL_EXEC_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_INET_PARALLEL_EXEC_FAIL_COUNTERS);
            }
        }
        Some(_) => emit_line(crate::markers::M_SELFTEST_INET_DETERMINISM_FAIL_STATUS),
        None => emit_line(crate::markers::M_SELFTEST_INET_DETERMINISM_FAIL_NO_COMPLETION),
    }
}
