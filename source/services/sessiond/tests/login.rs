// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessiond's login contract (wire version 2, RFC-0138) against a fake vault: who
//! gets a session, who is refused and with which status, and what the vault is asked.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use nexus_wire::sessiond as wire;
use nexus_wire::vault;
use nexus_wire::vault::user::{Grant, GRANT_LEN};
use sessiond::serve::{handle_request, Refusal, Served, Vault, RSP_LEN};
use sessiond::state::SessionState;
use sessiond::users::{parse_users_manifest, UserRegistry};

const GREETER: u64 = 0x1111;
const OTHER: u64 = 0x2222;
const GRANT: [u8; GRANT_LEN] = [7; GRANT_LEN];

/// The vault's rule for `LOGIN_CHECK`, with one login grant made for `GREETER` and `ada`.
struct FakeVault {
    /// Whether `ada` has a password.
    set: bool,
    damaged: bool,
    answers: bool,
    /// The one grant, until it is used.
    grant: Option<[u8; GRANT_LEN]>,
    asked: Vec<(Vec<u8>, bool, u64)>,
}

impl FakeVault {
    fn with_password() -> Self {
        Self { set: true, damaged: false, answers: true, grant: Some(GRANT), asked: Vec::new() }
    }

    fn without_password() -> Self {
        Self { set: false, grant: None, ..Self::with_password() }
    }
}

impl Vault for FakeVault {
    fn login_check(&mut self, user: &[u8], grant: &Grant, prover: u64) -> Option<u8> {
        self.asked.push((user.to_vec(), grant.is_none(), prover));
        if !self.answers {
            return None;
        }
        if self.damaged {
            return Some(vault::STATUS_DAMAGED);
        }
        if !self.set {
            return Some(if grant.is_none() { vault::STATUS_OK } else { vault::STATUS_DENY });
        }
        // A grant is used up by the question, whoever asked.
        let held = self.grant.take();
        let good = held.as_ref() == Some(grant.bytes()) && prover == GREETER && user == b"ada";
        Some(if good { vault::STATUS_OK } else { vault::STATUS_DENY })
    }
}

fn registry() -> UserRegistry {
    parse_users_manifest(
        "[user.ada]\ndisplay_name = \"Ada\"\nproduct = \"desktop\"\n\
         [user.bob]\ndisplay_name = \"Bob\"\nproduct = \"desktop\"\n",
    )
    .expect("the test manifest")
}

fn login_frame(user: &[u8], grant: &Grant) -> Vec<u8> {
    let mut buf = [0u8; wire::LOGIN_REQ_MAX_LEN];
    let len = wire::encode_login_req(user, grant, &mut buf).expect("a login frame");
    buf[..len].to_vec()
}

/// One request: `(status, product, what happened)`.
fn ask(
    frame: &[u8],
    sender: u64,
    state: &mut SessionState,
    vault: &mut FakeVault,
) -> (u8, Vec<u8>, Served) {
    let mut rsp = [0u8; RSP_LEN];
    let (len, served) = handle_request(frame, sender, &registry(), state, vault, &mut rsp);
    assert_eq!(&rsp[..4], &[wire::MAGIC0, wire::MAGIC1, wire::VERSION, wire::OP_LOGIN | 0x80]);
    let plen = rsp[5] as usize;
    assert_eq!(len, 6 + plen);
    (rsp[4], rsp[6..6 + plen].to_vec(), served)
}

#[test]
fn login_with_the_grant_starts_the_session() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::with_password();
    let (status, product, served) =
        ask(&login_frame(b"ada", &Grant::new(GRANT)), GREETER, &mut state, &mut vault);
    assert_eq!((status, product.as_slice()), (wire::STATUS_OK, b"desktop".as_slice()));
    assert_eq!(served, Served::Started(0));
    assert_eq!(state, SessionState::Active(0));
    assert_eq!(vault.asked, vec![(b"ada".to_vec(), false, GREETER)]);
}

#[test]
fn login_without_a_password_takes_the_zero_grant() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::without_password();
    let (status, _, served) =
        ask(&login_frame(b"bob", &Grant::NONE), GREETER, &mut state, &mut vault);
    assert_eq!(status, wire::STATUS_OK);
    assert_eq!(served, Served::Started(1));
    assert_eq!(vault.asked, vec![(b"bob".to_vec(), true, GREETER)]);
}

#[test]
fn test_reject_login_v1_frame() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::without_password();
    // Version 1: `[S, N, 1, OP_LOGIN, id_len, id]`, no grant.
    let v1 = [wire::MAGIC0, wire::MAGIC1, 1, wire::OP_LOGIN, 3, b'b', b'o', b'b'];
    let mut rsp = [0u8; RSP_LEN];
    let (len, served) = handle_request(&v1, GREETER, &registry(), &mut state, &mut vault, &mut rsp);
    assert_eq!((len, rsp[0]), (1, sessiond::serve::LEGACY_STATUS_UNSUPPORTED));
    assert_eq!(served, Served::Quiet);
    // The same body under version 2 is short of its grant.
    let mut v2 = v1;
    v2[2] = wire::VERSION;
    let (status, _, served) = ask(&v2, GREETER, &mut state, &mut vault);
    assert_eq!((status, served), (wire::STATUS_MALFORMED, Served::Quiet));
    assert_eq!(state, SessionState::Greeter);
    assert!(vault.asked.is_empty());
}

#[test]
fn test_reject_login_without_a_grant_when_a_password_is_set() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::with_password();
    let (status, product, served) =
        ask(&login_frame(b"ada", &Grant::NONE), GREETER, &mut state, &mut vault);
    assert_eq!(status, wire::STATUS_DENIED);
    assert!(product.is_empty());
    assert_eq!(served, Served::Refused(Refusal::Proof));
    assert_eq!(state, SessionState::Greeter);
}

#[test]
fn test_reject_login_with_a_grant_of_another_prover() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::with_password();
    // The grant was made for GREETER; another process presents it. The prover sessiond passes
    // is the request's sender, so the vault sees who it really is.
    let (status, _, served) =
        ask(&login_frame(b"ada", &Grant::new(GRANT)), OTHER, &mut state, &mut vault);
    assert_eq!(status, wire::STATUS_DENIED);
    assert_eq!(served, Served::Refused(Refusal::Proof));
    assert_eq!(state, SessionState::Greeter);
    assert_eq!(vault.asked, vec![(b"ada".to_vec(), false, OTHER)]);
}

#[test]
fn test_reject_login_when_the_vault_does_not_answer() {
    for user in [b"ada".as_slice(), b"bob".as_slice()] {
        let mut state = SessionState::Greeter;
        let mut vault = FakeVault::with_password();
        vault.answers = false;
        // Also the user without a password: nobody logs in without the vault's word.
        let grant = if user == b"ada" { Grant::new(GRANT) } else { Grant::NONE };
        let (status, _, served) = ask(&login_frame(user, &grant), GREETER, &mut state, &mut vault);
        assert_eq!(status, wire::STATUS_UNAVAILABLE);
        assert_eq!(served, Served::Refused(Refusal::Vault));
        assert_eq!(state, SessionState::Greeter);
    }
}

#[test]
fn test_reject_login_on_a_status_the_vault_should_not_give() {
    struct Odd(u8);
    impl Vault for Odd {
        fn login_check(&mut self, _: &[u8], _: &Grant, _: u64) -> Option<u8> {
            Some(self.0)
        }
    }
    for odd in [vault::STATUS_UNAVAILABLE, vault::STATUS_MALFORMED, vault::STATUS_WRONG, 0xFF] {
        let mut state = SessionState::Greeter;
        let mut rsp = [0u8; RSP_LEN];
        let frame = login_frame(b"bob", &Grant::NONE);
        let (_, served) =
            handle_request(&frame, GREETER, &registry(), &mut state, &mut Odd(odd), &mut rsp);
        assert_eq!(rsp[4], wire::STATUS_UNAVAILABLE);
        assert_eq!(served, Served::Refused(Refusal::Vault));
        assert_eq!(state, SessionState::Greeter);
    }
}

#[test]
fn test_reject_login_when_the_credential_is_damaged() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::with_password();
    vault.damaged = true;
    let (status, _, served) =
        ask(&login_frame(b"ada", &Grant::new(GRANT)), GREETER, &mut state, &mut vault);
    assert_eq!(status, wire::STATUS_DAMAGED);
    assert_eq!(served, Served::Refused(Refusal::Damaged));
    assert_eq!(state, SessionState::Greeter);
}

#[test]
fn test_reject_login_in_the_wrong_state_spends_no_grant() {
    let mut state = SessionState::Active(1);
    let mut vault = FakeVault::with_password();
    let (status, _, served) =
        ask(&login_frame(b"ada", &Grant::new(GRANT)), GREETER, &mut state, &mut vault);
    assert_eq!(status, wire::STATUS_WRONG_STATE);
    assert_eq!(served, Served::Refused(Refusal::State));
    assert_eq!(state, SessionState::Active(1));
    assert!(vault.asked.is_empty(), "the vault was asked in the wrong state");
    assert_eq!(vault.grant, Some(GRANT), "the grant was spent");
}

#[test]
fn test_reject_login_of_an_unknown_user_asks_nobody() {
    let mut state = SessionState::Greeter;
    let mut vault = FakeVault::with_password();
    let (status, _, served) =
        ask(&login_frame(b"eve", &Grant::new(GRANT)), GREETER, &mut state, &mut vault);
    assert_eq!((status, served), (wire::STATUS_UNKNOWN_USER, Served::Quiet));
    assert!(vault.asked.is_empty());
}

#[test]
fn test_reject_a_grant_used_twice() {
    let mut vault = FakeVault::with_password();
    let frame = login_frame(b"ada", &Grant::new(GRANT));
    // A refused first use (another prover) spends the grant for everyone.
    let mut state = SessionState::Greeter;
    assert_eq!(ask(&frame, OTHER, &mut state, &mut vault).0, wire::STATUS_DENIED);
    assert_eq!(ask(&frame, GREETER, &mut state, &mut vault).0, wire::STATUS_DENIED);
    assert_eq!(state, SessionState::Greeter);
}
