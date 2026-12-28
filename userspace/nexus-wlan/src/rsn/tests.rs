// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: unit tests of the key handshake that need its inside: forged first and third messages
//! around the recorded ones, what a `Debug` shows, the bound of an element.

use super::*;

fn setup<'a>(our_element: &'a [u8], their_element: &'a [u8]) -> Setup<'a> {
    Setup {
        key: Secret::new([7; 32]),
        management: KeyManagement::Passphrase,
        protection: false,
        access_point: Addr([2, 0, 0, 0, 0, 0xa1]),
        station: Addr([2, 0, 0, 0, 0, 0x51]),
        our_element,
        their_element,
        our_extension: &[],
        their_extension: &[],
    }
}

#[test]
fn test_reject_security_element_longer_than_an_element() {
    let (long, longest) = ([0u8; ELEMENT_MAX + 1], [0u8; ELEMENT_MAX]);
    assert!(Handshake::new(setup(&long, &longest)).is_none());
    assert!(Handshake::new(setup(&longest, &long)).is_none());
    let handshake = Handshake::new(setup(&longest, &longest)).unwrap();
    assert!(!handshake.waits_for_proof() && !handshake.is_complete());
    // Our two elements go into one message: together they are no longer than one may be.
    let with = |ours: &'static [u8], theirs: &'static [u8]| {
        let extended =
            Setup { our_extension: ours, their_extension: theirs, ..setup(&[48, 0], &[48, 0]) };
        Handshake::new(extended).is_some()
    };
    assert!(with(&[244, 1, 0x20], &[244, 1, 0x20]) && with(&[244, 1, 0x20], &[]));
    assert!(with(&[0; ELEMENT_MAX - 2], &[]) && !with(&[0; ELEMENT_MAX - 1], &[]));
    assert!(!with(&[244, 1, 0x20], &[0; ELEMENT_MAX + 1]));
}

#[test]
fn neither_a_handshake_nor_a_step_prints_a_key_a_nonce_or_an_address() {
    let mut handshake = Handshake::new(setup(&[48, 0], &[48, 0])).unwrap();
    // A first message: descriptor version 2, pairwise, ack, a nonce, no key data.
    let mut first = [0u8; 99];
    first[..7].copy_from_slice(&[2, 3, 0, 95, 2, 0x00, 0x8a]);
    first[17..49].fill(0x11);
    let step = handshake.receive(&first, false, &[0x22; 32]).unwrap();
    let printed = std::format!("{handshake:?}");
    assert_eq!(printed, "Handshake { waits_for_proof: true, complete: false, .. }");
    let answer = "Answer(101 bytes, protected=false)";
    let printed = std::format!("{step:?}");
    let rest = "pair: None, group: None, management: None }";
    assert_eq!(printed, std::format!("Step {{ answer: {answer}, {rest}"));
    let key = GroupKey { index: 1, key: Secret::new([0x42; 16]), packet_number: 7 };
    let printed = std::format!("{key:?}");
    assert_eq!(printed, "GroupKey { index: 1, key: Secret(16 bytes), packet_number: 7 }");
}

#[test]
fn the_second_message_carries_our_extension_element_behind_our_security_element() {
    let ours = Setup { our_extension: &[244, 1, 0x20], ..setup(&[48, 2, 1, 0], &[48, 0]) };
    let mut handshake = Handshake::new(ours).unwrap();
    let mut first = [0u8; 99];
    first[..7].copy_from_slice(&[2, 3, 0, 95, 2, 0x00, 0x8a]);
    let step = handshake.receive(&first, false, &[0x22; 32]).unwrap();
    assert_eq!(step.answer.as_bytes()[97..], [0, 7, 48, 2, 1, 0, 244, 1, 0x20]);
}

/// One recorded handshake (tests/vectors/README.md): the frames of both sides, and the `key`
/// lines of what the recorded station installed on the third message.
struct Recorded {
    handshake: Handshake,
    ap: Vec<Vec<u8>>,
    sta: Vec<Vec<u8>>,
    installed: Vec<&'static str>,
}

const NONCE: core::ops::Range<usize> = 17..49;

fn hex(text: &str) -> Vec<u8> {
    let pairs = text.as_bytes().chunks(2).map(|pair| core::str::from_utf8(pair).unwrap());
    pairs.map(|pair| u8::from_str_radix(pair, 16).unwrap()).collect()
}

fn recorded() -> Vec<Recorded> {
    let cases = include_str!("../../tests/vectors/handshake.txt").split("\ncase ").skip(1);
    let read = |case: &'static str| {
        let all = move |word: &'static str| {
            case.lines().filter_map(move |line| line.strip_prefix(word)).map(hex)
        };
        let one = |word| all(word).next().unwrap();
        let (management, protection) = match case.lines().next() {
            Some("psk") => (KeyManagement::Passphrase, false),
            Some("psk-protected-management") => (KeyManagement::Passphrase, true),
            _ => (KeyManagement::PassphraseSha256, true),
        };
        let setup = Setup {
            key: Secret::read(&one("pmk ")).unwrap(),
            management,
            protection,
            access_point: Addr::read(&one("aa "), 0).unwrap(),
            station: Addr::read(&one("spa "), 0).unwrap(),
            our_element: &one("sta-rsne "),
            their_element: &one("ap-rsne "),
            our_extension: &[],
            their_extension: &[],
        };
        // What follows the second frame of the access point, up to its third.
        let third = case.split("\nap ").nth(2).unwrap();
        let mut installed: Vec<_> = third.lines().filter(|l| l.starts_with("key ")).collect();
        installed.dedup();
        let handshake = Handshake::new(setup).unwrap();
        Recorded { handshake, ap: all("ap ").collect(), sta: all("sta ").collect(), installed }
    };
    cases.map(read).collect()
}

/// The keys of a step as the recording writes them.
fn installs(step: &Step) -> Vec<String> {
    let hex = |key: &Secret<16>| -> String {
        key.expose().iter().map(|byte| std::format!("{byte:02x}")).collect()
    };
    let group = |kind, key: &GroupKey| std::format!("key {kind} {} {}", key.index, hex(&key.key));
    let pair = step.pair.iter().map(|key| std::format!("key pair 0 {}", hex(key)));
    let group_key = step.group.iter().map(|key| group("group", key));
    pair.chain(group_key).chain(step.management.iter().map(|key| group("mgmt", key))).collect()
}

/// A first message nobody but an attacker sent: another nonce, any counter.
fn forged_first(case: &Recorded, number: u8) -> Vec<u8> {
    let mut first = case.ap[0].clone();
    first[9..17].copy_from_slice(&(u64::from(number) * 1000).to_be_bytes());
    first[NONCE].fill(0xf0 ^ number);
    first
}

#[test]
fn a_forged_first_message_does_not_stall_the_handshake() {
    // One forged message and ten, before the real first message and behind it.
    for (before, behind) in [(0, 1), (1, 0), (0, 10), (10, 10)] {
        for mut case in recorded() {
            let ours: [u8; 32] = case.sta[0][NONCE].try_into().unwrap();
            // Whichever first message comes first takes the nonce; no later one takes one.
            let mut fresh = ours;
            for number in 0..before {
                let forged = forged_first(&case, number);
                let step = case.handshake.receive(&forged, false, &fresh).unwrap();
                assert_eq!(step.answer.as_bytes()[NONCE], ours);
                fresh = [0xee; 32];
            }
            let step = case.handshake.receive(&case.ap[0], false, &fresh).unwrap();
            assert_eq!(step.answer.as_bytes(), case.sta[0]);
            for number in 0..behind {
                let forged = forged_first(&case, number);
                let step = case.handshake.receive(&forged, false, &[0xee; 32]).unwrap();
                assert_eq!(step.answer.as_bytes()[NONCE], ours);
                assert!(installs(&step).is_empty() && case.handshake.waits_for_proof());
            }
            // The real third message is answered as recorded and hands out the recorded keys.
            let step = case.handshake.receive(&case.ap[1], false, &[0xee; 32]).unwrap();
            assert_eq!(step.answer.as_bytes(), case.sta[1]);
            assert_eq!(installs(&step), case.installed);
            assert!(case.handshake.is_complete() && !case.handshake.waits_for_proof());
            assert!(case.handshake.candidate.is_none(), "our nonce outlived its handshake");
            // Again it is a repeat (the counter aside), and the group message goes on.
            let again = case.handshake.receive(&case.ap[1], false, &[0xee; 32]);
            assert_eq!(again.err(), Some(Rejected::Replayed));
            let step = case.handshake.receive(&case.ap[2], false, &[0xee; 32]).unwrap();
            assert_eq!(step.answer.as_bytes(), case.sta[2]);

            // A renewal takes a new nonce of ours, and keeps it for its own first messages.
            for number in 0..2 {
                let mut first = forged_first(&case, number);
                first[9..17].copy_from_slice(&(100 + u64::from(number)).to_be_bytes());
                let renewed = [0x44 + number; 32];
                let step = case.handshake.receive(&first, true, &renewed).unwrap();
                assert_eq!(step.answer.as_bytes()[NONCE], [0x44; 32]);
                assert!(step.answer.as_bytes()[NONCE] != ours && step.answer.protected);
            }
        }
    }
}

#[test]
fn test_reject_third_message_with_an_unknown_nonce_and_a_check_that_does_not_hold() {
    for mut case in recorded() {
        // No handshake is under way: there is no nonce of ours the keys could come from.
        let idle = case.handshake.clone();
        let early = case.handshake.receive(&case.ap[1], false, &[0xee; 32]);
        assert_eq!(early.err(), Some(Rejected::Unexpected));
        assert!(case.handshake == idle);

        let ours: [u8; 32] = case.sta[0][NONCE].try_into().unwrap();
        let _ = case.handshake.receive(&case.ap[0], false, &ours).unwrap();
        let under_way = case.handshake.clone();
        // The recorded check, no check, any check: none holds under another nonce's keys.
        for check in [None, Some(0x00), Some(0x5c)] {
            let mut third = case.ap[1].clone();
            third[NONCE].fill(0xf0);
            check.into_iter().for_each(|byte| third[81..97].fill(byte));
            let forged = case.handshake.receive(&third, false, &[0xee; 32]);
            assert_eq!(forged.err(), Some(Rejected::Check));
            assert!(case.handshake == under_way, "a refused third message left a trace");
        }
        let step = case.handshake.receive(&case.ap[1], false, &[0xee; 32]).unwrap();
        assert_eq!(step.answer.as_bytes(), case.sta[1]);
        assert_eq!(installs(&step), case.installed);
        // The handshake is over: an unknown nonce has nothing to be derived with any more.
        let mut late = case.ap[1].clone();
        late[9..17].copy_from_slice(&50u64.to_be_bytes());
        late[NONCE].fill(0xf0);
        let complete = case.handshake.clone();
        let late = case.handshake.receive(&late, false, &[0xee; 32]);
        assert_eq!(late.err(), Some(Rejected::Unexpected));
        assert!(case.handshake == complete);
    }
}

/// A recorded access point sent no extension element. A station that sent one must find theirs
/// in the third message as the beacon had it: here the beacon is said to have had one.
#[test]
fn test_reject_third_message_without_the_extension_element_the_beacon_had() {
    for mut case in recorded() {
        let ours: [u8; 32] = case.sta[0][NONCE].try_into().unwrap();
        // The recorded station sent none: nothing of the access point's is compared.
        let mut plain = case.handshake.clone();
        let _ = plain.receive(&case.ap[0], false, &ours).unwrap();
        assert!(plain.receive(&case.ap[1], false, &ours).is_ok());
        // One that sent one and heard none in the beacon takes the third message as it is ...
        case.handshake.their_extension = Some(Element::new(&[], &[]).unwrap());
        let mut none_heard = case.handshake.clone();
        let _ = none_heard.receive(&case.ap[0], false, &ours).unwrap();
        assert!(none_heard.receive(&case.ap[1], false, &ours).is_ok());
        // ... and one that heard one refuses it, and is left as it was.
        case.handshake.their_extension = Some(Element::new(&[244, 1, 0x20], &[]).unwrap());
        let _ = case.handshake.receive(&case.ap[0], false, &ours).unwrap();
        let under_way = case.handshake.clone();
        let third = case.handshake.receive(&case.ap[1], false, &ours);
        assert_eq!(third.err(), Some(Rejected::Downgrade));
        assert!(case.handshake == under_way && !case.handshake.is_complete());
    }
}
