// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Part of tests/networks.rs: what a save leaves in the vault for each kind of security
//!   (the key of WPA2, the point of WPA3, or both), a canary of all of them through every record,
//!   blob and `Debug`, forgetting a network by the vault's item, and who may ask for an op.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! TEST_COVERAGE: this file is the coverage; all values are synthetic

use nexus_wire::settingsd::networks as wire;
use nexus_wlan::secret::{derive, Point, Use};
use settingsd::gate::{may_set, PolicyAnswer, Refusal};
use settingsd::nets::{admit, Forgotten, Item, Networks, No, Saved, World};

use super::{hex, holds, net, refused, rows, state, Fake, Which, OTHER, PASS, PHRASE};

const SAE: u8 = 3;

fn wpa3(name: &[u8]) -> Which<'_> {
    Which { security: SAE, name }
}

/// The ways a `Debug` could show bytes.
fn shown(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let decimal: Vec<String> = bytes.iter().map(|byte| format!("{byte}")).collect();
    let upper = hex.join("").to_uppercase();
    vec![text, hex.join(""), hex.join(":"), hex.join(", "), upper, decimal.join(", ")]
}

/// The point of `phrase` in the network `name`, as its bytes.
fn point(phrase: &[u8], name: &[u8]) -> [u8; 64] {
    let mut bytes = [0u8; 64];
    Point::derive(phrase, name).write(&mut bytes);
    bytes
}

#[test]
fn a_save_leaves_what_each_kind_of_network_is_joined_with() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    let name = b"made-up-a";
    let key = *derive(PHRASE, name).unwrap().expose();

    // WPA2 with a passphrase: the key, then the point, so that the network is joined with WPA3
    // wherever an access point offers it.
    assert_eq!(nets.save(&net(name), PHRASE, &mut world), Ok(Saved { id: 0, kept: true }));
    let used = &world.items[&1].used;
    assert_eq!((used.len(), &used[..32], &used[32..]), (96, &key[..], &point(PHRASE, name)[..]));
    // WPA2 with the key itself: there is no password to make a point from.
    nets.save(&net(b"made-up-b"), &hex(3), &mut world).unwrap();
    assert_eq!(world.items[&2].used, [0x33; 32]);
    // WPA3: the point alone. No key of WPA2 exists for a driver to fall back on.
    assert_eq!(nets.save(&wpa3(name), PHRASE, &mut world), Ok(Saved { id: 2, kept: true }));
    let used = &world.items[&3].used;
    assert_eq!(used[..], point(PHRASE, name));
    assert!(!holds(used, &key[..8]) && world.items[&3].passphrase == PHRASE);

    // What the drivers read is what was put, part for part.
    for (item, has_key, has_point) in [(1, true, true), (2, true, false), (3, false, true)] {
        let read = Use::read(&world.items[&item].used).unwrap();
        assert_eq!((read.key.is_some(), read.point.is_some()), (has_key, has_point), "{item}");
    }
    assert!(Use::read(&world.items[&1].used).unwrap().point == Some(Point::derive(PHRASE, name)));

    // The same name saved as WPA2 and as WPA3 is two networks; each is joined unasked.
    let list = rows(&nets);
    let kinds: Vec<_> = list.iter().map(|row| (row.id, row.security, row.auto, row.item)).collect();
    assert_eq!(kinds, [(0, PASS, true, 1), (1, PASS, true, 2), (2, SAE, true, 3)]);
    assert_ne!(list[0].address, list[2].address);
    // Another password for the WPA3 network: another point, the old item retired.
    assert_eq!(nets.save(&wpa3(name), OTHER, &mut world), Ok(Saved { id: 2, kept: true }));
    assert_eq!(world.items[&4].used[..], point(OTHER, name));
    assert!(nets.owes_deletions());
    // And it comes back from the disk as the kind it was saved as.
    let back = Networks::from_blob(&nets.to_blob()).unwrap();
    assert_eq!(back.id_of(&wpa3(name)), Ok(2));
}

#[test]
fn test_reject_hex_key_for_a_wpa3_network() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    nets.save(&wpa3(b"made-up-a"), PHRASE, &mut world).unwrap();
    // 64 digits are a key of WPA2: WPA3 proves a password, and there is none in them.
    let bad: [&[u8]; 6] = [&hex(1), b"", b"1234567", &[b'a'; 65], b"1234567\n", &[0x80; 12]];
    for phrase in bad {
        // A network not known yet, and one that is: it keeps the secret it had.
        refused(&mut nets, &mut world, wpa3(b"made-up-c"), phrase, No::BadPassphrase, 0);
        refused(&mut nets, &mut world, wpa3(b"made-up-a"), phrase, No::BadPassphrase, 0);
    }
    assert_eq!((world.items.len(), world.randoms), (1, 1));
}

#[test]
fn test_reject_secret_in_a_record_or_a_line() {
    const NAME: &[u8] = b"CANARY-NAME-made-up";
    const SECRET: &[u8] = b"CANARY-PHRASE made up 01";
    let key = *derive(SECRET, NAME).unwrap().expose();
    let point = point(SECRET, NAME);
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    let first = nets.save(&net(NAME), PHRASE, &mut world);
    let second = nets.save(&net(NAME), SECRET, &mut world);
    let newer = nets.save(&wpa3(NAME), SECRET, &mut world);
    world.put_ok = false;
    let third = nets.save(&net(NAME), SECRET, &mut world);
    let bad = nets.save(&net(NAME), &SECRET[..7], &mut world);
    // The canary is live: the vault got all three, and nothing else did.
    let stored = &world.items[&2];
    assert!(stored.passphrase == SECRET && stored.label == NAME);
    assert!(stored.used[..32] == key && stored.used[32..] == point);
    assert!(world.items[&3].used == point && world.items[&3].passphrase == SECRET);

    let list = rows(&nets);
    let address = list[0].address;
    let mut bytes = nets.to_blob();
    for row in &list {
        bytes.extend([row.id, row.security, u8::from(row.auto), u8::from(row.kept)]);
        bytes.extend(row.address);
        bytes.extend(row.item.to_le_bytes());
        bytes.extend(&row.name);
    }
    assert!(holds(&bytes, NAME) && holds(&bytes, &address));
    assert!(!holds(&bytes, SECRET) && !holds(&bytes, &SECRET[..8]));
    for secret in [&key[..], &point[..32], &point[32..]] {
        assert!(!holds(&bytes, &secret[..8]) && !holds(&bytes, &secret[24..]));
    }

    let item = Item { id: 2, kept: true };
    let no = [No::NotKnown, No::BadPassphrase, No::Unsupported, No::Full, No::Unavailable];
    let forgotten = nets.forget_item(3, &mut world);
    let used = Use::read(&world.items[&2].used).unwrap();
    let lines = format!(
        "{nets:?} {first:?} {second:?} {newer:?} {third:?} {bad:?} {item:?} {no:?} {forgotten:?} \
         {used:?}"
    );
    assert!(lines.contains("Name(len=19)") && lines.contains("BadPassphrase"));
    assert!(lines.contains("Point(64 bytes)") && lines.contains("Forgotten"));
    for secret in [SECRET, &key, &point[..32], &point[32..], NAME, &address] {
        for text in shown(secret) {
            assert!(!lines.contains(&text), "a line shows {} bytes of a canary", secret.len());
        }
        // Not a part of it either.
        for text in shown(&secret[..6]) {
            assert!(!lines.contains(&text));
        }
    }
}

/// Three networks with the items 1, 2 and 3; the second was saved twice, so that item 2 is one
/// still to delete and the network names item 4.
fn three() -> (Networks, Fake) {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    nets.save(&net(b"made-up-a"), PHRASE, &mut world).unwrap();
    nets.save(&wpa3(b"made-up-b"), PHRASE, &mut world).unwrap();
    nets.save(&net(b"made-up-c"), &hex(1), &mut world).unwrap();
    nets.save(&wpa3(b"made-up-b"), OTHER, &mut world).unwrap();
    (nets, world)
}

#[test]
fn forgetting_an_item_forgets_the_network_that_names_it() {
    let (mut nets, mut world) = three();
    // A vault that does not answer leaves the network, so that the user can forget it again.
    world.delete_ok = false;
    let before = state(&nets);
    assert_eq!(nets.forget_item(4, &mut world), Err(No::Unavailable));
    assert_eq!(state(&nets), before);
    world.delete_ok = true;
    // The secret first, then the record: as `forget` does.
    assert_eq!(nets.forget_item(4, &mut world), Ok(Forgotten { network: Some(1), moved: true }));
    assert_eq!(world.deletes, [4, 4]);
    assert!(!world.items.contains_key(&4));
    assert_eq!(nets.id_of(&wpa3(b"made-up-b")), Err(No::NotKnown));
    let left: Vec<_> = rows(&nets).iter().map(|row| (row.id, row.item)).collect();
    assert_eq!(left, [(0, 1), (2, 3)]);
    // The other networks kept their secrets, and the freed id is used again.
    assert!(world.items.contains_key(&1) && world.items.contains_key(&3));
    assert_eq!(nets.save(&net(b"made-up-d"), PHRASE, &mut world), Ok(Saved { id: 1, kept: true }));
    // Forgotten by its name, a network is not there to be forgotten by its item.
    assert_eq!(nets.forget(&net(b"made-up-a"), &mut world), Ok(0));
    assert_eq!(nets.forget_item(1, &mut world), Ok(Forgotten { network: None, moved: false }));
    assert_eq!(nets.len(), 2);
}

#[test]
fn an_item_no_network_names_is_deleted_alone() {
    let (mut nets, mut world) = three();
    // One of ours that no record names: left by a start that lost the records, say.
    let orphan = world.put_item(b"made-up-z", &[7; 32], PHRASE).unwrap();
    let records = rows(&nets);
    let blob = nets.to_blob();
    let forgotten = nets.forget_item(orphan.id, &mut world);
    assert_eq!(forgotten, Ok(Forgotten { network: None, moved: false }));
    assert!(!world.items.contains_key(&orphan.id));
    assert_eq!((rows(&nets), nets.to_blob()), (records.clone(), blob.clone()));
    // One that waits to be deleted: it goes now, and the blob no longer owes it.
    assert!(nets.owes_deletions() && world.items.contains_key(&2));
    assert_eq!(nets.forget_item(2, &mut world), Ok(Forgotten { network: None, moved: true }));
    assert!(!world.items.contains_key(&2) && !nets.owes_deletions());
    assert_eq!(rows(&nets), records);
    assert_ne!(nets.to_blob(), blob);
    assert!(!nets.saved(&mut world), "nothing is left to delete");
    assert_eq!(world.deletes, [orphan.id, 2]);
}

/// A vault that holds other services' items too: it deletes for the owner alone.
struct Shared {
    ours: Fake,
    theirs: Vec<u32>,
}

impl World for Shared {
    fn random(&mut self, out: &mut [u8]) -> bool {
        self.ours.random(out)
    }

    fn put_item(&mut self, label: &[u8], used: &[u8], passphrase: &[u8]) -> Result<Item, No> {
        self.ours.put_item(label, used, passphrase)
    }

    fn delete_item(&mut self, id: u32) -> Result<(), No> {
        match self.theirs.contains(&id) {
            true => Err(No::NotKnown),
            false => self.ours.delete_item(id),
        }
    }
}

#[test]
fn test_reject_forget_item_of_another_owner() {
    let (mut nets, ours) = three();
    let mut world = Shared { ours, theirs: vec![9, 40] };
    let before = state(&nets);
    for item in [9, 40] {
        assert_eq!(nets.forget_item(item, &mut world), Err(No::NotKnown));
    }
    // Item 0 is no item: the vault is not asked.
    assert_eq!(nets.forget_item(0, &mut world), Err(No::NotKnown));
    assert_eq!(No::NotKnown.status(), wire::STATUS_NOT_KNOWN);
    // A number of ours that the vault gave to another service since (it lost its disk, ours did
    // not): the record that still names it does not make the item ours. Nothing is deleted and
    // the record stays; by its name the user cannot forget it either while the vault refuses.
    world.theirs.push(3);
    assert_eq!(nets.forget_item(3, &mut world), Err(No::NotKnown));
    assert_eq!(nets.forget(&net(b"made-up-c"), &mut world), Err(No::Unavailable));
    assert_eq!(state(&nets), before);
    assert_eq!(world.ours.items.len(), 4);
    assert!(world.ours.deletes.is_empty());
}

#[test]
fn test_reject_forget_item_without_net_configure() {
    const APP: u64 = 0x5e77_1465;
    // What policyd would answer a sender that holds `held`.
    let asks = |held: &'static [&'static str], sender: u64, op: u8| {
        let mut asked = Vec::new();
        let answer = admit(op, |cap| {
            may_set(Some(cap), sender, |who, cap| {
                asked.push((who, cap.to_string()));
                match held.contains(&cap) {
                    true => PolicyAnswer::Allow,
                    false => PolicyAnswer::Deny,
                }
            })
        });
        (answer, asked)
    };
    let changes = [
        wire::OP_NET_SAVE,
        wire::OP_NET_JOIN,
        wire::OP_NET_AUTO,
        wire::OP_NET_FORGET,
        wire::OP_NET_FORGET_ITEM,
    ];
    for op in changes {
        // A driver reads the records; it changes none, and deletes no item.
        let (answer, asked) = asks(&["net.station"], APP, op);
        assert_eq!(answer, Err(Refusal::Deny), "op {op}");
        assert_eq!(asked, [(APP, "net.configure".to_string())], "op {op}");
        assert_eq!(asks(&[], APP, op).0, Err(Refusal::Deny));
        assert_eq!(asks(&["net.configure"], APP, op).0, Ok(()));
        // Nobody the kernel names: policyd is not even asked.
        assert_eq!(asks(&["net.configure"], 0, op), (Err(Refusal::Unattributed), vec![]));
    }
    // The list is read by who holds either one, and by nobody else.
    assert_eq!(asks(&["net.station"], APP, wire::OP_NET_LIST).0, Ok(()));
    assert_eq!(asks(&["net.configure"], APP, wire::OP_NET_LIST).0, Ok(()));
    assert_eq!(asks(&["net.other"], APP, wire::OP_NET_LIST).0, Err(Refusal::Deny));
    // A policy service that does not answer admits nobody.
    let silent = admit(wire::OP_NET_FORGET_ITEM, |cap| {
        may_set(Some(cap), APP, |_, _| PolicyAnswer::Unreachable)
    });
    assert_eq!(silent, Err(Refusal::Unreachable));
}
