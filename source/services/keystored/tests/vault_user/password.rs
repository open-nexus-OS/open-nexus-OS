// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Setting, changing and removing the login password: who may, what a change needs,
//!   the order of the writes, and what a stored credential must be to count as one
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: a module of tests/vault_user_contract.rs; all values are synthetic

use keystored::vault::credential::Slot;
use keystored::vault::kdf::Params;
use keystored::vault::{Kept, Line, VaultError};
use nexus_wire::vault::user::{Grant, Purpose, UserState, ENTRY_UNDER_PASSWORD};

use crate::world::*;

/// Where a credential record has its memory cost, its passes and its lanes.
const M_KIB_AT: usize = 6;
const T_AT: usize = 10;
const P_AT: usize = 11;

fn under_password(world: &mut World, id: u32) -> bool {
    let listed = world.list(SETTINGS, 0).unwrap();
    let entry = listed.entries.iter().find(|entry| entry.id == id).unwrap();
    entry.flags & ENTRY_UNDER_PASSWORD != 0
}

#[test]
fn a_first_password_is_copy_a_copy_b_the_checkpoint_then_the_parts() {
    let mut world = World::new();
    let id = world.put();
    world.store.wrote.clear();
    world.set(Grant::NONE, PASSWORD).unwrap();
    let order = [Wrote::Slot(Slot::CredA), Wrote::Slot(Slot::CredB), Wrote::Checkpoint];
    assert_eq!(world.store.wrote[..3], order);
    assert_eq!(world.store.wrote[3..], [Wrote::Item(id)]);
    assert_eq!(
        world.store.slot_bytes(USER, Slot::CredA),
        world.store.slot_bytes(USER, Slot::CredB)
    );
    assert_eq!(world.store.slot_bytes(USER, Slot::CredA).unwrap().len(), 100);
    assert!(under_password(&mut world, id));
    assert_eq!(world.host.lines, [Line::PasswordSet { m_kib: 19_456, t: 2, ms: 300 }]);
    // Somebody else's password is his own: other records, another key.
    world.switch_to(OTHER_USER);
    world.set(Grant::NONE, PASSWORD).unwrap();
    assert_ne!(
        world.store.slot_bytes(USER, Slot::CredA),
        world.store.slot_bytes(OTHER_USER, Slot::CredA)
    );
}

#[test]
fn test_reject_user_set_without_the_capability() {
    let (mut world, _) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    let before = (world.store.slots.clone(), world.host.stretched.len());
    for sender in [GREETER, VAULT_APP, SESSIOND, OTHER] {
        assert_eq!(world.set_as(sender, grant, NEW_PASSWORD), Err(VaultError::Deny));
        assert_eq!(world.set_as(sender, Grant::NONE, b""), Err(VaultError::Deny));
    }
    assert_eq!((world.store.slots.clone(), world.host.stretched.len()), before);
    // The refusal came before the look at the grant: it is still Settings' to use.
    assert_eq!(world.set(grant, NEW_PASSWORD), Ok(()));
}

#[test]
fn test_reject_user_set_with_nobody_active() {
    let mut world = World::new();
    world.switch_to(b"");
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Deny));
    assert!(world.store.wrote.is_empty() && world.host.stretched.is_empty());
    // The user is the session's, never a field: Settings cannot name somebody else.
    world.switch_to(OTHER_USER);
    world.set(Grant::NONE, PASSWORD).unwrap();
    assert_eq!(world.state(OTHER_USER), (UserState::Set, 0));
    assert_eq!(world.state(USER), (UserState::None, 0));
}

#[test]
fn test_reject_a_change_without_a_grant() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    assert_eq!(world.set(Grant::NONE, NEW_PASSWORD), Err(VaultError::Deny));
    assert_eq!(world.set(Grant::new([0x5A; 16]), NEW_PASSWORD), Err(VaultError::Deny));
    assert_eq!(world.set(Grant::NONE, b""), Err(VaultError::Deny), "nor is it removed");
    assert!(world.store.wrote.is_empty());
    assert_eq!(world.host.stretched.len(), derived);
    assert_eq!(refused(world.login_grant(NEW_PASSWORD)), VaultError::Wrong { wait_s: 0 });
    assert!(world.login_grant(PASSWORD).is_ok());
}

#[test]
fn test_reject_a_change_with_a_login_grant() {
    let (mut world, _) = World::with_password();
    let grant = world.prove(SETTINGS, Purpose::Login, USER, PASSWORD).unwrap();
    assert_eq!(world.set(grant, NEW_PASSWORD), Err(VaultError::Deny));
    // A reveal grant another sender got for the same user is not Settings' either.
    let grant = world.prove(VAULT_APP, Purpose::Reveal, USER, PASSWORD).unwrap();
    assert_eq!(world.set(grant, NEW_PASSWORD), Err(VaultError::Deny));
    assert_eq!(world.vault.grants_alive(), 0, "a grant that was shown is used up");
    assert!(world.login_grant(PASSWORD).is_ok());
}

#[test]
fn test_reject_a_new_password_under_six_bytes() {
    let mut world = World::new();
    for bad in [&b"s"[..], b"synth", &[b'x'; 129]] {
        assert_eq!(world.set(Grant::NONE, bad), Err(VaultError::Malformed));
    }
    assert!(world.store.wrote.is_empty() && world.host.stretched.is_empty());
    assert_eq!(world.set(Grant::NONE, b"synth6"), Ok(()));
    // A change is held to the same bounds, and a refused one spends no grant.
    let grant = world.reveal_grant(b"synth6").unwrap();
    assert_eq!(world.set(grant, b"synth"), Err(VaultError::Malformed));
    assert_eq!(world.set(grant, &[b'x'; 128]), Ok(()));
    // No password to remove is no password removed.
    let mut world = World::new();
    assert_eq!(world.set(Grant::NONE, b""), Err(VaultError::NotFound));
}

#[test]
fn test_reject_a_first_password_with_a_grant() {
    // A grant of somebody who has a password, shown for somebody who has none.
    let (mut world, _) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.store.wrote.clear();
    world.switch_to(OTHER_USER);
    let grant_of_his_own = Grant::new([0x33; 16]);
    for grant in [grant, grant_of_his_own] {
        assert_eq!(world.set(grant, NEW_PASSWORD), Err(VaultError::Deny));
    }
    assert_eq!(world.state(OTHER_USER), (UserState::None, 0));
    assert!(world.store.wrote.is_empty());
}

#[test]
fn a_change_keeps_what_lies_under_the_password_and_ends_the_old_one() {
    let (mut world, id) = World::with_password();
    let old = world.store.slot_bytes(USER, Slot::CredA).unwrap();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.store.wrote.clear();
    world.set(grant, NEW_PASSWORD).unwrap();
    let order = [Wrote::Slot(Slot::CredA), Wrote::Slot(Slot::CredB), Wrote::Checkpoint];
    assert_eq!(world.store.wrote, order, "no item is written: the user's key stays");
    let new = world.store.slot_bytes(USER, Slot::CredA).unwrap();
    assert_eq!((old[1..5].to_vec(), new[1..5].to_vec()), (vec![1, 0, 0, 0], vec![2, 0, 0, 0]));
    assert_ne!(old[12..28], new[12..28], "a fresh salt");
    assert!(world.host.lines.contains(&Line::PasswordChanged { m_kib: 19_456, t: 2, ms: 300 }));
    assert_eq!(refused(world.reveal_grant(PASSWORD)), VaultError::Wrong { wait_s: 0 });
    let grant = world.reveal_grant(NEW_PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
    assert_eq!(world.used(id).unwrap(), USE);
}

#[test]
fn test_reject_a_grant_after_user_set() {
    let (mut world, id) = World::with_password();
    let used = world.reveal_grant(PASSWORD).unwrap();
    let other = world.prove(VAULT_APP, Purpose::Reveal, USER, PASSWORD).unwrap();
    let login = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.vault.grants_alive(), 3);
    world.set(used, NEW_PASSWORD).unwrap();
    assert_eq!((world.vault.grants_alive(), world.vault.grant_deadline()), (0, None));
    assert_eq!(refused(world.reveal(SETTINGS, id, &used)), VaultError::Deny);
    assert_eq!(refused(world.reveal(VAULT_APP, id, &other)), VaultError::Deny);
    assert_eq!(world.login(SESSIOND, USER, login, GREETER), Err(VaultError::Deny));
    assert_eq!(world.set(used, PASSWORD), Err(VaultError::Deny));
    // A refused change ends them as well: the grant was looked at.
    let other = world.prove(VAULT_APP, Purpose::Reveal, USER, NEW_PASSWORD).unwrap();
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Deny));
    assert_eq!(refused(world.reveal(VAULT_APP, id, &other)), VaultError::Deny);
}

#[test]
fn removing_moves_the_parts_back_before_the_copies_go() {
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.store.wrote.clear();
    world.set(grant, b"").unwrap();
    let order = [
        Wrote::Item(id),
        Wrote::Cleared(Slot::CredA),
        Wrote::Cleared(Slot::CredB),
        Wrote::Cleared(Slot::Tries),
        Wrote::Checkpoint,
    ];
    assert_eq!(world.store.wrote, order);
    assert!(world.store.slots.is_empty());
    assert_eq!(world.host.lines.last(), Some(&Line::PasswordRemoved));
    assert_eq!(world.state(USER), (UserState::None, 0));
    assert!(!under_password(&mut world, id));
    assert_eq!(world.used(id).unwrap(), USE);
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Ok(()));
    // The part is whole under seal 1: the next password takes it along again.
    world.set(Grant::NONE, NEW_PASSWORD).unwrap();
    let grant = world.reveal_grant(NEW_PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
}

#[test]
fn test_reject_removing_while_a_part_would_be_lost() {
    // The disk does not take the rewritten item: the copies stay, the password holds.
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.store.item_kept = Kept::ThisStart;
    assert_eq!(world.set(grant, b""), Err(VaultError::Unavailable));
    assert_eq!(world.state(USER), (UserState::Set, 0));
    world.store.item_kept = Kept::Disk;
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);

    // A part under the password that does not open is not left behind for good.
    let (mut world, id) = World::with_password();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    let record = world.store.items.get_mut(&id).unwrap();
    *record.last_mut().unwrap() ^= 1;
    assert_eq!(world.set(grant, b""), Err(VaultError::Damaged));
    assert_eq!(world.state(USER), (UserState::Set, 0));
    assert_eq!(world.store.slot_bytes(USER, Slot::CredA).map(|bytes| bytes.len()), Some(100));
}

#[test]
fn test_reject_a_password_whose_checkpoint_failed() {
    let mut world = World::new();
    world.store.checkpoints = false;
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Unavailable));
    assert!(world.host.lines.is_empty(), "no line says set");
    // Copy b refused: the same.
    let mut world = World::new();
    world.store.refuses_slot = Some(Slot::CredB);
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Unavailable));
    assert!(world.host.lines.is_empty());
    assert!(!world.store.wrote.contains(&Wrote::Checkpoint));
    // Without the device key or entropy: nothing derived, nothing written.
    for broken in [0, 1] {
        let mut world = World::new();
        if broken == 0 {
            world.host.signature = None;
        } else {
            world.host.entropy = false;
        }
        assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Unavailable));
        assert!(world.store.wrote.is_empty() && world.host.stretched.is_empty());
    }
}

#[test]
fn test_reject_a_credential_below_the_floor() {
    // Never written below it: the slowest device still gets the floor.
    let mut world = World::new();
    world.host.floor_ms = 60_000;
    world.set(Grant::NONE, PASSWORD).unwrap();
    assert_eq!(world.host.stretched, [Params::FLOOR]);
    let record = world.store.slot_bytes(USER, Slot::CredA).unwrap();
    assert_eq!(record[M_KIB_AT..T_AT], 19_456u32.to_le_bytes());
    assert_eq!((record[T_AT], record[P_AT]), (2, 1));

    // Never accepted below it (or above the cap): such a record is no credential, and no
    // password is ever derived with what it asks for.
    let weaker: [(u32, u8, u8); 6] = [
        (19_455, 2, 1),
        (8, 2, 1),
        (19_456, 1, 1),
        (32_769, 2, 1),
        (19_456, 17, 1),
        (19_456, 2, 2),
    ];
    for (m_kib, t, p) in weaker {
        let (mut world, _) = World::with_password();
        let derived = world.host.stretched.len();
        let mut record = world.store.slot_bytes(USER, Slot::CredA).unwrap();
        record[M_KIB_AT..T_AT].copy_from_slice(&m_kib.to_le_bytes());
        (record[T_AT], record[P_AT]) = (t, p);
        world.store.put_slot(USER, Slot::CredA, &record);
        world.store.put_slot(USER, Slot::CredB, &record);
        assert_eq!(world.state(USER), (UserState::Damaged, 0), "m={m_kib} t={t} p={p}");
        assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Damaged);
        assert_eq!(world.host.stretched.len(), derived);

        // Beside a good copy it loses, whatever generation it claims, and is written anew.
        let (mut world, _) = World::with_password();
        let good = world.store.slot_bytes(USER, Slot::CredB).unwrap();
        record[1..5].copy_from_slice(&9u32.to_le_bytes());
        world.store.put_slot(USER, Slot::CredA, &record);
        assert_eq!(world.state(USER), (UserState::Set, 0));
        assert_eq!(world.store.slot_bytes(USER, Slot::CredA), Some(good));
        assert!(world.login_grant(PASSWORD).is_ok());
        assert_eq!(world.host.stretched.last(), Some(&Params::FLOOR));
    }

    // Inside the bounds but not what was wrapped: the head is sealed in, the tag refuses.
    let (mut world, _) = World::with_password();
    let mut record = world.store.slot_bytes(USER, Slot::CredA).unwrap();
    record[T_AT] = 3;
    world.store.put_slot(USER, Slot::CredA, &record);
    world.store.put_slot(USER, Slot::CredB, &record);
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wrong { wait_s: 0 });
}

#[test]
fn test_reject_a_credential_moved_to_another_user() {
    let (mut world, _) = World::with_password();
    for slot in [Slot::CredA, Slot::CredB] {
        let record = world.store.slot_bytes(USER, slot).unwrap();
        world.store.put_slot(OTHER_USER, slot, &record);
    }
    // It is a record, so he "has a password" — but his name is sealed in and it opens for
    // nobody else, with the password it was made for or any other.
    assert_eq!(world.state(OTHER_USER), (UserState::Set, 0));
    let answer = world.prove(GREETER, Purpose::Login, OTHER_USER, PASSWORD);
    assert_eq!(refused(answer), VaultError::Wrong { wait_s: 0 });
    assert_eq!(world.tries(OTHER_USER), Some(vec![1, 1]));
    // And a grant made for one user starts nobody else's session.
    let grant = world.login_grant(PASSWORD).unwrap();
    assert_eq!(world.login(SESSIOND, OTHER_USER, grant, GREETER), Err(VaultError::Deny));
}

#[test]
fn the_higher_generation_wins() {
    let (mut world, _) = World::with_password();
    let first = world.store.slot_bytes(USER, Slot::CredA).unwrap();
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.set(grant, NEW_PASSWORD).unwrap();
    // A cut between the two copies of a change leaves the new one beside the old one.
    for old_in in [Slot::CredA, Slot::CredB] {
        let mut world = World::over(world.store.clone());
        world.store.put_slot(USER, old_in, &first);
        assert_eq!(world.state(USER), (UserState::Set, 0));
        assert_eq!(world.host.lines, [Line::Healed]);
        assert_ne!(world.store.slot_bytes(USER, old_in), Some(first.clone()));
        assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wrong { wait_s: 0 });
        assert!(world.login_grant(NEW_PASSWORD).is_ok());
    }
}
