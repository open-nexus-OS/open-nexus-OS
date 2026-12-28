// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Showing an item's reveal part for a grant — whose grant, for whom, how old, how
//!   often, how many — and the list of the active user's items
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: a module of tests/vault_user_contract.rs; all values are synthetic

use keystored::vault::grant::TTL_NS;
use keystored::vault::VaultError;
use nexus_wire::vault::user::{
    Grant, Purpose, ENTRY_HAS_REVEAL, ENTRY_HAS_USE, ENTRY_OWNED, ENTRY_UNDER_PASSWORD, LIST_MAX,
};

use crate::world::*;

#[test]
fn a_reveal_grant_shows_one_item_once() {
    let (mut world, id) = World::with_password();
    let later = world.put();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert!(!grant.is_none());
    assert_eq!(world.vault.grant_deadline(), Some(world.host.now_ns + TTL_NS));
    assert_eq!(world.reveal(SETTINGS, later, &grant).unwrap(), REVEAL);
    assert_eq!((world.vault.grants_alive(), world.vault.grant_deadline()), (0, None));
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
    assert_eq!(world.vault.counters().revealed, 2);
    // An item with no reveal part has nothing to show; the grant is used up all the same.
    let bare = world.put_parts(USE, b"");
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(SETTINGS, bare, &grant)), VaultError::NotFound);
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
}

#[test]
fn test_reject_reveal_without_a_grant() {
    let (mut world, id) = World::with_password();
    let _alive = world.reveal_grant(PASSWORD).unwrap();
    for grant in [Grant::NONE, Grant::new([0xA5; 16]), Grant::new([0xFF; 16])] {
        assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    }
    assert_eq!(world.vault.counters().revealed, 0);
    assert_eq!(world.vault.grants_alive(), 1, "a guess ends nobody's grant");
    // Without any password there is no grant to have, and nothing is shown.
    let mut world = World::new();
    let id = world.put();
    assert_eq!(refused(world.reveal(SETTINGS, id, &Grant::NONE)), VaultError::Deny);
}

#[test]
fn test_reject_reveal_with_a_login_grant() {
    let (mut world, id) = World::with_password();
    let grant = world.prove(SETTINGS, Purpose::Login, USER, PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    assert_eq!(world.vault.grants_alive(), 0, "shown for the wrong purpose, it is used up");
    assert_eq!(world.login(SESSIOND, USER, grant, SETTINGS), Err(VaultError::Deny));
}

#[test]
fn test_reject_reveal_with_a_grant_of_another_sender() {
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(VAULT_APP, id, &grant)), VaultError::Deny);
    // Whoever showed it: it was seen outside its owner's hands and is over.
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    assert_eq!(world.vault.counters().revealed, 0);
}

#[test]
fn test_reject_reveal_for_another_user() {
    let (mut world, id) = World::with_password();
    // The session changes hands: every reveal grant ends with it.
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.switch_to(OTHER_USER);
    assert_eq!(world.vault.grants_alive(), 0);
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    world.switch_to(USER);
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    // The other user's own grant shows his items, never the first one's.
    world.switch_to(OTHER_USER);
    world.set(Grant::NONE, NEW_PASSWORD).unwrap();
    let his = world.put();
    let grant = world.reveal_grant(NEW_PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    let grant = world.reveal_grant(NEW_PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, his, &grant).unwrap(), REVEAL);
    // A login grant survives the change of hands; nobody logged out by it.
    let login = world.login_grant(PASSWORD).unwrap();
    world.switch_to(USER);
    assert_eq!(world.login(SESSIOND, USER, login, GREETER), Ok(()));
    // With nobody active nothing is shown.
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.active.clear();
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
}

#[test]
fn test_reject_reveal_of_an_item_without_an_owner() {
    let mut world = World::new();
    world.switch_to(b"");
    let ownerless = world.put();
    world.switch_to(USER);
    world.set(Grant::NONE, PASSWORD).unwrap();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(SETTINGS, ownerless, &grant)), VaultError::Deny);
    // It is listed for everybody, as nobody's, and never moves under anybody's password.
    let listed = world.list(SETTINGS, 0).unwrap();
    assert_eq!(listed.entries.len(), 1);
    assert_eq!(listed.entries[0].flags, ENTRY_HAS_USE | ENTRY_HAS_REVEAL);
    assert_eq!(world.used(ownerless).unwrap(), USE);
}

#[test]
fn test_reject_reveal_after_30_s() {
    // The loop's deadline ends it.
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    let ends = world.vault.grant_deadline().unwrap();
    world.pass(29);
    assert_eq!(world.vault.grants_alive(), 1);
    world.pass(1);
    assert!(world.host.now_ns >= ends);
    assert_eq!((world.vault.grants_alive(), world.vault.grant_deadline()), (0, None));
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);

    // And a deadline that has not run yet lets nothing through: the age is checked at use.
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.host.now_ns += TTL_NS;
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.host.now_ns += TTL_NS - 1;
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
}

#[test]
fn test_reject_a_grant_used_twice() {
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
    assert_eq!(refused(world.reveal(SETTINGS, id, &grant)), VaultError::Deny);
    assert_eq!(world.set(grant, NEW_PASSWORD), Err(VaultError::Deny));
    let login = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, USER, login, GREETER), Ok(()));
    assert_eq!(world.login(SESSIOND, USER, login, GREETER), Err(VaultError::Deny));
    assert_eq!(world.vault.counters().revealed, 1);
}

#[test]
fn test_reject_a_fifth_grant_keeps_the_first() {
    let (mut world, id) = World::with_password();
    let mut grants = Vec::new();
    for _ in 0..5 {
        grants.push(world.reveal_grant(PASSWORD).unwrap());
        world.host.now_ns += SEC;
    }
    assert_eq!(world.vault.grants_alive(), 4);
    for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 4)] {
        assert_ne!(grants[a].bytes(), grants[b].bytes());
    }
    assert_eq!(refused(world.reveal(SETTINGS, id, &grants[0])), VaultError::Deny);
    for grant in &grants[1..] {
        assert_eq!(world.reveal(SETTINGS, id, grant).unwrap(), REVEAL);
    }
    assert_eq!(world.vault.grants_alive(), 0);
}

#[test]
fn test_reject_reveal_without_the_capability() {
    let (mut world, id) = World::with_password();
    // The greeter may prove; that gives it nothing to show.
    let grant = world.prove(GREETER, Purpose::Reveal, USER, PASSWORD).unwrap();
    assert_eq!(refused(world.reveal(GREETER, id, &grant)), VaultError::Deny);
    for sender in [WIFI, SESSIOND, OTHER] {
        assert_eq!(refused(world.reveal(sender, id, &grant)), VaultError::Deny);
    }
    assert_eq!(world.vault.counters().revealed, 0);
    // The use part's reader never gets the reveal part by reading.
    assert_eq!(world.used(id).unwrap(), USE);
}

#[test]
fn test_reject_list_without_the_capability() {
    let (mut world, _) = World::with_password();
    for sender in [GREETER, WIFI, SESSIOND, OTHER] {
        assert_eq!(refused(world.list(sender, 0)), VaultError::Deny);
    }
    assert_eq!(world.vault.counters().refused, 4);
}

#[test]
fn test_reject_list_of_another_users_items() {
    let (mut world, id) = World::with_password();
    world.switch_to(b"");
    assert!(world.list(SETTINGS, 0).unwrap().entries.is_empty(), "nobody active: none");
    let ownerless = world.put();
    world.switch_to(OTHER_USER);
    let his = world.put();
    let listed = world.list(VAULT_APP, 0).unwrap();
    let seen: Vec<(u32, u8)> = listed.entries.iter().map(|e| (e.id, e.flags)).collect();
    let both = ENTRY_HAS_USE | ENTRY_HAS_REVEAL;
    assert_eq!(seen, [(ownerless, both), (his, both | ENTRY_OWNED)]);
    assert!(listed.entries.iter().all(|entry| entry.label == LABEL && entry.kind == 1));
    world.switch_to(USER);
    let listed = world.list(SETTINGS, 0).unwrap();
    let seen: Vec<(u32, u8)> = listed.entries.iter().map(|e| (e.id, e.flags)).collect();
    assert_eq!(seen, [(id, both | ENTRY_OWNED | ENTRY_UNDER_PASSWORD), (ownerless, both)]);
}

#[test]
fn the_list_comes_in_pages() {
    let mut world = World::new();
    let ids: Vec<u32> = (0..LIST_MAX + 3).map(|_| world.put()).collect();
    let first = world.list(SETTINGS, 0).unwrap();
    assert!(first.more);
    let seen: Vec<u32> = first.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(seen, ids[..LIST_MAX]);
    let rest = world.list(SETTINGS, ids[LIST_MAX - 1]).unwrap();
    assert!(!rest.more);
    let seen: Vec<u32> = rest.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(seen, ids[LIST_MAX..]);
    assert!(world.list(SETTINGS, u32::MAX).unwrap().entries.is_empty());
}
