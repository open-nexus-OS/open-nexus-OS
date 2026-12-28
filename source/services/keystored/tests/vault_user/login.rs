// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessiond's question before a session starts: who may ask it, and which grant
//!   answers it for which user
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: a module of tests/vault_user_contract.rs; all values are synthetic

use keystored::vault::credential::Slot;
use keystored::vault::VaultError;
use nexus_wire::vault::user::{Grant, Purpose};

use crate::world::*;

#[test]
fn a_login_grant_starts_one_session_and_no_password_needs_none() {
    let (mut world, _) = World::with_password();
    let grant = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Ok(()));
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Err(VaultError::Deny), "once");
    // Somebody without a password logs in without a grant — and with none only.
    assert_eq!(world.login(SESSIOND, OTHER_USER, Grant::NONE, GREETER), Ok(()));
    let made_up = Grant::new([0x11; 16]);
    assert_eq!(world.login(SESSIOND, OTHER_USER, made_up, GREETER), Err(VaultError::Deny));
    for bad in [&b""[..], &[b'u'; 65]] {
        assert_eq!(world.login(SESSIOND, bad, Grant::NONE, GREETER), Err(VaultError::Malformed));
    }
}

#[test]
fn test_reject_login_check_from_a_sender_that_is_not_sessiond() {
    let (mut world, _) = World::with_password();
    let grant = world.login_grant(PASSWORD).unwrap();
    for sender in [GREETER, SETTINGS, VAULT_APP, WIFI, OTHER] {
        assert_eq!(world.login(sender, USER, grant, GREETER), Err(VaultError::Deny));
        // Not even the question whether somebody has a password is answered this way.
        assert_eq!(world.login(sender, OTHER_USER, Grant::NONE, GREETER), Err(VaultError::Deny));
    }
    assert_eq!(world.vault.counters().refused, 10);
    // The refusal came before the look at the grant: sessiond can still spend it.
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Ok(()));
}

#[test]
fn test_reject_login_without_a_grant_when_a_password_is_set() {
    let (mut world, _) = World::with_password();
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Deny));
    assert_eq!(world.login(SESSIOND, USER, Grant::new([0x77; 16]), GREETER), Err(VaultError::Deny));
    // A grant somebody holds does not answer for a request that shows none.
    let grant = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Deny));
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Ok(()));
}

#[test]
fn test_reject_login_with_a_reveal_grant() {
    let (mut world, id) = World::with_password();
    let grant = world.prove(GREETER, Purpose::Reveal, USER, PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Err(VaultError::Deny));
    assert_eq!(world.vault.grants_alive(), 0, "shown for the wrong purpose, it is used up");
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, grant, SETTINGS), Err(VaultError::Deny));
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
}

#[test]
fn test_reject_login_with_a_grant_of_another_prover() {
    let (mut world, _) = World::with_password();
    // Settings proved; sessiond was asked by the greeter.
    let grant = world.prove(SETTINGS, Purpose::Login, USER, PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Err(VaultError::Deny));
    assert_eq!(world.login(SESSIOND, USER, grant, SETTINGS), Err(VaultError::Deny), "used up");
    // The prover is who got the grant from keystored, not who hands it on.
    let grant = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, grant, SESSIOND), Err(VaultError::Deny));
    // A grant for one user starts nobody else's session, password or none.
    let grant = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, OTHER_USER, grant, GREETER), Err(VaultError::Deny));
    assert_eq!(world.vault.grants_alive(), 0);
}

#[test]
fn test_reject_login_when_the_credential_is_damaged() {
    let (mut world, _) = World::with_password();
    let grant = world.login_grant(PASSWORD).unwrap();
    world.store.damage(USER, Slot::CredA);
    world.store.damage(USER, Slot::CredB);
    // Not with a grant from before the damage, and not without one.
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Err(VaultError::Damaged));
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Damaged));
    assert_eq!(VaultError::Damaged.status(), nexus_wire::vault::STATUS_DAMAGED);
    // A store that does not answer is neither "damaged" nor "none", and spends no grant.
    let (mut world, _) = World::with_password();
    let grant = world.login_grant(PASSWORD).unwrap();
    world.store.answers = false;
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Err(VaultError::Unavailable));
    world.store.answers = true;
    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Ok(()));
}
