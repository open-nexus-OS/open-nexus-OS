// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the device-side seams over a faked `Call`: what goes to rngd and timed, and that
//! every failure of the exchange is no entropy / no trusted time — never a partial fill, never a
//! guessed clock. The frames here are written out by layout; that they are the two services'
//! own frames is pinned in `source/services/fetchd/tests/seams.rs`, where a service may be linked.
//! OWNERS: @runtime
//! TEST_COVERAGE: this file

use std::sync::Mutex;

use nexus_tls::{Clock, Entropy, EntropyError, PinEntry, PinSet, Reject, TrustStore};
use nexus_tls_os::trust::{PINS_BYTES_MAX, ROOTS_BYTES_MAX};
use nexus_tls_os::{Call, RngdEntropy, SystemTrust, TimedClock, ENTROPY_CHUNK};

const RNGD: u32 = 11;
const TIMED: u32 = 12;

/// What the faked service does with a request.
type Answer = Box<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

struct Fake {
    answer: Answer,
    seen: Mutex<Vec<(u32, Vec<u8>)>>,
}

impl Fake {
    fn new(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) -> Self {
        Self { answer: Box::new(answer), seen: Mutex::new(Vec::new()) }
    }

    fn requests(&self) -> Vec<(u32, Vec<u8>)> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Call for &Fake {
    fn call(
        &self,
        to: u32,
        req: &[u8],
        out: &mut [u8],
        is_answer: &dyn Fn(&[u8]) -> bool,
    ) -> Option<usize> {
        self.seen.lock().expect("lock").push((to, req.to_vec()));
        let frame = (self.answer)(req)?;
        // The OS exchange hands over only a frame the adapter accepted as its answer.
        if !is_answer(&frame) {
            return None;
        }
        let n = frame.len().min(out.len());
        out[..n].copy_from_slice(&frame[..n]);
        Some(n)
    }
}

// ----- entropy ---------------------------------------------------------------------------------

/// rngd's statuses, as its frame carries them.
const RNGD_DENIED: u8 = 2;
const RNGD_UNAVAILABLE: u8 = 3;

/// rngd's answer to `req` (`[R, G, 1, 0x81, status, nonce:u32, bytes…]`), each byte = its
/// index + 1.
fn rngd_ok(req: &[u8]) -> Option<Vec<u8>> {
    let n = u16::from_le_bytes([req[8], req[9]]) as usize;
    let mut out = vec![b'R', b'G', 1, 0x81, 0];
    out.extend_from_slice(&req[4..8]);
    out.extend((0..n).map(|i| (i % 251) as u8 + 1));
    Some(out)
}

#[test]
fn the_entropy_request_names_its_length_and_goes_to_rngd() {
    let fake = Fake::new(rngd_ok);
    let entropy = RngdEntropy::new(&fake, RNGD);
    let mut out = [0u8; 32];
    assert_eq!(entropy.fill(&mut out), Ok(()));
    let (to, req) = fake.requests().remove(0);
    assert_eq!(to, RNGD);
    assert_eq!(req.len(), 10);
    assert_eq!(req[..4], [b'R', b'G', 1, 1]);
    assert_eq!(u16::from_le_bytes([req[8], req[9]]), 32);
    assert!(out.iter().all(|b| *b != 0), "every byte came from the answer");
}

#[test]
fn a_long_fill_is_chunked_with_a_fresh_nonce_each() {
    let fake = Fake::new(rngd_ok);
    let entropy = RngdEntropy::new(&fake, RNGD);
    let mut out = [0u8; ENTROPY_CHUNK * 2 + 7];
    assert_eq!(entropy.fill(&mut out), Ok(()));
    let reqs = fake.requests();
    let asked: Vec<u16> = reqs.iter().map(|(_, r)| u16::from_le_bytes([r[8], r[9]])).collect();
    assert_eq!(asked, [256, 256, 7]);
    let mut nonces: Vec<&[u8]> = reqs.iter().map(|(_, r)| &r[4..8]).collect();
    nonces.dedup();
    assert_eq!(nonces.len(), 3);
    assert!(out.iter().all(|b| *b != 0));
}

/// A fill that fails leaves zeros — also behind a first chunk that had succeeded.
fn refused(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static, len: usize) {
    let fake = Fake::new(answer);
    let entropy = RngdEntropy::new(&fake, RNGD);
    let mut out = vec![0xAAu8; len];
    assert_eq!(entropy.fill(&mut out), Err(EntropyError));
    assert!(out.iter().all(|b| *b == 0), "no partial fill and none of the caller's old bytes");
}

#[test]
fn test_reject_entropy_denied() {
    refused(
        |req| {
            let mut rsp = rngd_ok(req).expect("frame");
            rsp[4] = RNGD_DENIED;
            rsp.truncate(9);
            Some(rsp)
        },
        48,
    );
    // Denied bytes are no entropy even when the frame carries the right count.
    refused(
        |req| {
            let mut rsp = rngd_ok(req).expect("frame");
            rsp[4] = RNGD_UNAVAILABLE;
            Some(rsp)
        },
        48,
    );
}

#[test]
fn test_reject_entropy_short_reply() {
    refused(
        |req| {
            let mut rsp = rngd_ok(req).expect("frame");
            rsp.pop();
            Some(rsp)
        },
        48,
    );
    refused(|_| None, 48);
}

#[test]
fn test_reject_entropy_wrong_nonce() {
    refused(
        |req| {
            let mut rsp = rngd_ok(req).expect("frame");
            rsp[5] ^= 1;
            Some(rsp)
        },
        48,
    );
}

#[test]
fn test_reject_entropy_failing_second_chunk_zeroes_the_first() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    refused(
        move |req| {
            let first = calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
            first.then(|| rngd_ok(req)).flatten()
        },
        ENTROPY_CHUNK + 16,
    );
}

// ----- clock -----------------------------------------------------------------------------------

/// timed's statuses, as its frame carries them.
const TIMED_OK: u8 = 0;
const TIMED_UNAVAILABLE: u8 = 6;
const TIMED_MALFORMED: u8 = 4;

/// timed's answer to `req`: `[T, M, 1, 0x84, status, nonce:u32, epoch_ns:u64]`.
fn timed_rsp(req: &[u8], status: u8, epoch_ns: u64) -> Option<Vec<u8>> {
    let mut out = vec![b'T', b'M', 1, 0x84, status];
    out.extend_from_slice(&req[4..8]);
    out.extend_from_slice(&epoch_ns.to_le_bytes());
    Some(out)
}

#[test]
fn the_clock_reads_timed_in_whole_seconds() {
    let fake = Fake::new(|req| timed_rsp(req, TIMED_OK, 1_800_000_000_999_999_999));
    let clock = TimedClock::new(&fake, TIMED);
    assert_eq!(clock.unix_now(), Some(1_800_000_000));
    assert_eq!(clock.unix_now(), Some(1_800_000_000), "one exchange per read, no cache");
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].0, TIMED);
    assert_eq!(reqs[0].1.len(), 8);
    assert_eq!(reqs[0].1[..4], [b'T', b'M', 1, 4]);
    assert_ne!(reqs[0].1[4..8], reqs[1].1[4..8]);
}

#[test]
fn test_reject_clock_unavailable_is_none() {
    let unset = Fake::new(|req| timed_rsp(req, TIMED_UNAVAILABLE, 0));
    assert_eq!(TimedClock::new(&unset, TIMED).unix_now(), None);
    // A status that is not OK never lends its payload as a time.
    let odd = Fake::new(|req| timed_rsp(req, TIMED_MALFORMED, 1_800_000_000_000_000_000));
    assert_eq!(TimedClock::new(&odd, TIMED).unix_now(), None);
    let gone = Fake::new(|_| None);
    assert_eq!(TimedClock::new(&gone, TIMED).unix_now(), None);
}

#[test]
fn test_reject_clock_wrong_nonce_is_none() {
    let fake = Fake::new(|req| {
        let mut rsp = timed_rsp(req, TIMED_OK, 1_800_000_000_000_000_000)?;
        rsp[5] ^= 1;
        Some(rsp)
    });
    assert_eq!(TimedClock::new(&fake, TIMED).unix_now(), None);
}

#[test]
fn test_reject_clock_reply_of_another_shape_is_none() {
    let fake = Fake::new(|req| {
        let mut rsp = timed_rsp(req, TIMED_OK, 1_800_000_000_000_000_000)?;
        rsp.push(0);
        Some(rsp)
    });
    assert_eq!(TimedClock::new(&fake, TIMED).unix_now(), None);
}

// ----- trust -----------------------------------------------------------------------------------

#[test]
fn empty_bundles_are_a_trust_set_that_trusts_nothing() {
    let roots = TrustStore::encode_bundle(&[]).expect("roots");
    let pins = PinSet::encode_bundle(&[]).expect("pins");
    assert_eq!((roots.len(), pins.len()), (8, 8));
    let trust = SystemTrust::from_bytes(&roots, &pins).expect("parse");
    assert_eq!(trust.counts(), (0, 0));
    assert!(trust.pins.for_host("ec.lab.test").is_none());
}

#[test]
fn pins_round_trip_through_the_device_parser() {
    let pin = PinSet::spki_sha256(b"synthetic subject public key info");
    let entry = PinEntry { host: "ec.lab.test", include_subdomains: false, pins: &[pin] };
    let pins = PinSet::encode_bundle(&[entry]).expect("pins");
    let roots = TrustStore::encode_bundle(&[]).expect("roots");
    let trust = SystemTrust::from_bytes(&roots, &pins).expect("parse");
    assert_eq!(trust.counts(), (0, 1));
    assert_eq!(trust.pins.for_host("ec.lab.test"), Some(&[pin][..]));
}

#[test]
fn test_reject_trust_bundle_oversize() {
    let roots = TrustStore::encode_bundle(&[]).expect("roots");
    let pins = PinSet::encode_bundle(&[]).expect("pins");
    let long_roots = vec![0u8; ROOTS_BYTES_MAX + 1];
    assert_eq!(SystemTrust::from_bytes(&long_roots, &pins).err(), Some(Reject::Oversize));
    let long_pins = vec![0u8; PINS_BYTES_MAX + 1];
    assert_eq!(SystemTrust::from_bytes(&roots, &long_pins).err(), Some(Reject::Oversize));
}

#[test]
fn test_reject_trust_bundle_that_does_not_parse() {
    let pins = PinSet::encode_bundle(&[]).expect("pins");
    assert!(SystemTrust::from_bytes(b"NXTRjunk", &pins).is_err());
    assert!(SystemTrust::from_bytes(&[], &pins).is_err());
    // A roots bundle handed in as the pins (the kind byte decides).
    let roots = TrustStore::encode_bundle(&[]).expect("roots");
    assert!(SystemTrust::from_bytes(&roots, &roots).is_err());
}
