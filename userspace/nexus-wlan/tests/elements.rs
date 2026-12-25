// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: information elements from the air: what is well formed is read, what is not is
//! refused or skipped, and no sequence of bytes does more than that.

use nexus_wlan::ie::{
    channel_switch, find, find_extension, id, names_old_security, ChannelSwitch, Choice, Cipher,
    Elements, KeyManagement, Rsn, Truncated,
};
use proptest::prelude::*;

const WPA2: &[u8] = &[1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0];

#[test]
fn the_walk_gives_each_element_and_its_bytes() {
    let bytes = [0, 3, b'a', b'b', b'c', 3, 1, 6, 5, 0];
    let all: Vec<_> = Elements::new(&bytes).map(Result::unwrap).collect();
    assert_eq!(all.len(), 3);
    assert_eq!((all[0].id, all[0].data, all[0].whole), (0, &b"abc"[..], &bytes[..5]));
    assert_eq!((all[1].id, all[1].data), (3, &[6][..]));
    assert_eq!((all[2].id, all[2].data), (5, &[][..]));
}

#[test]
fn test_reject_truncated_or_oversized_element() {
    // The length goes beyond the bytes: one error, then the walk is over.
    let cut = [3, 1, 6, 0, 9, b'a'];
    let items: Vec<_> = Elements::new(&cut).collect();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1], Err(Truncated));
    assert_eq!(Elements::new(&[7]).collect::<Vec<_>>(), [Err(Truncated)]);
    assert!(find(&cut, id::NAME, 0..=32).is_none());

    // A name longer than a name may be does not count; the next one of a fitting size does.
    let mut bytes = vec![id::NAME, 33];
    bytes.extend_from_slice(&[b'x'; 33]);
    assert!(find(&bytes, id::NAME, 0..=32).is_none());
    bytes.extend_from_slice(&[id::NAME, 1, b'y']);
    assert_eq!(find(&bytes, id::NAME, 0..=32).unwrap().data, b"y");
}

#[test]
fn an_extension_element_is_found_by_its_second_number() {
    let bytes = [255, 3, 36, 7, 8, 255, 0, 255, 4, 35, 1, 2, 3];
    assert_eq!(find_extension(&bytes, id::HE_OPERATION, 2), Some(&[7, 8][..]));
    assert_eq!(find_extension(&bytes, id::HE_CAPABILITIES, 3), Some(&[1, 2, 3][..]));
    assert_eq!(find_extension(&bytes, id::HE_CAPABILITIES, 4), None, "too short to be read");
}

#[test]
fn a_security_element_is_read_with_its_defaults() {
    let rsn = Rsn::parse(WPA2).unwrap();
    assert_eq!(rsn.group, Cipher::Ccmp);
    assert!(rsn.ccmp && rsn.passphrase && !rsn.sae && !rsn.passphrase_sha256);
    assert!(!rsn.protection_capable && !rsn.protection_required);
    assert_eq!(rsn.group_management, Cipher::Cmac);

    // Only the version: the standard's defaults.
    let rsn = Rsn::parse(&[1, 0]).unwrap();
    assert!(rsn.ccmp && !rsn.passphrase);

    // TKIP for the group, both for one station, protection required, a saved key in between.
    let mixed = [
        &[1, 0, 0, 0x0f, 0xac, 2][..],
        &[2, 0, 0, 0x0f, 0xac, 2, 0, 0x0f, 0xac, 4],
        &[2, 0, 0, 0x0f, 0xac, 8, 0, 0x0f, 0xac, 6],
        &[0xc0, 0, 1, 0],
        &[0x11; 16],
        &[0, 0x0f, 0xac, 6],
    ]
    .concat();
    let rsn = Rsn::parse(&mixed).unwrap();
    assert_eq!(rsn.group, Cipher::Other);
    assert!(rsn.ccmp && rsn.sae && rsn.passphrase_sha256 && !rsn.passphrase);
    assert!(rsn.protection_capable && rsn.protection_required);
    assert_eq!(rsn.group_management, Cipher::Cmac);
}

#[test]
fn test_reject_security_element_whose_counts_go_beyond_it() {
    assert!(Rsn::parse(&[]).is_none());
    assert!(Rsn::parse(&[2, 0]).is_none(), "another version");
    assert!(Rsn::parse(&[1, 0, 0, 0x0f]).is_none());
    let mut long = WPA2.to_vec();
    long[6] = 200;
    assert!(Rsn::parse(&long).is_none());
    long[6] = 0xff;
    long[7] = 0xff;
    assert!(Rsn::parse(&long).is_none());
    // Cut anywhere but between two fields it is refused; between them the defaults hold.
    for cut in 0..WPA2.len() {
        let whole = matches!(cut, 2 | 6 | 12 | 18);
        assert_eq!(Rsn::parse(&WPA2[..cut]).is_some(), whole, "cut at {cut}");
    }
}

#[test]
fn the_answer_is_the_one_an_independent_station_gives() {
    let vectors = include_str!("vectors/handshake.txt");
    let mut offers = vectors.lines().filter_map(|line| line.strip_prefix("ap-rsne "));
    let mut answers = vectors.lines().filter_map(|line| line.strip_prefix("sta-rsne "));
    for (management, protection) in [
        (KeyManagement::Passphrase, false),
        (KeyManagement::Passphrase, true),
        (KeyManagement::PassphraseSha256, true),
    ] {
        let offer = hex(offers.next().unwrap());
        let offer = Rsn::parse(&offer[2..]).unwrap();
        assert_eq!(offer.protection_capable, protection);
        let answer = Choice { management, protection }.element(&offer);
        assert_eq!(answer, hex(answers.next().unwrap()));
    }
}

#[test]
fn the_older_security_element_is_recognised() {
    assert!(names_old_security(&[221, 6, 0, 0x50, 0xf2, 1, 1, 0]));
    assert!(!names_old_security(&[221, 6, 0, 0x50, 0xf2, 2, 1, 0]));
    assert!(!names_old_security(&[221, 3, 0, 0x50, 0xf2]));
}

#[test]
fn a_channel_switch_is_read_from_either_element() {
    assert_eq!(
        channel_switch(&[37, 3, 1, 44, 5]),
        Some(ChannelSwitch { quiet: true, channel: 44, beacons: 5 })
    );
    assert_eq!(
        channel_switch(&[60, 4, 0, 115, 36, 0]),
        Some(ChannelSwitch { quiet: false, channel: 36, beacons: 0 })
    );
    assert_eq!(channel_switch(&[37, 2, 1, 44]), None);
    assert_eq!(channel_switch(&[37, 4, 1, 44, 5, 0]), None);
}

fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

proptest! {
    #[test]
    fn any_bytes_are_walked_to_their_end(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
        let mut seen = 0;
        for item in Elements::new(&bytes) {
            match item {
                Ok(element) => {
                    prop_assert_eq!(element.whole, &bytes[seen..seen + element.whole.len()]);
                    seen += element.whole.len();
                }
                Err(Truncated) => seen = bytes.len(),
            }
        }
        prop_assert_eq!(seen, bytes.len());
        let _ = Rsn::parse(&bytes);
        let _ = channel_switch(&bytes);
        let _ = names_old_security(&bytes);
    }
}
