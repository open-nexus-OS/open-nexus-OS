// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The proof of a login password: who may prove, the attempts and their wait, what
//!   "no password" may be concluded from, the derivation's memory, and the canary
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: a module of tests/vault_user_contract.rs; all values are synthetic

use keystored::vault::credential::Slot;
use keystored::vault::kdf::Params;
use keystored::vault::{Line, VaultError};
use nexus_wire::vault::user::{Grant, Purpose, UserState, ENTRY_UNDER_PASSWORD};

use crate::world::*;

#[test]
fn a_right_password_gives_a_grant_and_moves_the_parts() {
    let mut world = World::new();
    let id = world.put();
    assert_eq!(world.state(USER), (UserState::None, 0));
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::NotFound, "no password yet");
    world.set(Grant::NONE, PASSWORD).unwrap();
    assert_eq!(world.state(USER), (UserState::Set, 0));
    // An item stored after the last proof lies under seal 1 until the next one.
    let later = world.put();
    let flags = |world: &mut World, id: u32| {
        let listed = world.list(SETTINGS, 0).unwrap();
        listed.entries.iter().find(|entry| entry.id == id).map(|entry| entry.flags).unwrap()
    };
    assert_ne!(flags(&mut world, id) & ENTRY_UNDER_PASSWORD, 0);
    assert_eq!(flags(&mut world, later) & ENTRY_UNDER_PASSWORD, 0);
    let grant = world.login_grant(PASSWORD).unwrap();
    assert!(!grant.is_none());
    assert_ne!(flags(&mut world, later) & ENTRY_UNDER_PASSWORD, 0);
    assert_eq!(world.tries(USER), Some(vec![1, 0]));
    // The use part, sealed again inside the rewritten record, still opens.
    assert_eq!(world.used(id).unwrap(), USE);
    assert_eq!(world.used(later).unwrap(), USE);
}

#[test]
fn test_reject_prove_without_the_capability() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    for sender in [OTHER, SESSIOND, WIFI, 0] {
        assert_eq!(refused(world.prove(sender, Purpose::Login, USER, PASSWORD)), VaultError::Deny);
        assert_eq!(world.state_as(sender, USER), Err(VaultError::Deny));
    }
    assert_eq!(world.vault.counters().refused, 8);
    assert_eq!(world.host.stretched.len(), derived, "nothing is derived for a stranger");
    assert_eq!((world.tries(USER), world.vault.grants_alive()), (None, 0));
}

#[test]
fn test_reject_prove_for_reveal_of_a_user_who_is_not_active() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    for active in [OTHER_USER, b"".as_slice()] {
        world.switch_to(active);
        let answer = world.prove(SETTINGS, Purpose::Reveal, USER, PASSWORD);
        assert_eq!(refused(answer), VaultError::Deny);
    }
    assert_eq!((world.host.stretched.len(), world.tries(USER)), (derived, None));
    // A login is what somebody who is not active yet proves for.
    assert!(world.prove(GREETER, Purpose::Login, USER, PASSWORD).is_ok());
}

#[test]
fn an_empty_name_is_the_active_user() {
    let (mut world, id) = World::with_password();
    assert_eq!(world.state_as(SETTINGS, b"").unwrap().0, UserState::Set);
    let grant = world.prove(SETTINGS, Purpose::Reveal, b"", PASSWORD).ok().unwrap();
    assert!(world.reveal(SETTINGS, id, &grant).is_ok(), "the grant is the active user's");
    world.switch_to(OTHER_USER);
    assert_eq!(world.state_as(SETTINGS, b"").unwrap().0, UserState::None);
}

#[test]
fn test_reject_an_empty_name_with_nobody_active() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    world.switch_to(b"");
    assert_eq!(refused(world.state_as(SETTINGS, b"")), VaultError::Deny);
    for purpose in [Purpose::Reveal, Purpose::Login] {
        assert_eq!(refused(world.prove(SETTINGS, purpose, b"", PASSWORD)), VaultError::Deny);
    }
    assert_eq!((world.host.stretched.len(), world.tries(USER)), (derived, None));
}

#[test]
fn test_reject_a_wrong_password() {
    let (mut world, _) = World::with_password();
    assert_eq!(refused(world.login_grant(WRONG_PASSWORD)), VaultError::Wrong { wait_s: 0 });
    assert_eq!(world.tries(USER), Some(vec![1, 1]), "the count went up");
    // One byte off at the end: the tag decides, nothing is compared.
    let mut near = PASSWORD.to_vec();
    *near.last_mut().unwrap() ^= 1;
    assert_eq!(refused(world.login_grant(&near)), VaultError::Wrong { wait_s: 0 });
    assert_eq!(
        refused(world.login_grant(&PASSWORD[..PASSWORD.len() - 1])),
        VaultError::Wrong { wait_s: 0 }
    );
    assert_eq!(world.tries(USER), Some(vec![1, 3]));
    assert_eq!((world.vault.counters().wrong, world.vault.grants_alive()), (3, 0));
    assert!(world.login_grant(PASSWORD).is_ok());
    assert_eq!((world.tries(USER), world.vault.grants_alive()), (Some(vec![1, 0]), 1));
}

#[test]
fn test_reject_a_sixth_attempt_before_its_wait() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    for attempt in 1..=5u32 {
        let wait_s = if attempt == 5 { 30 } else { 0 };
        assert_eq!(refused(world.login_grant(WRONG_PASSWORD)), VaultError::Wrong { wait_s });
    }
    // The sixth is not taken — not even with the right password — and nothing is derived.
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 30 });
    assert_eq!(world.host.stretched.len(), derived + 5);
    assert_eq!(world.tries(USER), Some(vec![1, 5]));
    assert_eq!(world.state(USER), (UserState::Set, 30));
    world.pass(29);
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 1 });
    world.pass(1);
    // The wait is over: the next wrong one doubles it, the right one ends it.
    assert_eq!(refused(world.login_grant(WRONG_PASSWORD)), VaultError::Wrong { wait_s: 60 });
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 60 });
    world.pass(60);
    assert!(world.login_grant(PASSWORD).is_ok());
    assert_eq!((world.tries(USER), world.state(USER)), (Some(vec![1, 0]), (UserState::Set, 0)));
    let said = |s| world.host.lines.iter().filter(|line| **line == Line::Wait { s }).count();
    assert_eq!((said(30), said(60)), (1, 1), "a wait is said when it begins, once");
}

#[test]
fn test_reject_an_attempt_when_its_count_cannot_be_written() {
    let (mut world, id) = World::with_password();
    let derived = world.host.stretched.len();
    world.store.refuses_slot = Some(Slot::Tries);
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Unavailable);
    assert_eq!(refused(world.login_grant(WRONG_PASSWORD)), VaultError::Unavailable);
    assert_eq!(world.host.stretched.len(), derived, "an attempt that is not counted is not taken");
    assert_eq!((world.tries(USER), world.vault.grants_alive()), (None, 0));
    // The same with the power gone at exactly that write.
    world.store.refuses_slot = None;
    world.store.writes_left = Some(0);
    assert_eq!(refused(world.reveal_grant(PASSWORD)), VaultError::Unavailable);
    assert_eq!(world.host.stretched.len(), derived);
    world.store.writes_left = None;
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
}

#[test]
fn test_reject_a_wait_shortened_by_a_restart() {
    let (mut world, _) = World::with_password();
    for _ in 0..5 {
        let _ = world.login_grant(WRONG_PASSWORD);
    }
    world.pass(29);
    assert_eq!(world.state(USER), (UserState::Set, 1));
    // keystored starts again one second before the end: the wait begins anew, in full.
    let mut world = world.restart();
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 30 });
    assert_eq!(world.state(USER), (UserState::Set, 30));
    world.pass(29);
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 1 });
    world.pass(1);
    assert!(world.login_grant(PASSWORD).is_ok());

    // A count that does not open is five, never none.
    for garbage in [None, Some(&b"\x09\x09\x09"[..]), Some(&b""[..])] {
        let (mut world, _) = World::with_password();
        match garbage {
            Some(bytes) => world.store.put_slot(USER, Slot::Tries, bytes),
            None => world.store.damage(USER, Slot::Tries),
        }
        assert_eq!(world.state(USER), (UserState::Set, 30));
        assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Wait { wait_s: 30 });
        world.pass(30);
        assert!(world.login_grant(PASSWORD).is_ok());
        assert_eq!(world.tries(USER), Some(vec![1, 0]));
    }
    // A count the store does not answer for is an error, never zero.
    let (mut world, _) = World::with_password();
    world.store.answers = false;
    assert_eq!(world.state_as(GREETER, USER), Err(VaultError::Unavailable));
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Unavailable);
}

#[test]
fn test_reject_none_while_a_copy_is_damaged() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    world.store.damage(USER, Slot::CredA);
    world.store.drop_slot(USER, Slot::CredB);
    assert_eq!(world.state(USER), (UserState::Damaged, 0));
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Damaged);
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Damaged));
    assert_eq!(world.set(Grant::NONE, NEW_PASSWORD), Err(VaultError::Damaged));
    assert_eq!(world.host.stretched.len(), derived);
    let said = world.host.lines.iter().filter(|line| **line == Line::Damaged).count();
    assert_eq!(said, 1, "once per start");
    // Bytes that are no record are damage as well.
    world.store.put_slot(USER, Slot::CredB, &[1; 99]);
    assert_eq!(world.state(USER), (UserState::Damaged, 0));

    // One good copy is a password: it wins and the other is written anew.
    for (broken, good) in [(Slot::CredA, Slot::CredB), (Slot::CredB, Slot::CredA)] {
        let (mut world, _) = World::with_password();
        world.store.damage(USER, broken);
        assert_eq!(world.state(USER), (UserState::Set, 0));
        assert_eq!(world.host.lines, [Line::Healed]);
        assert_eq!(world.store.slot_bytes(USER, broken), world.store.slot_bytes(USER, good));
        assert!(world.store.unreadable.is_empty());
        assert!(world.login_grant(PASSWORD).is_ok());
    }
}

#[test]
fn test_reject_none_while_a_seal_3_part_exists() {
    let (mut world, _) = World::with_password();
    for slot in [Slot::CredA, Slot::CredB, Slot::Tries] {
        world.store.drop_slot(USER, slot);
    }
    // Both copies are gone and the store says so — but an item lies under the password.
    assert_eq!(world.state(USER), (UserState::Damaged, 0));
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Damaged));
    assert_eq!(world.set(Grant::NONE, NEW_PASSWORD), Err(VaultError::Damaged));
    // It is his item that says so, nobody else's.
    assert_eq!(world.state(OTHER_USER), (UserState::None, 0));

    // An item under seal 1 witnesses nothing.
    let mut world = World::new();
    let _ = world.put();
    assert_eq!(world.state(USER), (UserState::None, 0));
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Ok(()));
}

#[test]
fn test_reject_none_from_a_store_that_did_not_answer() {
    // Nobody has a password; the store that could say so has not answered.
    let mut world = World::new();
    let _ = world.put();
    world.store.wrote.clear();
    world.store.answers = false;
    assert_eq!(world.state_as(GREETER, USER), Err(VaultError::Unavailable));
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Unavailable));
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Unavailable);
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Unavailable));
    assert!(world.store.wrote.is_empty() && world.host.stretched.is_empty());

    // The copies said NOT_FOUND, then the item side lost its disk while the items were read:
    // what it listed is not all there is, and the first answer is worth nothing.
    world.store.answers = true;
    world.store.loses_disk_at_ids = true;
    assert_eq!(world.state_as(GREETER, USER), Err(VaultError::Unavailable));
    world.store.answers = true;
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Err(VaultError::Unavailable));

    // The store answers: now it is believed.
    world.store.loses_disk_at_ids = false;
    world.store.answers = true;
    assert_eq!(world.state(USER), (UserState::None, 0));
    assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Ok(()));
}

#[test]
fn test_reject_kdf_memory_that_cannot_be_had() {
    let (mut world, _) = World::with_password();
    let derived = world.host.stretched.len();
    world.host.memory_kib = 19_455;
    assert_eq!(refused(world.login_grant(PASSWORD)), VaultError::Unavailable);
    assert_eq!(refused(world.login_grant(WRONG_PASSWORD)), VaultError::Unavailable);
    assert_eq!(world.tries(USER), None, "it costs the user no attempt");
    assert_eq!(world.host.stretched.len(), derived);
    world.host.memory_kib = u32::MAX;
    assert!(world.login_grant(PASSWORD).is_ok());

    // A first password without the floor's memory is not set, and nothing is written.
    let mut world = World::new();
    world.host.memory_kib = 0;
    assert_eq!(world.set(Grant::NONE, PASSWORD), Err(VaultError::Unavailable));
    assert!(world.store.wrote.is_empty());
    assert_eq!(world.state(USER), (UserState::None, 0));
}

#[test]
fn a_fast_device_gets_more_than_the_floor_and_every_proof_uses_the_records_values() {
    let mut world = World::new();
    world.host.floor_ms = 100;
    world.set(Grant::NONE, PASSWORD).unwrap();
    let tuned = Params::new(32_768, 3).unwrap();
    assert_eq!(world.host.stretched, [Params::FLOOR, tuned]);
    assert_eq!(world.host.lines, [Line::PasswordSet { m_kib: 32_768, t: 3, ms: 252 }]);
    assert!(world.login_grant(PASSWORD).is_ok());
    assert_eq!(world.host.stretched.last(), Some(&tuned));

    // More memory that cannot be had is no refusal: the floor's wrap is kept.
    let mut world = World::new();
    world.host.floor_ms = 100;
    world.host.memory_kib = 19_456;
    world.set(Grant::NONE, PASSWORD).unwrap();
    assert_eq!(world.host.lines, [Line::PasswordSet { m_kib: 19_456, t: 2, ms: 100 }]);
    assert!(world.login_grant(PASSWORD).is_ok());
    assert_eq!(world.host.stretched, [Params::FLOOR, Params::FLOOR]);
}

/// The canary: every password, part, label and user of this scenario carries `CANARY`; no
/// line, error, counter or `Debug` output of it may, and no stored byte holds a password or a
/// part in the clear.
#[test]
fn test_reject_password_in_log() {
    let mut said: Vec<String> = Vec::new();
    let mut world = World::new();
    let id = world.put();
    world.set(Grant::NONE, PASSWORD).unwrap();
    for _ in 0..6 {
        said.push(format!("{:?}", refused(world.login_grant(WRONG_PASSWORD))));
    }
    said.push(format!("{:?}", world.state(USER)));
    world.pass(30);
    let grant = world.reveal_grant(PASSWORD).unwrap();
    assert_eq!(world.reveal(SETTINGS, id, &grant).unwrap(), REVEAL);
    said.push(format!("{:?}", refused(world.reveal(SETTINGS, id, &grant))));
    let grant = world.reveal_grant(PASSWORD).unwrap();
    world.set(grant, NEW_PASSWORD).unwrap();
    said.push(format!("{:?}", refused(world.reveal_grant(PASSWORD))));
    said.push(format!("{:?}", world.set(Grant::NONE, PASSWORD)));
    world.store.damage(USER, Slot::CredB);
    let grant = world.reveal_grant(NEW_PASSWORD).unwrap();
    let stored = world.store.clone();
    world.set(grant, b"").unwrap();
    said.push(format!("{:?} {:#?}", world.state(USER), world.vault.counters()));
    said.push(format!("{:?}", world.store.wrote));
    let mut gone = World::over(stored);
    gone.store.damage(USER, Slot::CredA);
    gone.store.damage(USER, Slot::CredB);
    said.push(format!("{:?}", gone.state(USER)));
    said.push(format!("{:?}", refused(gone.login_grant(NEW_PASSWORD))));

    let lines: Vec<Line> = world.host.lines.iter().chain(&gone.host.lines).copied().collect();
    for kind in ["set", "changed", "removed"] {
        let line = format!("keystored: user password {kind} (m_kib=");
        assert!(lines.iter().any(|l| l.to_string().starts_with(&line)), "{kind}");
    }
    let text = |line: Line| line.to_string();
    assert_eq!(text(lines[0]), "keystored: user password set (m_kib=19456 t=2 ms=300 kept=1)");
    assert!(lines.contains(&Line::Wait { s: 30 }) && lines.contains(&Line::Healed));
    assert_eq!(text(Line::Wait { s: 30 }), "keystored: user wait (s=30)");
    assert_eq!(text(Line::Healed), "keystored: credential healed");
    assert_eq!(text(Line::Damaged), "keystored: credential damaged");
    assert_eq!(
        text(Line::PasswordRemoved),
        "keystored: user password removed (m_kib=0 t=0 ms=0 kept=1)"
    );
    assert!(gone.host.lines.contains(&Line::Damaged));
    for line in lines {
        said.push(format!("{line} {line:?}"));
    }
    assert!(said.len() > 15);
    for text in &said {
        assert!(!text.contains("CANARY"), "{text}");
    }

    // On the disk: no password and no part in the clear, in any record of any start.
    let holds = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    for store in [&world.store, &gone.store] {
        let records = store.slots.values().chain(store.items.values());
        for bytes in records {
            for secret in [PASSWORD, NEW_PASSWORD, WRONG_PASSWORD, REVEAL, USE] {
                assert!(!holds(bytes, secret));
            }
        }
        for bytes in store.slots.values() {
            assert!(!holds(bytes, b"CANARY"), "a user's records name nobody");
        }
    }
}
