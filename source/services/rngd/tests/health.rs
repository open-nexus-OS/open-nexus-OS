// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's health stage (ADR-0108 §3). The cutoffs are proven against the bound they
//! claim (P(X >= C) <= 2^-20 < P(X >= C - 1)), the tests reject a stuck and a biased source, and
//! the startup rule discards one failure and latches the second.
//! OWNERS: @runtime @security

use rngd::health::*;

/// A deterministic stand-in for good raw bytes (every value equally likely).
fn good(seed: &mut u64, n: usize) -> Vec<u8> {
    (0..n)
        .map(|_| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed >> 24) as u8
        })
        .collect()
}

#[test]
fn the_cutoffs_hold_the_bound_they_claim() {
    let alpha = 2f64.powi(-(ALPHA_LOG2 as i32));
    for bits in 1..=8 {
        let c = apt_cutoff(bits);
        assert!(binomial_tail(APT_WINDOW, bits, c) <= alpha, "H={bits}: C={c} too small");
        assert!(binomial_tail(APT_WINDOW, bits, c - 1) > alpha, "H={bits}: C={c} not the smallest");
        // A run of R equal bytes has probability 2^-H(R-1) <= 2^-20 exactly from R = rct_cutoff.
        let r = rct_cutoff(bits);
        assert!(bits * (r - 1) >= ALPHA_LOG2 && bits * (r - 2) < ALPHA_LOG2, "H={bits}: R={r}");
    }
    // The claim in use (TRNG: 4 bits per byte) and the full one (virtio: 8).
    assert_eq!(Health::new(4).cutoffs(), (rct_cutoff(4), apt_cutoff(4)));
    assert_eq!(rct_cutoff(4), 6);
    assert_eq!(rct_cutoff(8), 4);
    // Cross-check only (the bound above is the proof): SP 800-90B Table 2, W = 512.
    assert_eq!([1, 2, 4, 8].map(apt_cutoff), [311, 177, 62, 13]);
}

#[test]
fn good_bytes_pass_startup_then_are_used() {
    let mut seed = 0x2545_f491_4f6c_dd1d;
    let mut a = Admission::new(4);
    let mut startup = 0;
    while !a.started() {
        assert_eq!(a.push(&good(&mut seed, 128)), Admit::Startup);
        startup += 128;
    }
    assert_eq!(startup, STARTUP_BYTES);
    for _ in 0..10_000 {
        assert_eq!(a.push(&good(&mut seed, 128)), Admit::Use);
    }
}

#[test]
fn test_reject_trng_stuck_output() {
    let mut a = Admission::new(4);
    assert_eq!(a.push(&[0x5a; 128]), Admit::Discarded(Test::Rct));
    assert!(!a.started());
    assert_eq!(a.push(&[0x5a; 128]), Admit::Failed(Test::Rct), "two in a row latch");
    let mut seed = 7;
    assert_eq!(a.push(&good(&mut seed, 128)), Admit::Failed(Test::Rct), "latched until reboot");
    assert_eq!(a.failed(), Some(Test::Rct));
}

/// One value in every eighth byte on top of good bytes: no run, but far more than 2^-4 of a
/// window — the adaptive proportion test catches it, the repetition test cannot.
#[test]
fn test_reject_trng_biased_output() {
    let mut seed = 99;
    let mut biased = good(&mut seed, 4096);
    for (i, b) in biased.iter_mut().enumerate() {
        if i % 4 == 0 {
            *b = 0x00;
        }
        if i % 4 != 0 && *b == 0x00 {
            *b = 0x01;
        }
    }
    let mut h = Health::new(4);
    let failed = biased.iter().try_for_each(|&b| h.feed(b));
    assert_eq!(failed, Err(Test::Apt));
}

#[test]
fn a_failure_after_startup_discards_once_and_restarts_startup() {
    let mut seed = 3;
    let mut a = Admission::new(4);
    while !a.started() {
        a.push(&good(&mut seed, 128));
    }
    assert_eq!(a.push(&[0; 64]), Admit::Discarded(Test::Rct));
    assert!(!a.started(), "the startup test runs again");
    while !a.started() {
        assert_eq!(a.push(&good(&mut seed, 128)), Admit::Startup);
    }
    // Passed again: the next single failure is again one, not the second in a row.
    assert_eq!(a.push(&[0; 64]), Admit::Discarded(Test::Rct));
}

#[test]
fn good_bytes_at_the_full_claim_pass_too() {
    let mut seed = 11;
    let mut h = Health::new(8);
    assert!(good(&mut seed, 1 << 20).iter().all(|&b| h.feed(b).is_ok()));
}
