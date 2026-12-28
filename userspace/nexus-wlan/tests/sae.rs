// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: WPA3's exchange from outside: the station's side against an access point made of the
//! group's parts and against a second station's side, and every frame it must refuse. A refused
//! frame leaves it as it was: it prints the same and the true exchange still runs to its end.
//! The arithmetic's own vectors are in src/sae/group.rs, the bytes' in src/sae/wire.rs.

use nexus_wlan::addr::Addr;
use nexus_wlan::crypto::Secret;
use nexus_wlan::record::Failure;
use nexus_wlan::sae::group::{Commit, Keys, Peer, Pwe};
use nexus_wlan::sae::wire::{self, Message};
use nexus_wlan::sae::{Exchange, Point, Rejected, Step, TRIES};

const STATION: Addr = Addr([2, 0, 0, 0, 0, 0x51]);
const ACCESS_POINT: Addr = Addr([2, 0, 0, 0, 1, 1]);
const PHRASE: &[u8] = b"made-up phrase 01";
const NAME: &[u8] = b"made-up";

fn station_with(phrase: &[u8], seed: u8, counter: &mut u64) -> Exchange {
    let point = Point::derive(phrase, NAME);
    Exchange::new(&point, &Secret::new([seed; 32]), counter, STATION, ACCESS_POINT).unwrap()
}

fn station() -> Exchange {
    station_with(PHRASE, 7, &mut 0)
}

/// The other side, written here from the group's parts: it shares no state machine with ours.
struct Other {
    pwe: Pwe,
    commit: Commit,
    agreed: Option<(Keys, [u8; 32], [u8; 64])>,
}

impl Other {
    fn new(phrase: &[u8]) -> Other {
        let pwe = Pwe::new(&Point::derive(phrase, NAME), ACCESS_POINT, STATION);
        let commit = Commit::new(&pwe, &Secret::new([9; 32]), &mut 0).unwrap();
        Other { pwe, commit, agreed: None }
    }

    fn commit(&self) -> Vec<u8> {
        wire::commit(self.commit.scalar(), self.commit.element(), &[])
    }

    /// Takes the station's commit.
    fn hear(&mut self, body: &[u8]) {
        let Some(Message::Commit { group: 19, scalar, element }) = wire::read(body) else {
            panic!("the station's first frame is no commit");
        };
        let keys = self.commit.keys(&self.pwe, &Peer::read(scalar, element).unwrap()).unwrap();
        self.agreed = Some((keys, *scalar, *element));
    }

    fn confirm(&self, count: u16) -> Vec<u8> {
        let (keys, scalar, element) = self.agreed.as_ref().unwrap();
        let ours = (self.commit.scalar(), self.commit.element());
        wire::confirm(count, &keys.proof(count, ours.0, ours.1, scalar, element))
    }

    /// Whether `body` is a confirm of the station that holds.
    fn holds(&self, body: &[u8]) -> Option<u16> {
        let Some(Message::Confirm { count, proof }) = wire::read(body) else { return None };
        let (keys, scalar, element) = self.agreed.as_ref().unwrap();
        let ours = (self.commit.scalar(), self.commit.element());
        (keys.proof(count, scalar, element, ours.0, ours.1) == *proof).then_some(count)
    }

    fn key(&self) -> Secret<32> {
        self.agreed.as_ref().unwrap().0.key()
    }
}

fn sent(step: Result<Step, Rejected>) -> Vec<u8> {
    match step {
        Ok(Step::Send(body) | Step::Again(body)) => body,
        other => panic!("no frame to send: {other:?}"),
    }
}

/// A station whose commit is out and the access point that heard it.
fn committed() -> (Exchange, Other) {
    let (station, mut other) = (station(), Other::new(PHRASE));
    other.hear(&station.first());
    (station, other)
}

/// The same, with the access point's commit heard and our confirm out.
fn confirmed() -> (Exchange, Other) {
    let (mut station, other) = committed();
    let confirm = sent(station.receive(&other.commit()));
    assert_eq!(other.holds(&confirm), Some(1));
    (station, other)
}

/// `frame` is refused as `why`, and the exchange is as it was.
#[track_caller]
fn refused(station: &mut Exchange, frame: &[u8], why: Rejected) {
    let (before, first) = (format!("{station:?}"), station.first());
    assert_eq!(station.receive(frame).err(), Some(why));
    assert_eq!((format!("{station:?}"), station.first()), (before, first));
}

#[test]
fn both_sides_prove_the_password_and_hold_the_same_key() {
    let (mut station, other) = confirmed();
    assert!(station.key().is_none(), "no key before their proof");
    assert_eq!(station.receive(&other.confirm(1)), Ok(Step::Accepted));
    assert!(station.key().unwrap() == other.key());

    // Two of ours against each other: either side may be first.
    let (mut a, mut b) = (station_with(PHRASE, 1, &mut 0), station_with(PHRASE, 2, &mut 0));
    let (to_b, to_a) = (sent(a.receive(&b.first())), sent(b.receive(&a.first())));
    assert_eq!(a.receive(&to_a), Ok(Step::Accepted));
    assert_eq!(b.receive(&to_b), Ok(Step::Accepted));
    assert!(a.key().is_some() && a.key() == b.key());
    assert!(a.key() != station.key(), "other scalars, another key");
}

#[test]
fn test_reject_confirm_of_another_password() {
    let (mut station, mut other) = (station(), Other::new(b"made-up phrase 02"));
    other.hear(&station.first());
    let confirm = sent(station.receive(&other.commit()));
    assert_eq!(other.holds(&confirm), None, "our proof does not hold there");
    refused(&mut station, &other.confirm(1), Rejected::Proof);
    assert!(station.key().is_none());
}

#[test]
fn test_reject_reflected_commit() {
    let mut station = station();
    let ours = station.first();
    refused(&mut station, &ours, Rejected::Reflected);
    // Our scalar with another element, and the reverse, are somebody else's commit: checked as
    // one, and not ours to trust.
    let other = Other::new(PHRASE).commit();
    let mut half = ours.clone();
    half[40..].copy_from_slice(&other[40..]);
    assert!(station.receive(&half).is_ok());
}

#[test]
fn test_reject_commit_for_another_group() {
    let (mut station, other) = committed();
    for group in [0u16, 1, 20, 21, 0x1300] {
        let mut commit = other.commit();
        commit[6..8].copy_from_slice(&group.to_le_bytes());
        refused(&mut station, &commit, Rejected::Group);
    }
    assert!(station.receive(&other.commit()).is_ok());
}

#[test]
fn test_reject_commit_with_the_other_methods_status() {
    let (mut station, other) = committed();
    let mut commit = other.commit();
    commit[4] = 0;
    refused(&mut station, &commit, Rejected::Method);
    assert_eq!(Rejected::Method.failure(), None, "dropped, the join goes on");
    assert!(station.receive(&other.commit()).is_ok());
}

#[test]
fn test_reject_commit_scalar_out_of_range() {
    let (mut station, other) = committed();
    let order = [
        0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63,
        0x25, 0x51,
    ];
    let mut one = [0u8; 32];
    one[31] = 1;
    for scalar in [[0u8; 32], one, order, [0xff; 32]] {
        let mut commit = other.commit();
        commit[8..40].copy_from_slice(&scalar);
        refused(&mut station, &commit, Rejected::Scalar);
    }
    assert!(station.receive(&other.commit()).is_ok());
}

#[test]
fn test_reject_commit_element_off_the_curve() {
    let (mut station, other) = committed();
    for bit in (0..512).step_by(37) {
        let mut commit = other.commit();
        commit[40 + bit / 8] ^= 1 << (bit % 8);
        refused(&mut station, &commit, Rejected::Element);
    }
    for coordinates in [[0u8; 64], [0xff; 64]] {
        let mut commit = other.commit();
        commit[40..].copy_from_slice(&coordinates);
        refused(&mut station, &commit, Rejected::Element);
    }
    assert!(station.receive(&other.commit()).is_ok());
}

#[test]
fn test_reject_confirm_before_a_commit() {
    let (mut station, other) = committed();
    refused(&mut station, &other.confirm(1), Rejected::Unexpected);
    assert!(station.key().is_none());
}

#[test]
fn test_reject_confirm_that_does_not_hold() {
    let (mut station, other) = confirmed();
    let good = other.confirm(1);
    for at in 6..good.len() {
        let mut forged = good.clone();
        forged[at] ^= 0x01;
        refused(&mut station, &forged, Rejected::Proof);
    }
    // No proof comes: our confirm goes out again with the next count, then the join ends as what
    // a wrong password is.
    for count in 2..=u16::from(TRIES) {
        let again = station.deadline().unwrap();
        assert_eq!(other.holds(&again), Some(count));
    }
    assert_eq!(station.deadline(), Err(Failure::WrongKey));
    assert!(station.key().is_none());
}

#[test]
fn test_reject_endless_token_demands() {
    let (mut station, other) = committed();
    let bare = station.first();
    let demand = |token: &[u8]| {
        let mut body = vec![3, 0, 1, 0, 76, 0, 19, 0, 255, token.len() as u8 + 1, 93];
        body.extend_from_slice(token);
        body
    };
    // Every demand is answered with the SAME commit and the token demanded last, and takes a try.
    for round in 1..TRIES {
        let token = [round; 5];
        let again = sent(station.receive(&demand(&token)));
        assert_eq!(again[..bare.len()], bare[..]);
        assert_eq!(again[bare.len()..], [&[255, 6, 93][..], &token].concat());
        assert_eq!(station.first(), again);
    }
    refused(&mut station, &demand(&[9; 5]), Rejected::Tokens);
    assert_eq!(Rejected::Tokens.failure(), Some(Failure::Refused));
    // The tries are the exchange's: none is left for a deadline either.
    assert_eq!(station.deadline(), Err(Failure::Timeout));
    // A demand for another group, and one after the commit was answered, are not ours.
    let (mut station, _) = committed();
    let mut foreign = demand(&[1; 5]);
    foreign[6] = 20;
    refused(&mut station, &foreign, Rejected::Group);
    let _ = sent(station.receive(&other.commit()));
    refused(&mut station, &demand(&[1; 5]), Rejected::Unexpected);
}

#[test]
fn test_reject_token_longer_than_its_bound() {
    let (mut station, _) = committed();
    let mut long = vec![3, 0, 1, 0, 76, 0, 19, 0, 255, 255, 93];
    long.extend_from_slice(&[7; 254]);
    refused(&mut station, &long, Rejected::Malformed);
    let mut longest = vec![3, 0, 1, 0, 76, 0, 19, 0, 255, 254, 93];
    longest.extend_from_slice(&[7; 253]);
    assert_eq!(sent(station.receive(&longest)).len(), station.first().len());
    assert_eq!(station.first().len(), 6 + 2 + 32 + 64 + 3 + 253);
}

#[test]
fn test_reject_truncated_commit_or_confirm() {
    let (mut station, other) = committed();
    let commit = other.commit();
    for len in 0..commit.len() {
        refused(&mut station, &commit[..len], Rejected::Malformed);
    }
    let _ = sent(station.receive(&commit));
    let confirm = other.confirm(1);
    for len in 0..confirm.len() {
        refused(&mut station, &confirm[..len], Rejected::Malformed);
    }
    assert_eq!(station.receive(&confirm), Ok(Step::Accepted));
}

#[test]
fn generated_frames_are_refused_and_change_nothing() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    };
    let (mut waiting, _) = committed();
    let (mut proving, _) = confirmed();
    let heads: [[u8; 6]; 5] =
        [[3, 0, 1, 0, 126, 0], [3, 0, 1, 0, 0, 0], [3, 0, 2, 0, 0, 0], [0; 6], [3, 0, 3, 0, 0, 0]];
    for len in (6..140).chain([200, 400, 2304]) {
        for head in heads {
            let mut body: Vec<u8> = (0..len).map(|_| next()).collect();
            body[..6].copy_from_slice(&head);
            // The group is ours in half of them, so that the scalar and the element are reached.
            if len > 8 && next() & 1 == 0 {
                body[6..8].copy_from_slice(&[19, 0]);
            }
            for station in [&mut waiting, &mut proving] {
                let before = format!("{station:?}");
                assert!(station.receive(&body).is_err(), "{len} bytes behind {head:?}");
                assert_eq!(format!("{station:?}"), before);
            }
        }
    }
}

#[test]
fn a_repeated_commit_gets_our_confirm_again_and_another_one_is_dropped() {
    let (mut station, other) = confirmed();
    // Our confirm did not arrive: the access point sends its commit again.
    let again = station.receive(&other.commit());
    assert!(matches!(again, Ok(Step::Again(_))), "nothing moved, no wait begins anew");
    assert_eq!(other.holds(&sent(again)), Some(2));
    // Another commit now is not the access point's: the keys agreed stay.
    let mut stranger = Other::new(PHRASE);
    stranger.commit = Commit::new(&stranger.pwe, &Secret::new([3; 32]), &mut 0).unwrap();
    refused(&mut station, &stranger.commit(), Rejected::Unexpected);
    assert_eq!(station.receive(&other.confirm(1)), Ok(Step::Accepted));
    assert!(station.key().unwrap() == other.key());
    refused(&mut station, &other.commit(), Rejected::Unexpected);
}

#[test]
fn a_later_confirm_of_an_accepted_exchange_is_answered_once() {
    let (mut station, other) = confirmed();
    assert_eq!(station.receive(&other.confirm(1)), Ok(Step::Accepted));
    // Ours did not arrive: theirs comes again with the next count, and is answered with the last.
    let answer = station.receive(&other.confirm(2));
    assert!(matches!(answer, Ok(Step::Again(_))));
    assert_eq!(other.holds(&sent(answer)), Some(u16::MAX));
    // The same one again, an older one, the last count, and one that does not hold: nothing.
    for count in [2, 1, u16::MAX] {
        refused(&mut station, &other.confirm(count), Rejected::Unexpected);
    }
    let mut forged = other.confirm(3);
    forged[20] ^= 1;
    refused(&mut station, &forged, Rejected::Proof);
    assert!(station.key().unwrap() == other.key());
    assert_eq!(station.deadline(), Err(Failure::Timeout), "nothing of it is awaited any more");
}

#[test]
fn an_exchange_nobody_answers_ends_by_itself() {
    let mut station = station();
    let first = station.first();
    for _ in 1..TRIES {
        assert_eq!(station.deadline().as_ref(), Ok(&first), "the same commit, not a new one");
    }
    assert_eq!(station.deadline(), Err(Failure::Timeout));
    assert_eq!(station.deadline(), Err(Failure::Timeout));
}

#[test]
fn a_status_ends_the_exchange_only_where_it_answers_what_was_sent() {
    let status = |step: u8, code: u8| [3, 0, step, 0, code, 0];
    let (mut station, other) = committed();
    refused(&mut station, &status(1, 77), Rejected::NoGroup);
    refused(&mut station, &status(1, 1), Rejected::Refused);
    refused(&mut station, &status(2, 15), Rejected::Unexpected);
    let _ = sent(station.receive(&other.commit()));
    refused(&mut station, &status(2, 15), Rejected::ProofRefused);
    refused(&mut station, &status(1, 77), Rejected::Unexpected);
    assert_eq!(station.receive(&other.confirm(1)), Ok(Step::Accepted));
    refused(&mut station, &status(2, 15), Rejected::Unexpected);
    refused(&mut station, &status(1, 1), Rejected::Unexpected);

    assert_eq!(Rejected::NoGroup.failure(), Some(Failure::Unsupported));
    assert_eq!(Rejected::Refused.failure(), Some(Failure::Refused));
    assert_eq!(Rejected::ProofRefused.failure(), Some(Failure::WrongKey));
    for dropped in [
        Rejected::Malformed,
        Rejected::Unexpected,
        Rejected::Group,
        Rejected::Scalar,
        Rejected::Element,
        Rejected::Reflected,
        Rejected::Method,
        Rejected::Infinity,
        Rejected::Proof,
    ] {
        assert_eq!(dropped.failure(), None, "{dropped:?} only drops the frame");
    }
}

#[test]
fn no_two_exchanges_of_one_seed_share_a_scalar() {
    let mut counter = 0;
    let first = station_with(PHRASE, 7, &mut counter).first();
    let second = station_with(PHRASE, 7, &mut counter).first();
    assert_eq!(counter, 2);
    assert!(first[8..40] != second[8..40] && first[40..] != second[40..]);
    // The same seed and count give the same commit: all that is fresh comes in from outside.
    assert_eq!(station_with(PHRASE, 7, &mut 0).first(), first);
    assert!(station_with(PHRASE, 8, &mut 0).first() != first);
}

#[test]
fn nothing_of_an_exchange_prints_a_scalar_a_point_or_a_key() {
    let (mut station, other) = committed();
    let mut printed = format!("{station:?}");
    assert_eq!(printed, "Exchange { state: \"committed\", tries: 3, .. }");
    let step = station.receive(&other.commit());
    printed += &format!(" {station:?} {:?}", step.as_ref().map(|_| "sent"));
    let done = station.receive(&other.confirm(1));
    printed += &format!(" {station:?} {done:?} {:?}", station.key());
    printed += &format!(" {:?} {:?}", Point::derive(PHRASE, NAME), station.receive(&[3, 0]));
    assert!(printed.ends_with("Ok(Accepted) Some(Secret(32 bytes)) Point(64 bytes) Err(Malformed)"));
    // Neither the key nor a scalar or coordinate of either side, in any way a `Debug` writes bytes.
    let key = *station.key().unwrap().expose();
    let (ours, theirs) = (station.first(), other.commit());
    for secret in [&key[..], &ours[8..40], &ours[40..72], &theirs[8..40], &theirs[72..]] {
        let hex: Vec<String> = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        let decimal: Vec<String> = secret.iter().map(|byte| format!("{byte}")).collect();
        for shown in [hex.join(""), hex[..6].join(", "), decimal[..6].join(", ")] {
            assert!(!printed.contains(&shown) && !printed.contains(&shown.to_uppercase()));
        }
    }
}
