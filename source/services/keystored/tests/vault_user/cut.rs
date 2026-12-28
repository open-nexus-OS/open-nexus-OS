// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `user_set` (set, change, remove) cut after every single write: the store keeps
//!   what was written before the cut, keystored starts again, and the owner still logs in and
//!   still gets his items
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: a module of tests/vault_user_contract.rs; all values are synthetic

use nexus_wire::vault::user::{Grant, UserState};

use crate::world::*;

/// What a start over `store` must find. `passwords`: the ones the user may have now — exactly
/// one of them opens; `may_be_none`: no password at all is a state the cut may leave.
fn reopens(store: FakeStore, id: u32, passwords: &[&[u8]], may_be_none: bool, cut: usize) {
    let mut world = World::over(store);
    assert_eq!(world.used(id).unwrap(), USE, "cut {cut}: the use part");
    let password = match world.state(USER).0 {
        UserState::Damaged => panic!("cut {cut}: the credential reads as damaged"),
        UserState::None => {
            assert!(may_be_none, "cut {cut}: the password is gone");
            assert_eq!(world.login(SESSIOND, USER, Grant::NONE, GREETER), Ok(()), "cut {cut}");
            world.set(Grant::NONE, PASSWORD).unwrap();
            PASSWORD
        }
        UserState::Set => {
            let mut opens = Vec::new();
            for password in passwords {
                if let Ok(grant) = world.login_grant(password) {
                    assert_eq!(world.login(SESSIOND, USER, grant, GREETER), Ok(()), "cut {cut}");
                    opens.push(*password);
                }
            }
            assert_eq!(opens.len(), 1, "cut {cut}: exactly one password opens");
            opens[0]
        }
    };
    // Whatever seal the cut left each part under: the owner gets it, after his password.
    for item in [id, id + 1] {
        let grant = world.reveal_grant(password).unwrap();
        assert_eq!(world.reveal(SETTINGS, item, &grant).unwrap(), REVEAL, "cut {cut}: reveal");
        assert_eq!(world.used(item).unwrap(), USE, "cut {cut}: use");
    }
}

/// Runs `user_set(new)` once whole to count its writes, then once per cut point on a copy of
/// `base`; the proof before it (`prepare`) is not cut. Gives the number of writes.
fn cut_everywhere(
    base: &World,
    id: u32,
    new: &[u8],
    prepare: impl Fn(&mut World) -> Grant,
    passwords: &[&[u8]],
    may_be_none: bool,
) -> Vec<Wrote> {
    let attempt = |cut: Option<usize>| {
        let mut world = World::over(base.store.clone());
        let grant = prepare(&mut world);
        world.store.wrote.clear();
        world.store.writes_left = cut;
        let done = world.set(grant, new).is_ok();
        (world, done)
    };
    let (whole, done) = attempt(None);
    assert!(done, "the op, not cut");
    let writes = whole.store.wrote.clone();
    for cut in 0..=writes.len() {
        let (world, done) = attempt(Some(cut));
        assert_eq!(world.store.wrote, writes[..cut], "cut {cut}: the same writes up to it");
        // OK is said only with the checkpoint behind it; a write refused after it is a part
        // that moves at the next proof instead.
        assert_eq!(done, world.store.wrote.contains(&Wrote::Checkpoint), "cut {cut}");
        reopens(world.store, id, passwords, may_be_none, cut);
    }
    writes
}

#[test]
fn a_first_password_cut_after_every_write_reopens() {
    use keystored::vault::credential::Slot::{CredA, CredB};
    let mut base = World::new();
    let id = base.put();
    let _ = base.put();
    let writes = cut_everywhere(&base, id, PASSWORD, |_| Grant::NONE, &[PASSWORD], true);
    let order = [
        Wrote::Slot(CredA),
        Wrote::Slot(CredB),
        Wrote::Checkpoint,
        Wrote::Item(id),
        Wrote::Item(id + 1),
    ];
    assert_eq!(writes, order);
}

#[test]
fn a_change_cut_after_every_write_reopens() {
    let (mut base, id) = World::with_password();
    let _ = base.put();
    let prove = |world: &mut World| world.reveal_grant(PASSWORD).unwrap();
    let both: [&[u8]; 2] = [PASSWORD, NEW_PASSWORD];
    let writes = cut_everywhere(&base, id, NEW_PASSWORD, prove, &both, false);
    assert_eq!(writes.len(), 3);
}

#[test]
fn a_removal_cut_after_every_write_reopens() {
    let (mut base, id) = World::with_password();
    let _ = base.put();
    let prove = |world: &mut World| world.reveal_grant(PASSWORD).unwrap();
    let writes = cut_everywhere(&base, id, b"", prove, &[PASSWORD], true);
    // Two items back to seal 1, three records cleared, the checkpoint.
    assert_eq!(writes.len(), 6);
    assert_eq!(writes[..2], [Wrote::Item(id), Wrote::Item(id + 1)]);
    assert_eq!(writes[5], Wrote::Checkpoint);
}
