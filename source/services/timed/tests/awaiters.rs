// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: contract tests of `OP_AWAIT_WALLTIME` (RFC-0131): who is held, who is answered at
//! once, the bounds, "exactly once" over generated sequences, and the wire goldens.
//! OWNERS: @runtime
//! TEST_COVERAGE: this file

use timed::awaiters::{satisfied, AwaitReject, Awaiters, Verdict};
use timed::protocol::*;
use timed::wall::{Source, WallClock, WALL_FLOOR_NS};
use timed::{
    clock_state_rsp, decode_await_walltime_req, decode_await_walltime_rsp, decode_clock_state_rsp,
    encode_await_walltime_req, encode_await_walltime_rsp, encode_clock_state_req, AwaitWalltimeReq,
    ClockStateRsp, FrameError,
};

const S: u64 = 1_000_000_000;
/// A synthetic monotonic instant.
const NOW: u64 = 40 * S;
/// A synthetic valid time.
const T0: u64 = WALL_FLOOR_NS + 86_400 * S;

/// The service's glue, as the handler runs it: the clock, the held callers, and every answer
/// given as (caller, source on the wire).
struct Model {
    clock: WallClock,
    held: Awaiters<u32>,
    answers: Vec<(u32, u8)>,
}

impl Model {
    fn new() -> Self {
        Self { clock: WallClock::new(), held: Awaiters::new(), answers: Vec::new() }
    }

    fn source(&self, now: u64) -> u8 {
        clock_state_rsp(0, &self.clock.state(now)).source
    }

    /// An await for any anchor arrives.
    fn request(&mut self, who: u32, deadline: u64, now: u64) -> Result<(), AwaitReject> {
        self.request_for(who, None, deadline, now)
    }

    /// An await arrives; a refusal is returned, an answer or a hold is recorded.
    fn request_for(
        &mut self,
        who: u32,
        want: Option<Source>,
        deadline: u64,
        now: u64,
    ) -> Result<(), AwaitReject> {
        let current = self.clock.state(now).source;
        match self.held.verdict(current, want, deadline, now) {
            Verdict::Refuse(why) => Err(why),
            Verdict::AtOnce => {
                self.answers.push((who, self.source(now)));
                Ok(())
            }
            Verdict::Hold => {
                assert!(
                    self.held.hold(deadline, want, who, who).is_ok(),
                    "the verdict said there is room"
                );
                Ok(())
            }
        }
    }

    /// A set arrives (with or without `time.set`); afterwards the handler releases.
    fn set(&mut self, allowed: bool, source: Source, epoch: u64, now: u64) {
        let _ = self.clock.admit(allowed, source, epoch, now, 1_000, now);
        let wire = self.source(now);
        let answers = &mut self.answers;
        self.held.take_satisfied(self.clock.state(now).source, |_, who| answers.push((who, wire)));
    }

    /// The loop's deadline fires.
    fn fire(&mut self, now: u64) {
        let wire = self.source(now);
        let answers = &mut self.answers;
        self.held.take_due(now, |_, who| answers.push((who, wire)));
        // Nobody outlives a fire at or after its deadline.
        assert!(self.held.next_deadline().is_none_or(|deadline| deadline > now));
    }
}

#[test]
fn answered_at_once_when_anchored() {
    let mut m = Model::new();
    m.set(true, Source::Rtc, T0, NOW);
    assert_eq!(m.request(1, NOW + 5 * S, NOW), Ok(()));
    assert_eq!(m.answers, [(1, SOURCE_RTC)]);
    assert!(m.held.is_empty());
    assert_eq!(m.held.next_deadline(), None);
}

#[test]
fn answered_at_once_when_the_deadline_is_past() {
    let mut m = Model::new();
    assert_eq!(m.request(1, NOW, NOW), Ok(()));
    assert_eq!(m.request(2, 0, NOW), Ok(()));
    assert_eq!(m.answers, [(1, SOURCE_UNSET), (2, SOURCE_UNSET)]);
    assert!(m.held.is_empty());
}

#[test]
fn answered_on_anchor() {
    for source in [Source::Rtc, Source::Network] {
        let mut m = Model::new();
        assert_eq!(m.request(1, NOW + 20 * S, NOW), Ok(()));
        assert_eq!(m.request(2, NOW + 10 * S, NOW), Ok(()));
        assert!(m.answers.is_empty());
        assert_eq!(m.held.next_deadline(), Some(NOW + 10 * S));
        // A denied set and a refused one (below the floor) anchor nothing: nobody is answered.
        m.set(false, source, T0, NOW + S);
        m.set(true, source, 946_684_800 * S, NOW + S);
        assert!(m.answers.is_empty());
        // The anchoring set answers every awaiter, whatever its deadline.
        m.set(true, source, T0, NOW + 2 * S);
        let wire = if source == Source::Rtc { SOURCE_RTC } else { SOURCE_NETWORK };
        m.answers.sort_unstable();
        assert_eq!(m.answers, [(1, wire), (2, wire)]);
        assert!(m.held.is_empty());
        assert_eq!(m.held.next_deadline(), None);
        // Nothing is left for the deadlines to answer a second time.
        m.fire(NOW + 30 * S);
        assert_eq!(m.answers.len(), 2);
    }
}

#[test]
fn answered_at_deadline_unset() {
    let mut m = Model::new();
    assert_eq!(m.request(1, NOW + 3 * S, NOW), Ok(()));
    assert_eq!(m.request(2, NOW + 7 * S, NOW), Ok(()));
    // Not before the deadline.
    m.fire(NOW + 3 * S - 1);
    assert!(m.answers.is_empty());
    m.fire(NOW + 3 * S);
    assert_eq!(m.answers, [(1, SOURCE_UNSET)]);
    // The loop arms the next one.
    assert_eq!(m.held.next_deadline(), Some(NOW + 7 * S));
    m.fire(NOW + 7 * S);
    assert_eq!(m.answers, [(1, SOURCE_UNSET), (2, SOURCE_UNSET)]);
    assert!(m.held.is_empty());
    // The state an unset answer carries.
    let rsp = clock_state_rsp(9, &m.clock.state(NOW + 7 * S));
    assert_eq!(
        rsp,
        ClockStateRsp {
            status: STATUS_OK,
            nonce: 9,
            source: SOURCE_UNSET,
            flags: 0,
            uncertainty_ns: u32::MAX
        }
    );
}

#[test]
fn an_awaiter_never_changes_the_clock() {
    for anchor in [false, true] {
        let mut m = Model::new();
        if anchor {
            m.set(true, Source::Network, T0, NOW);
        }
        let before = m.clock.clone();
        for who in 0..20 {
            let _ = m.request(who, NOW + u64::from(who) * S, NOW);
        }
        m.fire(NOW + 60 * S);
        assert_eq!(m.clock, before);
    }
}

#[test]
fn test_reject_await_deadline_beyond_bound() {
    let mut m = Model::new();
    // Exactly the bound is held; one nanosecond more is refused, also when it could be
    // answered at once (the bound is on the input).
    assert_eq!(m.request(1, NOW + MAX_AWAIT_NS, NOW), Ok(()));
    assert_eq!(m.request(2, NOW + MAX_AWAIT_NS + 1, NOW), Err(AwaitReject::BeyondBound));
    assert_eq!(m.request(3, u64::MAX, NOW), Err(AwaitReject::BeyondBound));
    m.set(true, Source::Rtc, T0, NOW);
    assert_eq!(m.request(4, NOW + MAX_AWAIT_NS + 1, NOW), Err(AwaitReject::BeyondBound));
    assert_eq!(m.answers, [(1, SOURCE_RTC)]);
    assert_eq!(AwaitReject::BeyondBound.status(), STATUS_INVALID_ARGS);
    assert_eq!(MAX_AWAIT_NS, 30 * S);
    // No overflow near the end of the clock.
    let late = Awaiters::<u32>::new();
    assert_eq!(late.verdict(None, None, u64::MAX, u64::MAX - 1), Verdict::Hold);
}

#[test]
fn test_reject_await_over_limit() {
    let mut m = Model::new();
    for who in 0..MAX_AWAITERS as u32 {
        assert_eq!(m.request(who, NOW + 10 * S + u64::from(who), NOW), Ok(()));
    }
    assert_eq!(m.request(99, NOW + 10 * S, NOW), Err(AwaitReject::OverLimit));
    // The set itself hands a ninth caller back, whatever the verdict said.
    assert_eq!(m.held.hold(NOW + 10 * S, None, 99, 99), Err(99));
    assert!(m.answers.is_empty());
    assert_eq!(AwaitReject::OverLimit.status(), STATUS_OVER_LIMIT);
    assert_eq!(MAX_AWAITERS, 8);
    // A deadline frees a place; a full set still answers a past deadline at once.
    assert_eq!(m.request(100, NOW, NOW), Ok(()));
    m.fire(NOW + 10 * S);
    assert_eq!(m.request(101, NOW + 25 * S, NOW + 10 * S), Ok(()));
    assert_eq!(m.request(102, NOW + 25 * S, NOW + 10 * S), Err(AwaitReject::OverLimit));
    // The anchor answers the eight held, each once.
    m.set(true, Source::Network, T0, NOW + 11 * S);
    let mut who: Vec<u32> = m.answers.iter().map(|a| a.0).collect();
    who.sort_unstable();
    assert_eq!(who, [0, 1, 2, 3, 4, 5, 6, 7, 100, 101]);
}

fn await_req() -> AwaitWalltimeReq {
    AwaitWalltimeReq {
        nonce: 0x0403_0201,
        want: Some(Source::Network),
        deadline_mono_ns: 0x1817_1615_1413_1211,
    }
}

/// The RTC anchors first; a caller waiting for network time is not answered by it.
#[test]
fn answered_only_by_the_wanted_source() {
    let mut m = Model::new();
    assert_eq!(m.request_for(1, Some(Source::Network), NOW + 20 * S, NOW), Ok(()));
    assert_eq!(m.request_for(2, None, NOW + 20 * S, NOW), Ok(()));
    assert_eq!(m.request_for(3, Some(Source::Rtc), NOW + 20 * S, NOW), Ok(()));
    // The RTC set answers "any" and "rtc", not "network".
    m.set(true, Source::Rtc, T0, NOW + S);
    m.answers.sort_unstable();
    assert_eq!(m.answers, [(2, SOURCE_RTC), (3, SOURCE_RTC)]);
    assert_eq!(m.held.next_deadline(), Some(NOW + 20 * S));
    // Arriving now: "network" is held, "any" and "rtc" are answered at once.
    assert_eq!(m.request_for(4, Some(Source::Network), NOW + 25 * S, NOW + 2 * S), Ok(()));
    assert_eq!(m.request_for(5, None, NOW + 25 * S, NOW + 2 * S), Ok(()));
    assert_eq!(m.request_for(6, Some(Source::Rtc), NOW + 25 * S, NOW + 2 * S), Ok(()));
    assert_eq!(m.answers[2..], [(5, SOURCE_RTC), (6, SOURCE_RTC)]);
    // A denied and a refused network set leave the clock on the RTC: still held.
    m.set(false, Source::Network, T0, NOW + 3 * S);
    m.set(true, Source::Network, 946_684_800 * S, NOW + 3 * S);
    assert_eq!(m.answers.len(), 4);
    // The network set answers both network awaiters.
    m.set(true, Source::Network, T0 + 4 * S, NOW + 4 * S);
    assert_eq!(m.answers[4..], [(1, SOURCE_NETWORK), (4, SOURCE_NETWORK)]);
    assert!(m.held.is_empty());
    // From here "network" is at once; "rtc" can no longer come true and ends at its deadline,
    // with the state as it is then.
    assert_eq!(m.request_for(7, Some(Source::Network), NOW + 30 * S, NOW + 5 * S), Ok(()));
    assert_eq!(m.request_for(8, Some(Source::Rtc), NOW + 9 * S, NOW + 5 * S), Ok(()));
    assert_eq!(m.answers[6..], [(7, SOURCE_NETWORK)]);
    m.set(true, Source::Network, T0 + 6 * S, NOW + 6 * S);
    assert_eq!(m.answers.len(), 7);
    m.fire(NOW + 9 * S);
    assert_eq!(m.answers[7..], [(8, SOURCE_NETWORK)]);
    assert!(m.held.is_empty());
}

/// A network awaiter the network never answers gets the RTC state at its deadline.
#[test]
fn a_wanted_source_that_does_not_come_ends_at_the_deadline() {
    let mut m = Model::new();
    assert_eq!(m.request_for(1, Some(Source::Network), NOW + 5 * S, NOW), Ok(()));
    m.set(true, Source::Rtc, T0, NOW + S);
    assert!(m.answers.is_empty());
    m.fire(NOW + 5 * S);
    assert_eq!(m.answers, [(1, SOURCE_RTC)]);
}

#[test]
fn test_reject_await_unknown_source() {
    let good = encode_await_walltime_req(&await_req());
    // want_source beyond the known sources, or a reserved byte that is not zero.
    for (at, value) in [(8, 3), (8, 0x7f), (8, 0xff), (9, 1), (10, 1), (11, 0x80)] {
        let mut frame = good;
        frame[at] = value;
        assert_eq!(decode_await_walltime_req(&frame), Err(FrameError::InvalidArgs));
    }
    assert_eq!(FrameError::InvalidArgs.status(), STATUS_INVALID_ARGS);
    // The three values that are sources.
    for (wire, want) in [
        (SOURCE_UNSET, None),
        (SOURCE_RTC, Some(Source::Rtc)),
        (SOURCE_NETWORK, Some(Source::Network)),
    ] {
        let mut frame = good;
        frame[8] = wire;
        assert_eq!(decode_await_walltime_req(&frame).map(|req| req.want), Ok(want));
        let req = AwaitWalltimeReq { want, ..await_req() };
        assert_eq!(encode_await_walltime_req(&req), frame);
    }
}

#[test]
fn test_reject_await_malformed_length() {
    let frame = encode_await_walltime_req(&await_req());
    assert_eq!(decode_await_walltime_req(&frame), Ok(await_req()));
    let mut long = frame.to_vec();
    long.push(0);
    // Also the 16 bytes of the layout before the wanted source.
    for bad in [&frame[..0], &frame[..4], &frame[..8], &frame[..16], &frame[..19], &long[..]] {
        assert_eq!(decode_await_walltime_req(bad), Err(FrameError::Malformed));
    }
    // A wrong header, or another op of the same family.
    for (at, value) in [(0, b'X'), (1, b'X'), (2, 2), (3, OP_CLOCK_STATE)] {
        let mut wrong = frame;
        wrong[at] = value;
        assert_eq!(decode_await_walltime_req(&wrong), Err(FrameError::Malformed));
    }
    assert_eq!(decode_await_walltime_req(&encode_clock_state_req(1)), Err(FrameError::Malformed));
    assert_eq!(FrameError::Malformed.status(), STATUS_MALFORMED);
}

#[test]
fn golden_await_walltime_request() {
    #[rustfmt::skip]
    let golden: [u8; 20] = [
        b'T', b'M', 1, 7,
        0x01, 0x02, 0x03, 0x04,
        2, 0, 0, 0,
        0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
    ];
    assert_eq!(encode_await_walltime_req(&await_req()), golden);
    assert_eq!((OP_AWAIT_WALLTIME, AWAIT_WALLTIME_REQ_LEN), (7, 20));
}

#[test]
fn golden_await_walltime_reply() {
    let rsp = ClockStateRsp {
        status: STATUS_OK,
        nonce: 0x0403_0201,
        source: SOURCE_RTC,
        flags: FLAG_RTC_ANCHORED,
        uncertainty_ns: 0x3433_3231,
    };
    let frame = encode_await_walltime_rsp(&rsp);
    #[rustfmt::skip]
    let golden: [u8; 15] = [
        b'T', b'M', 1, 0x87,
        0,
        0x01, 0x02, 0x03, 0x04,
        1,
        0b001,
        0x31, 0x32, 0x33, 0x34,
    ];
    assert_eq!(frame, golden);
    assert_eq!(decode_await_walltime_rsp(&frame), Some(rsp));
    assert_eq!(decode_await_walltime_rsp(&frame[..14]), None);
    // The two replies share a layout, not an op: neither decodes as the other.
    assert_eq!(decode_clock_state_rsp(&frame), None);
    assert_eq!(decode_await_walltime_rsp(&timed::encode_clock_state_rsp(&rsp)), None);
}

/// xorshift64*, no dependency.
struct Gen(u64);

impl Gen {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound
    }
}

/// Over generated sequences of awaits, deadline fires and sets: every admitted caller is
/// answered exactly once, none later than the first fire at or after its deadline, the bound
/// holds, and nobody is held whose wanted source the clock is on.
#[test]
fn generated_sequences_answer_every_awaiter_exactly_once() {
    for seed in 1..=64u64 {
        let mut rng = Gen(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut m = Model::new();
        let mut now = NOW;
        let mut admitted: Vec<(u32, u64, Option<Source>)> = Vec::new();
        // The RTC and the network anchor somewhere in the sequence, or (one seed in four) never.
        let never = seed % 4 == 0;
        let rtc_at = if never { u64::MAX } else { rng.below(200) };
        let network_at = if never { u64::MAX } else { rng.below(300) };
        for step in 0..300u64 {
            now += 1 + rng.below(2 * S);
            match rng.below(4) {
                0 => m.fire(now),
                1 if step >= network_at => m.set(true, Source::Network, T0 + step * S, now),
                1 if step >= rtc_at => m.set(true, Source::Rtc, T0 + step * S, now),
                // Denied, or refused below the floor: the clock stays as it is.
                1 => m.set(rng.below(2) == 0, Source::Rtc, 946_684_800 * S, now),
                _ => {
                    let who = step as u32;
                    let want =
                        [None, Some(Source::Rtc), Some(Source::Network)][rng.below(3) as usize];
                    let deadline = (now + rng.below(40 * S)).saturating_sub(5 * S);
                    if m.request_for(who, want, deadline, now).is_ok() {
                        admitted.push((who, deadline, want));
                    }
                }
            }
            let waiting: Vec<_> = admitted
                .iter()
                .filter(|(who, ..)| !m.answers.iter().any(|a| a.0 == *who))
                .collect();
            assert_eq!(waiting.len(), admitted.len() - m.answers.len());
            assert!(waiting.len() <= MAX_AWAITERS, "seed {seed}: the bound broke");
            let current = m.clock.state(now).source;
            for (_, _, want) in &waiting {
                assert!(!satisfied(current, *want), "seed {seed}: held though its want holds");
            }
            // The loop fires at the earliest deadline; the model fires late here, so only the
            // deadline source is checked: it names the earliest unanswered deadline.
            let earliest = waiting.iter().map(|(_, deadline, _)| *deadline).min();
            assert_eq!(m.held.next_deadline(), earliest, "seed {seed}: wrong deadline armed");
        }
        m.fire(u64::MAX);
        let mut answered: Vec<u32> = m.answers.iter().map(|a| a.0).collect();
        answered.sort_unstable();
        let mut expected: Vec<u32> = admitted.iter().map(|a| a.0).collect();
        expected.sort_unstable();
        assert_eq!(answered, expected, "seed {seed}: not exactly once");
    }
}
