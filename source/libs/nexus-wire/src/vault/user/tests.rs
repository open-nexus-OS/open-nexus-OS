// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Part 2's frames: golden bytes, bounds, truncation and mutation.

use super::super::{
    decode_rsp, encode_rsp, MAX_VALUE_LEN, RSP_MAX_LEN, STATUS_OK, STATUS_WAIT, STATUS_WRONG,
};
use super::*;
use crate::codec::testing::assert_reject_matrix;

const GRANT: Grant = Grant::new([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);

#[test]
fn requests_golden() {
    let mut buf = [0u8; PROVE_MAX_LEN];
    let len = encode_user_state(b"ada", &mut buf).unwrap();
    assert_eq!(&buf[..len], &[b'K', b'S', 1, 23, 3, b'a', b'd', b'a']);

    let set = UserSet { grant: GRANT, new: b"secret" };
    let len = encode_user_set(&set, &mut buf).unwrap();
    assert_eq!(&buf[..5], &[b'K', b'S', 1, 24, 1]);
    assert_eq!(&buf[19..len], b"\x10\x06secret");

    let prove = Prove { purpose: Purpose::Reveal, user: b"ada", password: b"pw" };
    let len = encode_prove(&prove, &mut buf).unwrap();
    assert_eq!(&buf[..len], b"KS\x01\x19\x02\x03ada\x02pw");

    let len = encode_item_reveal(0x0403_0201, &GRANT, &mut buf).unwrap();
    assert_eq!(len, REVEAL_REQ_LEN);
    assert_eq!(&buf[..9], &[b'K', b'S', 1, 26, 1, 2, 3, 4, 1]);

    let check = LoginCheck { user: b"ada", grant: GRANT, prover: 0x0807_0605_0403_0201 };
    let len = encode_login_check(&check, &mut buf).unwrap();
    assert_eq!(&buf[..9], &[b'K', b'S', 1, 27, 3, b'a', b'd', b'a', 1]);
    assert_eq!(&buf[len - 9..len], &[16, 1, 2, 3, 4, 5, 6, 7, 8]);

    assert_eq!(encode_item_list(5), [b'K', b'S', 1, 28, 5, 0, 0, 0]);
    assert_eq!(decode_item_list(&encode_item_list(u32::MAX)), Some(u32::MAX));
}

#[test]
fn requests_roundtrip_at_their_bounds() {
    let user = [b'u'; MAX_USER_LEN];
    let password = [b'p'; MAX_PASSWORD_LEN];
    let mut buf = [0u8; PROVE_MAX_LEN];

    let len = encode_user_state(&user, &mut buf).unwrap();
    assert_eq!(len, USER_STATE_MAX_LEN);
    assert_eq!(decode_user_state(&buf[..len]), Some(&user[..]));

    let prove = Prove { purpose: Purpose::Login, user: &user, password: &password };
    let len = encode_prove(&prove, &mut buf).unwrap();
    assert_eq!(len, PROVE_MAX_LEN);
    let got = decode_prove(&buf[..len]).unwrap_or_else(|| panic!("the largest proof decodes"));
    assert_eq!(got.purpose, Purpose::Login);
    assert!(got.user == user && got.password == password);

    let len = encode_user_set(&UserSet { grant: GRANT, new: &password }, &mut buf).unwrap();
    assert_eq!(len, USER_SET_MAX_LEN);
    let got = decode_user_set(&buf[..len]).unwrap_or_else(|| panic!("the largest change decodes"));
    assert!(got.grant.bytes() == GRANT.bytes() && got.new == password);
    let remove = UserSet { grant: Grant::NONE, new: &[] };
    let len = encode_user_set(&remove, &mut buf).unwrap();
    assert!(decode_user_set(&buf[..len]).is_some_and(|r| r.new.is_empty() && r.grant.is_none()));

    let check = LoginCheck { user: &user, grant: GRANT, prover: u64::MAX };
    let len = encode_login_check(&check, &mut buf).unwrap();
    assert_eq!(len, LOGIN_CHECK_MAX_LEN);
    let got = decode_login_check(&buf[..len]).unwrap_or_else(|| panic!("the largest check"));
    assert!(got.user == user && got.grant.bytes() == GRANT.bytes() && got.prover == u64::MAX);

    let len = encode_item_reveal(7, &GRANT, &mut buf).unwrap();
    let (id, grant) = decode_item_reveal(&buf[..len]).unwrap_or_else(|| panic!("a reveal"));
    assert!(id == 7 && grant.bytes() == GRANT.bytes());
}

#[test]
fn test_reject_requests_out_of_bounds() {
    let long_user = [b'u'; MAX_USER_LEN + 1];
    let long_password = [b'p'; MAX_PASSWORD_LEN + 1];
    let mut buf = [0u8; PROVE_MAX_LEN + 8];
    assert!(encode_user_state(&long_user, &mut buf).is_none());
    let prove = Prove { purpose: Purpose::Login, user: &long_user, password: b"pw" };
    assert!(encode_prove(&prove, &mut buf).is_none());
    // Who logs in is always named; only the vault's two questions may mean "the active user".
    for user in [&[][..], &long_user] {
        let check = LoginCheck { user, grant: GRANT, prover: 1 };
        assert!(encode_login_check(&check, &mut buf).is_none());
    }
    for password in [&[][..], &long_password] {
        let prove = Prove { purpose: Purpose::Login, user: b"ada", password };
        assert!(encode_prove(&prove, &mut buf).is_none());
    }
    // Hand-made frames: a purpose nobody defined, an empty password; an empty name is one.
    assert!(decode_prove(b"KS\x01\x19\x01\x03ada\x02pw").is_some());
    assert!(decode_prove(b"KS\x01\x19\x02\x00\x02pw").is_some_and(|p| p.user.is_empty()));
    assert!(decode_user_state(b"KS\x01\x17\x00").is_some_and(<[u8]>::is_empty));
    assert!(decode_prove(b"KS\x01\x19\x00\x03ada\x02pw").is_none());
    assert!(decode_prove(b"KS\x01\x19\x03\x03ada\x02pw").is_none());
    assert!(decode_prove(b"KS\x01\x19\x01\x03ada\x00").is_none());
}

#[test]
fn test_reject_a_new_password_under_six_bytes() {
    let mut buf = [0u8; USER_SET_MAX_LEN];
    for short in 1..MIN_NEW_PASSWORD_LEN {
        let new = &b"secret"[..short];
        assert!(encode_user_set(&UserSet { grant: GRANT, new }, &mut buf).is_none());
        let mut frame = std::vec![b'K', b'S', 1, OP_USER_SET];
        frame.extend_from_slice(GRANT.bytes());
        frame.push(short as u8);
        frame.extend_from_slice(new);
        assert!(decode_user_set(&frame).is_none());
    }
}

#[test]
fn reject_truncation_and_mutation_matrix() {
    let mut buf = [0u8; PROVE_MAX_LEN];
    let len = encode_user_state(b"ada", &mut buf).unwrap();
    assert_reject_matrix(&buf[..len], 4, &|f| decode_user_state(f).is_some());
    let len = encode_user_set(&UserSet { grant: GRANT, new: b"secret" }, &mut buf).unwrap();
    assert_reject_matrix(&buf[..len], 4, &|f| decode_user_set(f).is_some());
    let prove = Prove { purpose: Purpose::Login, user: b"ada", password: b"pw" };
    let len = encode_prove(&prove, &mut buf).unwrap();
    assert_reject_matrix(&buf[..len], 4, &|f| decode_prove(f).is_some());
    let len = encode_item_reveal(7, &GRANT, &mut buf).unwrap();
    assert_reject_matrix(&buf[..len], 4, &|f| decode_item_reveal(f).is_some());
    let check = LoginCheck { user: b"ada", grant: GRANT, prover: 9 };
    let len = encode_login_check(&check, &mut buf).unwrap();
    assert_reject_matrix(&buf[..len], 4, &|f| decode_login_check(f).is_some());
    assert_reject_matrix(&encode_item_list(5), 4, &|f| decode_item_list(f).is_some());
}

#[test]
fn a_grant_knows_none_and_is_wiped() {
    assert!(Grant::NONE.is_none());
    let mut last = [0u8; GRANT_LEN];
    last[GRANT_LEN - 1] = 1;
    assert!(!Grant::new(last).is_none());
    let mut grant = GRANT;
    grant.wipe();
    assert!(grant.is_none());
}

#[test]
fn answer_values_roundtrip() {
    for state in [UserState::None, UserState::Set, UserState::Damaged] {
        assert_eq!(decode_state_value(&encode_state_value(state, 3600)), Some((state, 3600)));
    }
    assert_eq!(decode_wait_value(&30u32.to_le_bytes()), Some(30));
    assert!(decode_grant_value(GRANT.bytes()).is_some_and(|g| g.bytes() == GRANT.bytes()));
    assert_eq!(
        [decode_persisted_value(&[0]), decode_persisted_value(&[1])],
        [Some(false), Some(true)]
    );

    let mut value = [0u8; REVEAL_VALUE_MAX_LEN];
    let len = encode_reveal_value(1, &[7; MAX_REVEAL_LEN], &mut value).unwrap();
    assert_eq!(len, REVEAL_VALUE_MAX_LEN);
    assert_eq!(decode_reveal_value(&value), Some((1, &[7; MAX_REVEAL_LEN][..])));

    // They travel in keystored's answer, whatever the status.
    let mut buf = [0u8; RSP_MAX_LEN];
    for status in [STATUS_WRONG, STATUS_WAIT] {
        let len = encode_rsp(OP_PROVE, status, &60u32.to_le_bytes(), &mut buf).unwrap();
        let (got, value) = decode_rsp(OP_PROVE, &buf[..len]).unwrap();
        assert_eq!((got, decode_wait_value(value)), (status, Some(60)));
    }
}

#[test]
fn test_reject_malformed_answer_values() {
    assert_eq!(decode_state_value(&[3, 0, 0, 0, 0]), None);
    assert_eq!(decode_state_value(&[1, 0, 0, 0]), None);
    assert_eq!(decode_state_value(&[1, 0, 0, 0, 0, 0]), None);
    assert_eq!(decode_wait_value(&[1, 0, 0]), None);
    assert!(decode_grant_value(&[0; GRANT_LEN]).is_none(), "a grant of nothing is not one");
    assert!(decode_grant_value(&[1; GRANT_LEN - 1]).is_none());
    assert!(decode_grant_value(&[1; GRANT_LEN + 1]).is_none());
    for value in [&[][..], &[2], &[1, 0]] {
        assert_eq!(decode_persisted_value(value), None);
    }
    for value in [&[][..], &[1], &[0, 7], &[1; REVEAL_VALUE_MAX_LEN + 1]] {
        assert_eq!(decode_reveal_value(value), None);
    }
    let mut out = [0u8; REVEAL_VALUE_MAX_LEN + 1];
    assert_eq!(encode_reveal_value(1, &[], &mut out), None);
    assert_eq!(encode_reveal_value(1, &[1; MAX_REVEAL_LEN + 1], &mut out), None);
}

#[test]
fn a_list_of_the_most_and_longest_entries_fits_one_answer() {
    let label = [b'l'; MAX_LABEL_LEN];
    let entry =
        |id| ListEntry { id, kind: 1, flags: ENTRY_HAS_REVEAL | ENTRY_OWNED, label: &label };
    let entries: std::vec::Vec<_> = (1..=LIST_MAX as u32).map(entry).collect();
    let mut value = [0u8; LIST_VALUE_MAX_LEN];
    let len = encode_list_value(true, &entries, &mut value).unwrap();
    assert_eq!((len, MAX_VALUE_LEN), (LIST_VALUE_MAX_LEN, LIST_VALUE_MAX_LEN));
    let mut buf = [0u8; RSP_MAX_LEN];
    let len = encode_rsp(OP_ITEM_LIST, STATUS_OK, &value, &mut buf).unwrap();
    assert_eq!(len, RSP_MAX_LEN);
    let (_, value) = decode_rsp(OP_ITEM_LIST, &buf).unwrap();
    let (more, got) = decode_list_value(value).unwrap();
    assert!(more && got.collect::<std::vec::Vec<_>>() == entries);

    let mut out = [0u8; LIST_VALUE_MAX_LEN + 80];
    let too_many: std::vec::Vec<_> = (0..=LIST_MAX as u32).map(entry).collect();
    assert!(encode_list_value(false, &too_many, &mut out).is_none());
    let len = encode_list_value(false, &[], &mut out).unwrap();
    let (more, mut none) = decode_list_value(&out[..len]).unwrap();
    assert!(!more && none.next().is_none());
}

#[test]
fn a_reader_skips_what_a_later_version_puts_behind_the_label() {
    let value = b"\x00\x02\x0b\x05\0\0\0\x01\x0a\x02ab\xEE\xEE\x08\x06\0\0\0\x01\x02\x01c";
    let (more, entries) = decode_list_value(value).unwrap();
    let got: std::vec::Vec<_> = entries.map(|e| (e.id, e.kind, e.flags, e.label)).collect();
    assert!(!more);
    assert_eq!(got, [(5, 1, 10, &b"ab"[..]), (6, 1, 2, &b"c"[..])]);
}

#[test]
fn test_reject_malformed_lists() {
    let mut out = [0u8; LIST_VALUE_MAX_LEN];
    let entry = ListEntry { id: 1, kind: 1, flags: 0, label: b"ab" };
    let len = encode_list_value(false, &[entry, entry], &mut out).unwrap();
    for cut in 0..len {
        assert!(decode_list_value(&out[..cut]).is_none(), "cut at {cut}");
    }
    assert!(decode_list_value(&out[..len + 1]).is_none(), "a trailing byte");
    let spoiled = |at: usize, byte: u8| {
        let mut value = out;
        value[at] = byte;
        let refused = decode_list_value(&value[..len]).is_none();
        refused
    };
    assert!(spoiled(0, 2), "more is a flag");
    assert!(spoiled(1, LIST_MAX as u8 + 1), "more entries than one answer holds");
    assert!(spoiled(2, ENTRY_HEAD as u8), "an entry shorter than its label");
    assert!(spoiled(7, 0), "kind 0");
    assert!(spoiled(9, 0), "an empty label");
    assert!(spoiled(9, 3), "a label longer than its entry");
    let none = ListEntry { label: &[], ..entry };
    assert!(encode_list_value(false, &[none], &mut out).is_none());
    let long = [b'l'; MAX_LABEL_LEN + 1];
    let long = ListEntry { label: &long, ..entry };
    assert!(encode_list_value(false, &[long], &mut out).is_none());
}
