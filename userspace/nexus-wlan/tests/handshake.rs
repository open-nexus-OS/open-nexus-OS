// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the key handshake against a recording of an independent access point and station
//! (tests/vectors/README.md): every answer byte for byte, every key once. Then what must never
//! happen: a key handed out twice, a counter going back, a refused frame leaving a trace. Frames
//! the recording lacks (repeats, a renewal) are built here as an access point builds them.

use std::sync::OnceLock;

use nexus_wlan::addr::Addr;
use nexus_wlan::crypto::{
    message_check, pair_keys, wrap_key_data, Family, KeyData, PairKeys, Secret,
};
use nexus_wlan::ie::KeyManagement;
use nexus_wlan::rsn::{GroupKey, Handshake, Rejected, Setup, Step};
use nexus_wlan::secret::{derive, NetworkKey};
use proptest::prelude::*;

/// Header (4), descriptor (1), information (2), key length (2), counter (8): the nonce follows.
const NONCE: std::ops::Range<usize> = 17..49;
const COUNTER: std::ops::Range<usize> = 9..17;
const PACKET_NUMBER: std::ops::Range<usize> = 65..71;
const CHECK_FIELD: std::ops::Range<usize> = 81..97;
const DATA: usize = 99;

const PAIRWISE: u16 = 0x0008;
const INSTALL: u16 = 0x0040;
const ACK: u16 = 0x0080;
const CHECK: u16 = 0x0100;
const SECURE: u16 = 0x0200;
const ENCRYPTED: u16 = 0x1000;
const FIRST: u16 = PAIRWISE | ACK;
const THIRD: u16 = PAIRWISE | INSTALL | ACK | CHECK | SECURE | ENCRYPTED;
const GROUP: u16 = ACK | CHECK | SECURE | ENCRYPTED;

/// Index, key, first packet number.
type Key = (u8, Vec<u8>, u64);

/// The keys one frame made the station install.
#[derive(Clone, Debug, Default, PartialEq)]
struct Handed {
    pair: Option<Key>,
    group: Option<Key>,
    management: Option<Key>,
}

fn handed(step: &Step) -> Handed {
    let group = |key: &GroupKey| (key.index, key.key.expose().to_vec(), key.packet_number);
    Handed {
        pair: step.pair.as_ref().map(|key| (0, key.expose().to_vec(), 0)),
        group: step.group.as_ref().map(group),
        management: step.management.as_ref().map(group),
    }
}

/// One recorded handshake: the frames of each side in their order.
struct Case {
    label: &'static str,
    name: &'static str,
    passphrase: &'static str,
    pmk: &'static str,
    access_point: Addr,
    station: Addr,
    their_element: Vec<u8>,
    our_element: Vec<u8>,
    ap: Vec<Vec<u8>>,
    sta: Vec<Vec<u8>>,
    /// What the station installed on `ap[i]`.
    handed: Vec<Handed>,
}

fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn cases() -> &'static [Case] {
    static CASES: OnceLock<Vec<Case>> = OnceLock::new();
    CASES.get_or_init(|| {
        let cases = include_str!("vectors/handshake.txt").split("\ncase ").skip(1);
        cases.map(Case::read).collect()
    })
}

impl Case {
    fn read(text: &'static str) -> Case {
        let all = |word: &'static str| text.lines().filter_map(move |line| line.strip_prefix(word));
        let one = |word| all(word).next().unwrap();
        let mut case = Case {
            label: text.lines().next().unwrap(),
            name: one("name "),
            passphrase: one("passphrase "),
            pmk: one("pmk "),
            access_point: Addr::read(&hex(one("aa ")), 0).unwrap(),
            station: Addr::read(&hex(one("spa ")), 0).unwrap(),
            their_element: hex(one("ap-rsne ")),
            our_element: hex(one("sta-rsne ")),
            ap: all("ap ").map(hex).collect(),
            sta: all("sta ").map(hex).collect(),
            handed: Vec::new(),
        };
        // A `key` line and the `seq` line behind it belong to the last `ap` frame before them.
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            if line.starts_with("ap ") {
                case.handed.push(Handed::default());
            } else if let Some(key) = line.strip_prefix("key ") {
                let words: Vec<&str> = key.split(' ').collect();
                let mut number = hex(lines.next().unwrap().strip_prefix("seq ").unwrap());
                number.resize(8, 0);
                let number = u64::from_le_bytes(number.try_into().unwrap());
                let key = Some((words[1].parse().unwrap(), hex(words[2]), number));
                let handed = case.handed.last_mut().unwrap();
                let slot = match words[0] {
                    "pair" => &mut handed.pair,
                    "group" => &mut handed.group,
                    _ => &mut handed.management,
                };
                // The recorded station names its pair key twice; nothing else comes twice.
                assert!(slot.is_none() || (words[0] == "pair" && *slot == key));
                *slot = key;
            }
        }
        // Three frames each way; the pair key once, with the third message, and a group key twice.
        assert_eq!((case.ap.len(), case.sta.len(), case.handed.len()), (3, 3, 3));
        let keys = |at: usize| (case.handed[at].pair.is_some(), case.handed[at].group.is_some());
        assert_eq!((keys(0), keys(1), keys(2)), ((false, false), (true, true), (false, true)));
        case
    }

    fn management(&self) -> (KeyManagement, bool) {
        match self.label {
            "psk" => (KeyManagement::Passphrase, false),
            "psk-protected-management" => (KeyManagement::Passphrase, true),
            _ => (KeyManagement::PassphraseSha256, true),
        }
    }

    fn family(&self) -> Family {
        self.management().0.family()
    }

    /// The descriptor version in the low bits of the information field.
    fn version(&self) -> u16 {
        u16::from(self.ap[0][6] & 7)
    }

    /// The network's key, from the recording's 64 digits (the passphrase's way is tested once).
    fn key(&self) -> NetworkKey {
        derive(self.pmk.as_bytes(), self.name.as_bytes()).unwrap()
    }

    fn handshake_of(&self, key: NetworkKey, their_element: &[u8]) -> Handshake {
        let (management, protection) = self.management();
        let setup = Setup {
            key,
            management,
            protection,
            access_point: self.access_point,
            station: self.station,
            our_element: &self.our_element,
            their_element,
            our_extension: &[],
            their_extension: &[],
        };
        Handshake::new(setup).unwrap()
    }

    fn nonce(&self, frames: &[Vec<u8>]) -> [u8; 32] {
        frames[0][NONCE].try_into().unwrap()
    }

    /// The keys the recorded nonces give: what the recorded access point checked and wrapped with.
    fn keys(&self) -> PairKeys {
        let (theirs, ours) = (self.nonce(&self.ap), self.nonce(&self.sta));
        pair_keys(self.family(), &self.key(), self.access_point, self.station, &theirs, &ours)
    }

    /// Feeds the recorded frame `at` and holds the answer and the keys against the recording.
    fn feed(&self, handshake: &mut Handshake, at: usize) {
        // Only the first message needs a nonce; any other frame must ignore what it is given.
        let fresh = if at == 0 { self.nonce(&self.sta) } else { [0xee; 32] };
        let step = handshake.receive(&self.ap[at], false, &fresh).unwrap();
        assert_eq!(step.answer.as_bytes(), self.sta[at], "{} answer {at}", self.label);
        assert!(!step.answer.protected);
        assert_eq!(handed(&step), self.handed[at], "{} keys of frame {at}", self.label);
    }

    /// A handshake that took the first `frames` recorded frames.
    fn through(&self, frames: usize) -> Handshake {
        let mut handshake = self.handshake_of(self.key(), &self.their_element);
        (0..frames).for_each(|at| self.feed(&mut handshake, at));
        handshake
    }

    /// The key data of the recorded frame `at`, in the clear.
    fn key_data(&self, at: usize) -> Vec<u8> {
        KeyData::unwrap(&self.keys().wrap, &self.ap[at][DATA..]).unwrap().as_bytes().to_vec()
    }

    /// The frame with the check the recorded access point would give it.
    fn signed(&self, frame: Vec<u8>) -> Vec<u8> {
        signed(frame, self.family(), &self.keys().confirm)
    }

    /// The recorded frame `at` once more: another counter, optionally other key data, its check.
    fn repeat(&self, at: usize, counter: u64, plain: Option<&[u8]>) -> Vec<u8> {
        let mut frame = self.ap[at].clone();
        if let Some(plain) = plain {
            let data = wrap(&self.keys().wrap, plain);
            frame.truncate(DATA - 2);
            frame.extend((data.len() as u16).to_be_bytes());
            frame[2..4].copy_from_slice(&(95 + data.len() as u16).to_be_bytes());
            frame.extend(data);
        }
        frame[COUNTER].copy_from_slice(&counter.to_be_bytes());
        self.signed(frame)
    }
}

/// A key frame, its check field zero. An access point's frame asks for an answer and names the
/// pair key's length; a station's does neither.
fn key_frame(info: u16, counter: u64, nonce: [u8; 32], data: &[u8]) -> Vec<u8> {
    let key_length: u16 = if info & ACK != 0 { 16 } else { 0 };
    let mut frame = vec![2, 3];
    frame.extend((95 + data.len() as u16).to_be_bytes());
    frame.push(2);
    frame.extend(info.to_be_bytes());
    frame.extend(key_length.to_be_bytes());
    frame.extend(counter.to_be_bytes());
    frame.extend(nonce);
    frame.extend([0; 16 + 8 + 8 + 16]);
    frame.extend((data.len() as u16).to_be_bytes());
    frame.extend(data);
    frame
}

/// The frame with its check made anew.
fn signed(mut frame: Vec<u8>, family: Family, confirm: &Secret<16>) -> Vec<u8> {
    frame[CHECK_FIELD].fill(0);
    let check = message_check(family, confirm, &frame);
    frame[CHECK_FIELD].copy_from_slice(&check);
    frame
}

/// Pads and wraps key data as the standard says: one byte 221, zeros to a whole block.
fn wrap(key: &Secret<16>, plain: &[u8]) -> Vec<u8> {
    let mut plain = plain.to_vec();
    if plain.len() % 8 != 0 || plain.len() < 16 {
        plain.push(221);
        plain.resize(plain.len().next_multiple_of(8).max(16), 0);
    }
    let mut out = vec![0; plain.len() + 8];
    wrap_key_data(key, &plain, &mut out).unwrap().to_vec()
}

fn group_entry(index: u8, key: &[u8]) -> Vec<u8> {
    [&[221, 6 + key.len() as u8, 0x00, 0x0f, 0xac, 1, index, 0][..], key].concat()
}

fn management_entry(index: u8, packet_number: u64, key: &[u8]) -> Vec<u8> {
    let number = &packet_number.to_le_bytes()[..6];
    [&[221, 12 + key.len() as u8, 0x00, 0x0f, 0xac, 9, index, 0][..], number, key].concat()
}

/// Refused, and nothing changed.
fn refused(handshake: &mut Handshake, frame: &[u8], protected: bool) -> Rejected {
    let before = handshake.clone();
    let rejected = handshake.receive(frame, protected, &[0x5a; 32]).unwrap_err();
    assert_eq!(*handshake, before, "a refused frame changed the handshake");
    rejected
}

/// Answered, and no key to install.
fn answered_without_keys(handshake: &mut Handshake, frame: &[u8]) -> Vec<u8> {
    let step = handshake.receive(frame, false, &[0x5a; 32]).unwrap();
    assert_eq!(handed(&step), Handed::default());
    step.answer.as_bytes().to_vec()
}

#[test]
fn the_recorded_handshakes_are_answered_byte_for_byte() {
    for case in cases() {
        let key = derive(case.passphrase.as_bytes(), case.name.as_bytes()).unwrap();
        assert!(key == case.key());
        let mut handshake = case.handshake_of(key, &case.their_element);
        assert!(!handshake.waits_for_proof() && !handshake.is_complete());
        case.feed(&mut handshake, 0);
        assert!(handshake.waits_for_proof() && !handshake.is_complete());
        case.feed(&mut handshake, 1);
        assert!(!handshake.waits_for_proof() && handshake.is_complete());
        case.feed(&mut handshake, 2);
    }
}

#[test]
fn test_reject_wrong_passphrase() {
    for case in cases() {
        let key = derive(b"another-passphrase-2", case.name.as_bytes()).unwrap();
        let mut handshake = case.handshake_of(key, &case.their_element);
        assert_ne!(answered_without_keys(&mut handshake, &case.ap[0]), case.sta[0]);
        assert_eq!(refused(&mut handshake, &case.ap[1], false), Rejected::Check);
        assert!(handshake.waits_for_proof() && !handshake.is_complete());
    }
}

#[test]
fn test_reject_replayed_key_frame() {
    for case in cases() {
        let mut handshake = case.through(2);
        assert_eq!(refused(&mut handshake, &case.ap[1], false), Rejected::Replayed);
        // A valid check does not help a counter that is not above the last one.
        assert_eq!(refused(&mut handshake, &case.repeat(1, 2, None), false), Rejected::Replayed);
        assert_eq!(refused(&mut handshake, &case.repeat(2, 1, None), false), Rejected::Replayed);
        case.feed(&mut handshake, 2);
        for frame in &case.ap {
            assert_eq!(refused(&mut handshake, frame, false), Rejected::Replayed);
            assert_eq!(refused(&mut handshake, frame, true), Rejected::Replayed);
        }
        // The first message again, far ahead: the same answer up to counter and check (the nonce
        // handed in is not used), and no counter moved: the recorded third one still counts.
        let mut handshake = case.through(1);
        let mut first = case.ap[0].clone();
        first[COUNTER].copy_from_slice(&u64::MAX.to_be_bytes());
        let mut answer = answered_without_keys(&mut handshake, &first);
        assert_eq!(answer[COUNTER], [0xff; 8]);
        answer[COUNTER].copy_from_slice(&case.sta[0][COUNTER]);
        assert_eq!(case.signed(answer), case.sta[0]);
        case.feed(&mut handshake, 1);
    }
}

#[test]
fn test_reject_reinstall_on_repeated_message_three() {
    for case in cases() {
        let fourth = |counter| {
            let info = case.version() | PAIRWISE | CHECK | SECURE;
            case.signed(key_frame(info, counter, [0; 32], &[]))
        };
        // The key data of the recorded frame `at`, its management key under another packet number.
        let renumbered = |at: usize| {
            let mut plain = case.key_data(at);
            let entry = plain.windows(6).position(|six| six == [221, 28, 0x00, 0x0f, 0xac, 9]);
            entry.into_iter().for_each(|at| plain[at + 8..at + 14].fill(0x22));
            plain
        };
        let mut handshake = case.through(2);
        // Our fourth message was lost: the third comes again, with another packet number.
        let mut third = case.repeat(1, 7, None);
        third[PACKET_NUMBER].fill(0);
        assert_eq!(answered_without_keys(&mut handshake, &case.signed(third)), fourth(7));
        // The same keys in new wrapping, the management key with another packet number.
        let third = case.repeat(1, 8, Some(&renumbered(1)));
        assert_eq!(answered_without_keys(&mut handshake, &third), fourth(8));
        assert_eq!(refused(&mut handshake, &third, false), Rejected::Replayed);
        // The group's keys the same way: the group message, then again and again.
        let step = handshake.receive(&case.repeat(2, 9, None), false, &[0; 32]).unwrap();
        assert_eq!(handed(&step), case.handed[2]);
        let mut again = case.repeat(2, 10, None);
        again[PACKET_NUMBER].fill(0x11);
        let _ = answered_without_keys(&mut handshake, &case.signed(again));
        let _ = answered_without_keys(&mut handshake, &case.repeat(2, 11, Some(&renumbered(2))));
        // The third message once more, long after: its keys are still the ones in place.
        let _ = answered_without_keys(&mut handshake, &case.repeat(1, 12, None));
        // The comparison is by key: another key at an index in use is new and handed out.
        let index = case.handed[2].group.as_ref().unwrap().0;
        let other = case.repeat(2, 13, Some(&group_entry(index, &[0x42; 16])));
        let step = handshake.receive(&other, false, &[0; 32]).unwrap();
        assert_eq!(handed(&step).group, Some((index, vec![0x42; 16], 0)));
        assert_eq!(handed(&step).management, None);
    }
}

#[test]
fn test_reject_message_one_in_the_clear_after_the_keys_are_in_place() {
    for case in cases() {
        let mut handshake = case.through(2);
        for nonce in [[0x31; 32], case.nonce(&case.ap)] {
            let first = key_frame(case.version() | FIRST, 9, nonce, &[]);
            assert_eq!(refused(&mut handshake, &first, false), Rejected::InTheClear);
        }
        case.feed(&mut handshake, 2);
        // And no frame can have come under a pair key before there is one.
        let mut handshake = case.through(1);
        assert_eq!(refused(&mut handshake, &case.ap[1], true), Rejected::Unexpected);
        case.feed(&mut handshake, 1);
    }
}

#[test]
fn test_reject_third_message_whose_security_element_differs_from_the_beacon() {
    for case in cases() {
        // The beacon this station answered named other capabilities than the third message.
        let mut beacon = case.their_element.clone();
        *beacon.last_mut().unwrap() ^= 0x01;
        let mut handshake = case.handshake_of(case.key(), &beacon);
        case.feed(&mut handshake, 0);
        let rejected = refused(&mut handshake, &case.ap[1], false);
        assert_eq!(rejected, Rejected::Downgrade);
        assert!(rejected.is_fatal() && !Rejected::Check.is_fatal());
        // The other way round: a third message with a changed element, or with none.
        let mut handshake = case.through(1);
        let plain = case.key_data(1);
        let mut changed = plain.clone();
        changed[8] ^= 0x04;
        let frame = case.repeat(1, 2, Some(&changed));
        assert_eq!(refused(&mut handshake, &frame, false), Rejected::Downgrade);
        let frame = case.repeat(1, 2, Some(&plain[case.their_element.len()..]));
        assert_eq!(refused(&mut handshake, &frame, false), Rejected::Downgrade);
        case.feed(&mut handshake, 1);
    }
}

#[test]
fn test_reject_key_frame_with_any_byte_changed_or_cut() {
    for case in cases() {
        for at in [1, 2] {
            let mut handshake = case.through(at);
            let whole = &case.ap[at];
            for byte in 0..whole.len() {
                for change in [0x01, 0x80, 0xff] {
                    let mut frame = whole.clone();
                    frame[byte] ^= change;
                    refused(&mut handshake, &frame, false);
                }
            }
            for len in 0..whole.len() {
                assert_eq!(refused(&mut handshake, &whole[..len], false), Rejected::Malformed);
            }
            case.feed(&mut handshake, at);
        }
    }
}

#[test]
fn test_reject_key_frame_that_is_no_message_to_a_station() {
    for case in cases() {
        let mut handshake = case.through(1);
        // The group message before the third one: there is no key it could be checked with.
        assert_eq!(refused(&mut handshake, &case.ap[2], false), Rejected::Unexpected);
        case.feed(&mut handshake, 1);
        let data = wrap(&case.keys().wrap, &group_entry(3, &[0x42; 16]));
        let group = |info| case.signed(key_frame(info, 20, [0; 32], &data));
        // Error, request, the key exchange between two stations; then bits a message must have.
        let wrong = [GROUP | 0x0400, GROUP | 0x0800, GROUP | 0x2000, GROUP & !ACK, GROUP & !SECURE];
        for info in wrong.into_iter().chain([GROUP & !ENCRYPTED, THIRD & !INSTALL, 0]) {
            let frame = group(case.version() | info);
            assert_eq!(refused(&mut handshake, &frame, false), Rejected::Unexpected);
        }
        // Another descriptor version is another key management's frame.
        let other = group((case.version() ^ 1) | GROUP);
        assert_eq!(refused(&mut handshake, &other, false), Rejected::Malformed);
        // Untouched it is a group message like any other; bytes behind its length are padding.
        let padded = [group(case.version() | GROUP), vec![0xab; 9]].concat();
        let step = handshake.receive(&padded, false, &[0; 32]).unwrap();
        assert_eq!(handed(&step).group, Some((3, vec![0x42; 16], 0)));
    }
}

#[test]
fn test_reject_key_data_that_lacks_a_key_or_does_not_unwrap() {
    // The entries one by one: the unit tests of src/rsn/wire.rs. Here: what a whole frame does.
    for case in cases() {
        let (key, element) = ([0x42; 16], &case.their_element[..]);
        let mut handshake = case.through(2);
        let mut wrapped_otherwise = case.repeat(2, 20, None);
        wrapped_otherwise[DATA] ^= 1;
        let no_group_key = [element, &group_entry(1, &[0x42; 32])[..]].concat();
        let bad = [case.signed(wrapped_otherwise), case.repeat(1, 20, Some(&no_group_key))];
        for frame in bad.iter().chain(&[case.repeat(2, 20, Some(&[]))]) {
            assert_eq!(refused(&mut handshake, frame, false), Rejected::KeyData);
        }
        // An unknown entry is stepped over and the padding may be one single byte. With protected
        // management frames agreed, their key must come with the third message.
        let mut all = [element, &[244, 1, 0x20], &group_entry(1, &key)[..]].concat();
        let without = case.repeat(1, 20, Some(&all));
        all.extend(management_entry(4, 0x33, &key));
        assert_eq!((all.len() + 1) % 8, 0, "one byte of padding");
        let step = handshake.clone().receive(&case.repeat(1, 20, Some(&all)), false, &[0; 32]);
        let got = handed(&step.unwrap());
        assert_eq!(got.group, Some((1, key.to_vec(), 0x1357)));
        assert_eq!(got.management, case.management().1.then(|| (4, key.to_vec(), 0x33)));
        let lacking = handshake.receive(&without, false, &[0; 32]).err();
        assert_eq!(lacking, case.management().1.then_some(Rejected::KeyData));
    }
}

#[test]
fn the_pair_key_is_renewed_under_the_one_in_place() {
    for case in cases() {
        let (family, version) = (case.family(), case.version());
        let (old, mut handshake) = (case.keys(), case.through(3));
        let (theirs, ours) = ([0xa7; 32], [0x5b; 32]);
        let new = pair_keys(family, &case.key(), case.access_point, case.station, &theirs, &ours);
        let sign = |frame| signed(frame, family, &new.confirm);
        let answer = version | PAIRWISE | CHECK | SECURE;
        // The first message comes under the pair key, and so goes the answer.
        let first = key_frame(version | FIRST, 10, theirs, &[]);
        let step = handshake.receive(&first, true, &ours).unwrap();
        assert!(step.answer.protected && handed(&step) == Handed::default());
        assert_eq!(step.answer.as_bytes(), sign(key_frame(answer, 10, ours, &case.our_element)));
        assert!(handshake.is_complete() && !handshake.waits_for_proof());
        // A group message in between still goes by the keys in place.
        let _ = answered_without_keys(&mut handshake, &case.repeat(2, 11, None));
        // The third message brings the group's keys that are in place already.
        let (group, management) = (&case.handed[2].group, &case.handed[2].management);
        let mut plain = case.their_element.clone();
        plain.extend(group.iter().flat_map(|(index, key, _)| group_entry(*index, key)));
        plain.extend(management.iter().flat_map(|(at, key, _)| management_entry(*at, 9, key)));
        let data = wrap(&new.wrap, &plain);
        let third = |counter| sign(key_frame(version | THIRD, counter, theirs, &data));
        let step = handshake.receive(&third(12), true, &[0; 32]).unwrap();
        assert!(step.answer.protected);
        assert_eq!(step.answer.as_bytes(), sign(key_frame(answer, 12, [0; 32], &[])));
        let pair = Some((0, new.traffic.expose().to_vec(), 0));
        assert_eq!(handed(&step), Handed { pair, group: None, management: None });
        assert!(new.traffic != old.traffic);
        // Once: the third message again hands out nothing, the old keys check nothing any more.
        let _ = answered_without_keys(&mut handshake, &third(13));
        assert_eq!(refused(&mut handshake, &case.repeat(2, 14, None), true), Rejected::Check);
        let data = wrap(&new.wrap, &group_entry(3, &[0x42; 16]));
        let frame = sign(key_frame(version | GROUP, 14, [0; 32], &data));
        let step = handshake.receive(&frame, true, &[0; 32]).unwrap();
        assert_eq!(handed(&step).group, Some((3, vec![0x42; 16], 0)));
    }
}

/// Any bytes, or a key frame of the right shape with anything in its fields.
fn any_frame() -> impl Strategy<Value = Vec<u8>> {
    let bytes = |most| proptest::collection::vec(any::<u8>(), 0..most);
    // The bits of one of the three messages, every other time with one bit turned.
    let info = (0usize..3, 0u32..32)
        .prop_map(|(shape, bit)| [FIRST, THIRD, GROUP][shape] ^ 1u16.checked_shl(bit).unwrap_or(0));
    let fields = (info, any::<u64>(), any::<[u8; 32]>(), any::<[u8; 16]>(), bytes(540));
    let shaped = fields.prop_map(|(info, counter, nonce, check, data)| {
        let mut frame = key_frame(info, counter, nonce, &data);
        frame[CHECK_FIELD].copy_from_slice(&check);
        frame
    });
    prop_oneof![bytes(700), shaped]
}

proptest! {
    /// Nothing panics, a refused frame leaves no trace, and what is answered is a first message:
    /// it hands out nothing, moves no counter and leaves the keys in place.
    #[test]
    fn any_frame_is_refused_without_a_trace_or_is_a_first_message(
        mut frame in any_frame(),
        (case, stage) in (0usize..3, 0usize..=3),
        (right_version, protected, fresh) in (any::<bool>(), any::<bool>(), any::<[u8; 32]>()),
    ) {
        let case = &cases()[case];
        let mut handshake = case.through(stage);
        let before = handshake.clone();
        if let (true, Some(low)) = (right_version, frame.get_mut(6)) {
            *low = (*low & !7) | case.version() as u8;
        }
        match handshake.receive(&frame, protected, &fresh) {
            Err(_) => prop_assert_eq!(&handshake, &before),
            Ok(step) => {
                let info = u16::from_be_bytes([frame[5], frame[6]]);
                prop_assert_eq!(info & (CHECK | PAIRWISE | ACK), PAIRWISE | ACK);
                prop_assert_eq!(handed(&step), Handed::default());
                prop_assert_eq!(step.answer.protected, protected);
                prop_assert_eq!(handshake.is_complete(), before.is_complete());
                prop_assert!(protected || !before.is_complete());
            }
        }
        if stage == 2 {
            case.feed(&mut handshake, 2);
        }
    }

    #[test]
    fn a_recorded_frame_with_edits_is_refused_and_the_true_one_still_counts(
        (case, at) in (0usize..3, 0usize..3),
        edits in proptest::collection::vec((any::<prop::sample::Index>(), 1u8..=255), 1..4),
        cut in proptest::option::of(any::<prop::sample::Index>()),
        protected: bool,
    ) {
        let case = &cases()[case];
        let mut frame = case.ap[at].clone();
        let len = frame.len();
        edits.iter().for_each(|(at, change)| frame[at.index(len)] ^= change);
        cut.iter().for_each(|cut| frame.truncate(cut.index(len)));
        prop_assume!(frame != case.ap[at]);
        let mut handshake = case.through(at);
        let before = handshake.clone();
        let result = handshake.receive(&frame, protected, &[0x77; 32]);
        // Every byte of a frame with a check is under the check; the first message has none.
        prop_assert!(at == 0 || result.is_err());
        if result.is_err() {
            prop_assert_eq!(&handshake, &before);
            (at..3).for_each(|rest| case.feed(&mut handshake, rest));
        }
    }
}
