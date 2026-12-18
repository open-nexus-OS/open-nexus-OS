// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the TLS seams' frames against the services that answer them. `nexus-tls-os` builds
//! its entropy and wall-time requests from its own constants (a library under `userspace/`
//! links no service); here, where rngd and timed can be linked, each request is the service's
//! own frame and each answer the service's own encoding. A drift on either side is red here.
//! OWNERS: @runtime
//! TEST_COVERAGE: this file

use std::sync::Mutex;

use nexus_tls::{Clock, Entropy};
use nexus_tls_os::{Call, RngdEntropy, TimedClock, ENTROPY_CHUNK};

/// Answers a request the way the named service's codec does and keeps what was asked.
struct Service {
    answer: fn(&[u8]) -> Vec<u8>,
    seen: Mutex<Vec<Vec<u8>>>,
}

impl Service {
    fn new(answer: fn(&[u8]) -> Vec<u8>) -> Self {
        Self { answer, seen: Mutex::new(Vec::new()) }
    }

    fn requests(&self) -> Vec<Vec<u8>> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Call for &Service {
    fn call(
        &self,
        _to: u32,
        req: &[u8],
        out: &mut [u8],
        is_answer: &dyn Fn(&[u8]) -> bool,
    ) -> Option<usize> {
        self.seen.lock().expect("lock").push(req.to_vec());
        let frame = (self.answer)(req);
        if !is_answer(&frame) {
            return None;
        }
        let n = frame.len().min(out.len());
        out[..n].copy_from_slice(&frame[..n]);
        Some(n)
    }
}

/// rngd's reply to a `GET_ENTROPY`, from its protocol constants.
fn rngd_answer(req: &[u8]) -> Vec<u8> {
    use rngd::protocol::*;
    assert_eq!(req.len(), GET_ENTROPY_REQ_LEN);
    assert_eq!(req[..4], [MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY]);
    let n = u16::from_le_bytes([req[8], req[9]]) as usize;
    assert!(n <= rngd::MAX_ENTROPY_BYTES);
    let mut out = vec![MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_OK];
    out.extend_from_slice(&req[4..8]);
    out.extend((0..n).map(|i| (i % 251) as u8 + 1));
    out
}

#[test]
fn the_entropy_seam_speaks_rngds_frame() {
    let rngd = Service::new(rngd_answer);
    let entropy = RngdEntropy::new(&rngd, 1);
    // Two chunks: the adapter's bound is the service's.
    assert_eq!(ENTROPY_CHUNK, rngd::MAX_ENTROPY_BYTES);
    let mut out = [0u8; ENTROPY_CHUNK + 5];
    assert_eq!(entropy.fill(&mut out), Ok(()));
    assert_eq!(rngd.requests().len(), 2);
    assert!(out.iter().all(|b| *b != 0), "every byte came from the service's answer");
}

/// timed's reply to an `OP_GET_WALLTIME`, by its own codec.
fn timed_answer(req: &[u8]) -> Vec<u8> {
    let nonce = u32::from_le_bytes([req[4], req[5], req[6], req[7]]);
    assert_eq!(req, timed::encode_walltime_req(nonce).as_slice());
    timed::encode_walltime_rsp(&timed::WalltimeRsp {
        status: timed::protocol::STATUS_OK,
        nonce,
        epoch_ns: 1_800_000_000_500_000_000,
    })
    .to_vec()
}

/// The same, while timed holds no wall time.
fn timed_unset(req: &[u8]) -> Vec<u8> {
    let nonce = u32::from_le_bytes([req[4], req[5], req[6], req[7]]);
    timed::encode_walltime_rsp(&timed::WalltimeRsp {
        status: timed::protocol::STATUS_UNAVAILABLE,
        nonce,
        epoch_ns: 0,
    })
    .to_vec()
}

#[test]
fn the_clock_seam_speaks_timeds_frame() {
    let timed = Service::new(timed_answer);
    assert_eq!(TimedClock::new(&timed, 2).unix_now(), Some(1_800_000_000));
    assert_eq!(timed.requests().len(), 1);
}

#[test]
fn test_reject_unset_wall_time_is_no_trusted_time() {
    let timed = Service::new(timed_unset);
    assert_eq!(TimedClock::new(&timed, 2).unix_now(), None);
}
