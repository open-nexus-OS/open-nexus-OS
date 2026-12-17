// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: contract tests of timed's one door for time (RFC-0131): the state table, every
//! refusal, the read-never-goes-backward property over generated sequences, and the wire goldens.
//! OWNERS: @runtime
//! TEST_COVERAGE: this file

use timed::protocol::*;
use timed::wall::{
    Applied, AppliedKind, Refused, SetError, Source, WallClock, BACKWARD_STEPS, MAX_PAIR_AGE_NS,
    MAX_UNCERTAINTY_NS, SLEW_PPM, SLEW_WINDOW_NS, WALL_CEIL_NS, WALL_FLOOR_NS,
};
use timed::{
    clock_state_rsp, decode_clock_state_req, decode_clock_state_rsp, decode_set_walltime_req,
    decode_set_walltime_rsp, encode_clock_state_req, encode_clock_state_rsp,
    encode_set_walltime_req, encode_set_walltime_rsp, set_walltime_rsp, ClockStateRsp, FrameError,
    SetWalltimeReq, SetWalltimeRsp,
};

const S: u64 = 1_000_000_000;
const MS: u64 = 1_000_000;
/// A synthetic valid time: one day above the floor.
const T0: u64 = WALL_FLOOR_NS + 86_400 * S;
/// A synthetic monotonic instant.
const M0: u64 = 40 * S;
/// 2000-01-01T00:00:00Z, the reset value of an RTC that lost power.
const Y2000_NS: u64 = 946_684_800 * S;

/// A set whose pair is read at `now` itself.
fn set(clock: &mut WallClock, source: Source, epoch_ns: u64, now: u64) -> Result<Applied, Refused> {
    clock.set(source, epoch_ns, now, 1_000, now)
}

fn rtc_anchored() -> WallClock {
    let mut clock = WallClock::new();
    assert_eq!(set(&mut clock, Source::Rtc, T0, M0).map(|a| a.kind), Ok(AppliedKind::Anchored));
    clock
}

/// Network-confirmed with `sets` accepted network sets, reading `T0 + (now − M0)`.
fn confirmed(sets: u32) -> WallClock {
    let mut clock = WallClock::new();
    for _ in 0..sets {
        assert!(set(&mut clock, Source::Network, T0, M0).is_ok());
    }
    assert_eq!(clock.now(M0), Some(T0));
    clock
}

/// Runs `attempt` and asserts it was refused with `why` and left the clock as it was.
fn refused_unchanged(
    clock: &mut WallClock,
    why: Refused,
    attempt: impl FnOnce(&mut WallClock) -> Result<Applied, Refused>,
) {
    let before = clock.clone();
    assert_eq!(attempt(clock), Err(why));
    assert_eq!(*clock, before, "a refused set must not change the state");
}

#[test]
fn unset_reads_nothing_and_reports_unset() {
    let clock = WallClock::new();
    assert_eq!(clock.now(M0), None);
    let state = clock.state(M0);
    assert_eq!(state.source, None);
    assert!(!state.rtc_anchored && !state.network_confirmed && !state.slewing);
}

#[test]
fn unset_anchors_from_rtc() {
    let mut clock = WallClock::new();
    // The pair is 300 ms old: the anchor carries it to now.
    let got = clock.set(Source::Rtc, T0, M0 - 300 * MS, 1_000_000_000, M0);
    assert_eq!(got, Ok(Applied { kind: AppliedKind::Anchored, offset_ns: 0 }));
    assert_eq!(clock.now(M0), Some(T0 + 300 * MS));
    assert_eq!(clock.now(M0 + 5 * S), Some(T0 + 300 * MS + 5 * S));
    let state = clock.state(M0);
    assert_eq!(state.source, Some(Source::Rtc));
    assert!(state.rtc_anchored && !state.network_confirmed && !state.slewing);
    assert_eq!(state.uncertainty_ns, 1_000_000_000);
}

#[test]
fn unset_anchors_from_network() {
    let mut clock = WallClock::new();
    let got = set(&mut clock, Source::Network, T0, M0);
    assert_eq!(got, Ok(Applied { kind: AppliedKind::Anchored, offset_ns: 0 }));
    assert_eq!(clock.now(M0 + S), Some(T0 + S));
    let state = clock.state(M0);
    assert_eq!(state.source, Some(Source::Network));
    assert!(!state.rtc_anchored && state.network_confirmed);
}

#[test]
fn rtc_then_network_steps_either_direction() {
    for (target, offset) in
        [(T0 + 3_600 * S, 3_600 * S as i64), (T0 - 3_600 * S, -(3_600 * S as i64))]
    {
        let mut clock = rtc_anchored();
        let got = set(&mut clock, Source::Network, target, M0);
        assert_eq!(got, Ok(Applied { kind: AppliedKind::Stepped, offset_ns: offset }));
        assert_eq!(clock.now(M0), Some(target));
        let state = clock.state(M0);
        assert_eq!(state.source, Some(Source::Network));
        assert!(state.rtc_anchored && state.network_confirmed && !state.slewing);
    }
    // Even an offset inside the slew window is a step: the RTC's second is not worth a ramp.
    let mut clock = rtc_anchored();
    let got = set(&mut clock, Source::Network, T0 + 100 * MS, M0);
    assert_eq!(got.map(|a| a.kind), Ok(AppliedKind::Stepped));
}

#[test]
fn confirmed_forward_step_beyond_window() {
    // Also after the ratchet closed: forward is always allowed.
    let mut clock = confirmed(BACKWARD_STEPS + 2);
    let target = T0 + SLEW_WINDOW_NS + 1;
    let got = set(&mut clock, Source::Network, target, M0);
    assert_eq!(
        got,
        Ok(Applied { kind: AppliedKind::Stepped, offset_ns: SLEW_WINDOW_NS as i64 + 1 })
    );
    assert_eq!(clock.now(M0), Some(target));
}

#[test]
fn confirmed_backward_step_heals_within_the_first_sets() {
    // The backward step is the second, then the third accepted network set.
    let mut clock = confirmed(1);
    let mut target = T0;
    for _ in 1..BACKWARD_STEPS {
        target -= 10 * S;
        let got = set(&mut clock, Source::Network, target, M0);
        assert_eq!(got.map(|a| a.kind), Ok(AppliedKind::Stepped));
        assert_eq!(clock.now(M0), Some(target));
    }
    // The ratchet is closed now.
    refused_unchanged(&mut clock, Refused::Backward, |c| {
        set(c, Source::Network, target - 10 * S, M0)
    });
}

#[test]
fn slew_is_continuous_and_converges() {
    for sign in [1i64, -1] {
        let mut clock = confirmed(BACKWARD_STEPS);
        let offset = sign * 200 * MS as i64;
        let target = T0.checked_add_signed(offset).unwrap_or(T0);
        let got = set(&mut clock, Source::Network, target, M0);
        assert_eq!(got, Ok(Applied { kind: AppliedKind::Slewing, offset_ns: offset }));
        // No discontinuity at the set instant.
        assert_eq!(clock.now(M0), Some(T0));
        assert!(clock.state(M0).slewing);
        // Half way: 200 s at 500 ppm is 100 ms.
        let half = clock.now(M0 + 200 * S).unwrap_or(0);
        assert_eq!(half, (T0 + 200 * S).checked_add_signed(offset / 2).unwrap_or(0));
        // 200 ms at 500 ppm takes 400 s; from there on the clock runs on the target.
        let ramp = 200 * MS * 1_000_000 / SLEW_PPM;
        assert!(clock.state(M0 + ramp - 1).slewing);
        assert!(!clock.state(M0 + ramp).slewing);
        assert_eq!(clock.now(M0 + ramp), Some(target + ramp));
        assert_eq!(clock.now(M0 + ramp + 77 * S), Some(target + ramp + 77 * S));
    }
}

#[test]
fn slew_window_edge_slews_and_one_beyond_does_not() {
    let mut clock = confirmed(BACKWARD_STEPS);
    let got = set(&mut clock, Source::Network, T0 - SLEW_WINDOW_NS, M0);
    assert_eq!(got.map(|a| a.kind), Ok(AppliedKind::Slewing));
    let mut clock = confirmed(BACKWARD_STEPS);
    refused_unchanged(&mut clock, Refused::Backward, |c| {
        set(c, Source::Network, T0 - SLEW_WINDOW_NS - 1, M0)
    });
}

#[test]
fn a_set_during_a_slew_folds_the_ramp() {
    let mut clock = confirmed(2);
    assert!(set(&mut clock, Source::Network, T0 + 400 * MS, M0).is_ok());
    // 100 s later 50 ms of the ramp are applied; a new sample says "30 ms behind the truth".
    let now = M0 + 100 * S;
    let reading = clock.now(now).unwrap_or(0);
    assert_eq!(reading, T0 + 100 * S + 50 * MS);
    let got = set(&mut clock, Source::Network, reading + 30 * MS, now);
    assert_eq!(got, Ok(Applied { kind: AppliedKind::Slewing, offset_ns: 30 * MS as i64 }));
    assert_eq!(clock.now(now), Some(reading));
    // The old target is gone: the clock ends 30 ms ahead of the folded reading, not 350 ms.
    assert_eq!(clock.now(now + 1_000 * S), Some(reading + 1_000 * S + 30 * MS));
}

/// A small deterministic generator (no dependency): xorshift64*.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// The invariant "between two sets a read never goes backward; a slew set is continuous; after
/// the third network set no backward step beyond the window; a refusal changes nothing", over
/// generated sequences of sets and reads.
#[test]
fn generated_sets_and_reads_never_go_backward_between_sets() {
    for seed in 1..=64u64 {
        let mut rng = Gen(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut clock = WallClock::new();
        let mut now = M0;
        let mut last_read: Option<u64> = None;
        let mut network_sets = 0u32;
        for _ in 0..400 {
            // Time passes: from one nanosecond to an hour, so ramps are seen mid-way and complete.
            let gap = if rng.below(4) == 0 { 4_000 * S } else { 50 * MS };
            now += 1 + rng.below(gap);
            if rng.below(3) != 0 {
                let read = clock.now(now);
                if let (Some(prev), Some(cur)) = (last_read, read) {
                    assert!(cur >= prev, "seed {seed}: read went backward between sets");
                }
                last_read = read.or(last_read);
                continue;
            }
            let source = if rng.below(5) == 0 { Source::Rtc } else { Source::Network };
            // Around the current reading (or the synthetic start): ± up to 2 s, sometimes far.
            let centre = clock.now(now).unwrap_or(T0);
            let spread = if rng.below(6) == 0 { 5_000 * S } else { 2 * S };
            let (up, down) = (rng.below(spread), rng.below(spread));
            let epoch = (centre + up).saturating_sub(down);
            let age = rng.below(MAX_PAIR_AGE_NS + MAX_PAIR_AGE_NS / 4);
            let uncertainty = rng.below(u64::from(MAX_UNCERTAINTY_NS) * 5 / 4) as u32;
            let before = clock.clone();
            let reading_before = clock.now(now);
            match clock.set(source, epoch, now.saturating_sub(age), uncertainty, now) {
                Err(_) => assert_eq!(clock, before, "seed {seed}: a refusal changed the state"),
                Ok(applied) => {
                    assert!((WALL_FLOOR_NS..=WALL_CEIL_NS).contains(&epoch));
                    assert!(age <= MAX_PAIR_AGE_NS && uncertainty <= MAX_UNCERTAINTY_NS);
                    let after = clock.now(now);
                    match applied.kind {
                        AppliedKind::Anchored => assert_eq!(reading_before, None),
                        AppliedKind::Slewing => {
                            assert_eq!(after, reading_before, "seed {seed}: slew set jumped");
                            assert!(applied.offset_ns.unsigned_abs() <= SLEW_WINDOW_NS);
                        }
                        AppliedKind::Stepped => {
                            if applied.offset_ns < 0 && before.state(now).network_confirmed {
                                assert!(
                                    network_sets < BACKWARD_STEPS,
                                    "seed {seed}: backward step after the ratchet closed"
                                );
                            }
                            // Only a step may move the reading down; start a new interval.
                            last_read = None;
                        }
                    }
                    if source == Source::Network {
                        network_sets += 1;
                    } else {
                        assert_eq!(reading_before, None, "seed {seed}: a second RTC reading");
                    }
                    if let (Some(prev), Some(cur)) = (last_read, after) {
                        assert!(cur >= prev, "seed {seed}: read went backward across a slew set");
                    }
                    last_read = after.or(last_read);
                }
            }
        }
        assert!(network_sets > BACKWARD_STEPS, "seed {seed}: the sequence must close the ratchet");
    }
}

#[test]
fn test_reject_set_without_capability() {
    // Unset, rtc-anchored and network-confirmed: a call without `time.set` is denied before
    // anything is looked at, whatever it carries, and the state is untouched.
    for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
        let before = clock.clone();
        for (epoch, unc) in [(T0 + 5 * S, 1_000), (Y2000_NS, u32::MAX)] {
            let got = clock.admit(false, Source::Network, epoch, M0, unc, M0);
            assert_eq!(got, Err(SetError::Denied));
            assert_eq!(clock, before);
        }
        assert_eq!(clock.now(M0 + S), before.now(M0 + S));
        // The same call with the capability is applied: the denial was the only reason.
        assert!(clock.admit(true, Source::Network, T0 + 5 * S, M0, 1_000, M0).is_ok());
    }
    let rsp = set_walltime_rsp(7, Err(SetError::Denied));
    assert_eq!((rsp.status, rsp.applied, rsp.offset_ns), (STATUS_DENIED, APPLIED_NONE, 0));
}

#[test]
fn test_reject_set_below_floor() {
    for source in [Source::Rtc, Source::Network] {
        for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
            refused_unchanged(&mut clock, Refused::Floor, |c| set(c, source, Y2000_NS, M0));
            refused_unchanged(&mut clock, Refused::Floor, |c| {
                set(c, source, WALL_FLOOR_NS - 1, M0)
            });
            refused_unchanged(&mut clock, Refused::Floor, |c| set(c, source, 0, M0));
        }
    }
    // The floor itself is a time.
    let mut clock = WallClock::new();
    assert!(set(&mut clock, Source::Rtc, WALL_FLOOR_NS, M0).is_ok());
    assert_eq!(WALL_FLOOR_NS, 1_796_083_200 * S);
    let rsp = set_walltime_rsp(7, Err(SetError::Refused(Refused::Floor)));
    assert_eq!((rsp.status, rsp.applied, rsp.offset_ns), (STATUS_REFUSED, APPLIED_NONE, 0));
}

/// TASK-0299 P2: after a power loss the board's power-chip RTC reads all zero (2000-01-01,
/// decoded by its own codec) — below the floor, so it is reported unset, never taken as time.
#[test]
fn test_reject_rtc_reset_value() {
    let reset_ns = pmic_rtc::decode([0; 6]).expect("decodes") * NS_PER_S_TEST;
    assert!(reset_ns < WALL_FLOOR_NS, "a reset value is never time");
}

const NS_PER_S_TEST: u64 = 1_000_000_000;

#[test]
fn test_reject_set_above_ceiling() {
    for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
        refused_unchanged(&mut clock, Refused::Ceiling, |c| {
            set(c, Source::Network, WALL_CEIL_NS + 1, M0)
        });
        refused_unchanged(&mut clock, Refused::Ceiling, |c| set(c, Source::Network, u64::MAX, M0));
        // Below the ceiling when read, above it once carried to now.
        refused_unchanged(&mut clock, Refused::Ceiling, |c| {
            c.set(Source::Network, WALL_CEIL_NS - S, M0 - 2 * S, 1_000, M0)
        });
    }
    let mut clock = WallClock::new();
    assert!(set(&mut clock, Source::Network, WALL_CEIL_NS, M0).is_ok());
    assert_eq!(WALL_CEIL_NS, 4_102_444_800 * S);
}

#[test]
fn test_reject_set_stale_pair() {
    for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
        refused_unchanged(&mut clock, Refused::Stale, |c| {
            c.set(Source::Network, T0, M0 - MAX_PAIR_AGE_NS - 1, 1_000, M0)
        });
        refused_unchanged(&mut clock, Refused::Stale, |c| c.set(Source::Network, T0, 0, 1_000, M0));
    }
    // Exactly the bound is still fresh.
    let mut clock = WallClock::new();
    assert!(clock.set(Source::Network, T0, M0 - MAX_PAIR_AGE_NS, 1_000, M0).is_ok());
    assert_eq!(clock.now(M0), Some(T0 + MAX_PAIR_AGE_NS));
}

#[test]
fn test_reject_set_pair_in_future() {
    for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
        refused_unchanged(&mut clock, Refused::Future, |c| {
            c.set(Source::Network, T0, M0 + 1, 1_000, M0)
        });
        refused_unchanged(&mut clock, Refused::Future, |c| {
            c.set(Source::Network, T0, u64::MAX, 1_000, M0)
        });
    }
}

#[test]
fn test_reject_set_uncertainty_over_bound() {
    for mut clock in [WallClock::new(), rtc_anchored(), confirmed(1)] {
        refused_unchanged(&mut clock, Refused::Uncertainty, |c| {
            c.set(Source::Network, T0, M0, MAX_UNCERTAINTY_NS + 1, M0)
        });
        refused_unchanged(&mut clock, Refused::Uncertainty, |c| {
            c.set(Source::Network, T0, M0, u32::MAX, M0)
        });
    }
    let mut clock = WallClock::new();
    assert!(clock.set(Source::Rtc, T0, M0, MAX_UNCERTAINTY_NS, M0).is_ok());
}

#[test]
fn test_reject_set_rtc_when_anchored() {
    // One RTC reading per boot, and none over a network time.
    for mut clock in [rtc_anchored(), confirmed(1), confirmed(BACKWARD_STEPS + 1)] {
        for epoch in [T0, T0 + 3_600 * S, T0 - 3_600 * S, T0 + MS] {
            refused_unchanged(&mut clock, Refused::RtcAnchored, |c| set(c, Source::Rtc, epoch, M0));
        }
    }
}

#[test]
fn test_reject_set_backward_after_confirmation() {
    let mut clock = confirmed(BACKWARD_STEPS);
    for back in [SLEW_WINDOW_NS + 1, S, 86_400 * S] {
        refused_unchanged(&mut clock, Refused::Backward, |c| {
            set(c, Source::Network, T0 - back, M0)
        });
    }
    assert_eq!(clock.now(M0 + S), Some(T0 + S));
    // The refusals did not count as sets, and they stay refusals however often they come.
    for _ in 0..40 {
        refused_unchanged(&mut clock, Refused::Backward, |c| set(c, Source::Network, T0 - S, M0));
    }
    // An RTC anchor first does not buy an extra backward step.
    let mut clock = rtc_anchored();
    for _ in 0..BACKWARD_STEPS {
        assert!(set(&mut clock, Source::Network, T0, M0).is_ok());
    }
    refused_unchanged(&mut clock, Refused::Backward, |c| set(c, Source::Network, T0 - S, M0));
}

fn valid_req() -> SetWalltimeReq {
    SetWalltimeReq {
        nonce: 0x0403_0201,
        source: Source::Network,
        epoch_ns: 0x1817_1615_1413_1211,
        mono_ns: 0x2827_2625_2423_2221,
        uncertainty_ns: 0x3433_3231,
    }
}

#[test]
fn test_reject_set_malformed_length() {
    let frame = encode_set_walltime_req(&valid_req());
    assert_eq!(frame.len(), SET_WALLTIME_REQ_LEN);
    assert_eq!(decode_set_walltime_req(&frame), Ok(valid_req()));
    let mut long = frame.to_vec();
    long.push(0);
    for bad in
        [&frame[..0], &frame[..4], &frame[..8], &frame[..SET_WALLTIME_REQ_LEN - 1], &long[..]]
    {
        assert_eq!(decode_set_walltime_req(bad), Err(FrameError::Malformed));
    }
    assert_eq!(FrameError::Malformed.status(), STATUS_MALFORMED);

    let state = encode_clock_state_req(9);
    assert_eq!(decode_clock_state_req(&state), Ok(9));
    assert_eq!(decode_clock_state_req(&state[..7]), Err(FrameError::Malformed));
    assert_eq!(decode_clock_state_req(&frame), Err(FrameError::Malformed));
}

#[test]
fn test_reject_set_bad_header_source_or_reserved() {
    let good = encode_set_walltime_req(&valid_req());
    for (at, value) in [(0, b'X'), (1, b'X'), (2, 2), (3, OP_CLOCK_STATE)] {
        let mut frame = good;
        frame[at] = value;
        assert_eq!(decode_set_walltime_req(&frame), Err(FrameError::Malformed));
    }
    for (at, value) in [(8, SOURCE_UNSET), (8, 3), (8, 0xff), (9, 1)] {
        let mut frame = good;
        frame[at] = value;
        assert_eq!(decode_set_walltime_req(&frame), Err(FrameError::InvalidArgs));
    }
    assert_eq!(FrameError::InvalidArgs.status(), STATUS_INVALID_ARGS);
}

#[test]
fn golden_set_walltime_request() {
    let frame = encode_set_walltime_req(&valid_req());
    #[rustfmt::skip]
    let golden: [u8; 30] = [
        b'T', b'M', 1, 5,
        0x01, 0x02, 0x03, 0x04,
        2, 0,
        0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
        0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28,
        0x31, 0x32, 0x33, 0x34,
    ];
    assert_eq!(frame, golden);
    assert_eq!((OP_SET_WALLTIME, OP_CLOCK_STATE, STATUS_DENIED, STATUS_REFUSED), (5, 6, 7, 8));
    assert_eq!((SOURCE_RTC, SOURCE_NETWORK), (1, 2));
}

#[test]
fn golden_set_walltime_reply() {
    let outcome = Ok(Applied { kind: AppliedKind::Slewing, offset_ns: -2 });
    let rsp = set_walltime_rsp(0x0403_0201, outcome);
    let frame = encode_set_walltime_rsp(&rsp);
    #[rustfmt::skip]
    let golden: [u8; 18] = [
        b'T', b'M', 1, 0x85,
        0,
        0x01, 0x02, 0x03, 0x04,
        3,
        0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert_eq!(frame, golden);
    assert_eq!(decode_set_walltime_rsp(&frame), Some(rsp));
    assert_eq!(decode_set_walltime_rsp(&frame[..17]), None);
    let anchored = set_walltime_rsp(1, Ok(Applied { kind: AppliedKind::Anchored, offset_ns: 0 }));
    let stepped = set_walltime_rsp(1, Ok(Applied { kind: AppliedKind::Stepped, offset_ns: 9 }));
    assert_eq!((anchored.applied, stepped.applied), (APPLIED_ANCHORED, APPLIED_STEPPED));
    assert_eq!(rsp, SetWalltimeRsp { status: 0, nonce: 0x0403_0201, applied: 3, offset_ns: -2 });
}

#[test]
fn golden_clock_state_reply() {
    let mut clock = rtc_anchored();
    assert!(set(&mut clock, Source::Network, T0, M0).is_ok());
    assert!(clock.set(Source::Network, T0 + MS, M0, 0x3433_3231 & 0x0fff_ffff, M0).is_ok());
    let rsp = clock_state_rsp(0x0403_0201, &clock.state(M0));
    let frame = encode_clock_state_rsp(&rsp);
    #[rustfmt::skip]
    let golden: [u8; 15] = [
        b'T', b'M', 1, 0x86,
        0,
        0x01, 0x02, 0x03, 0x04,
        2,
        0b111,
        0x31, 0x32, 0x33, 0x04,
    ];
    assert_eq!(frame, golden);
    assert_eq!(decode_clock_state_rsp(&frame), Some(rsp));
    assert_eq!(decode_clock_state_rsp(&frame[..14]), None);

    let unset = clock_state_rsp(1, &WallClock::new().state(M0));
    assert_eq!(
        unset,
        ClockStateRsp {
            status: STATUS_OK,
            nonce: 1,
            source: SOURCE_UNSET,
            flags: 0,
            uncertainty_ns: u32::MAX
        }
    );
    let rtc = clock_state_rsp(1, &rtc_anchored().state(M0));
    assert_eq!((rtc.source, rtc.flags), (SOURCE_RTC, FLAG_RTC_ANCHORED));
    let net = clock_state_rsp(1, &confirmed(1).state(M0));
    assert_eq!((net.source, net.flags), (SOURCE_NETWORK, FLAG_NETWORK_CONFIRMED));
    assert_eq!(FLAG_SLEWING, 4);
}
