// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Contract tests of the known WiFi networks (RFC-0136) over a scripted world: every op,
//!   every refusal (it changes nothing and puts no item), the blob over crafted and generated
//!   bytes, and a canary passphrase, key, name and address through every record, blob and `Debug`
//! OWNERS: @runtime @security
//! STATUS: Functional
//! TEST_COVERAGE: this file is the coverage; all values are synthetic

use std::collections::BTreeMap;

use nexus_wire::settingsd::networks::{Which, KNOWN_MAX};
use nexus_wlan::secret::{derive, NetworkKey};
use settingsd::nets::{Item, Networks, No, Saved, World};

const OPEN: u8 = 1;
const PASS: u8 = 2;
const SAE: u8 = 3;
const PHRASE: &[u8] = b"made-up phrase 01";
const OTHER: &[u8] = b"made-up phrase 02";

fn net(name: &[u8]) -> Which<'_> {
    Which { security: PASS, name }
}

fn open(name: &[u8]) -> Which<'_> {
    Which { security: OPEN, name }
}

/// A passphrase that is the key itself: no derivation, so a test may save many.
fn hex(n: usize) -> [u8; 64] {
    [b"0123456789abcdef"[n % 16]; 64]
}

struct Stored {
    label: Vec<u8>,
    key: [u8; 32],
    passphrase: Vec<u8>,
}

/// The vault and the entropy service: they record what they were asked and refuse on demand.
#[derive(Default)]
struct Fake {
    entropy: bool,
    put_ok: bool,
    delete_ok: bool,
    kept: bool,
    /// `Some(id)`: the vault answers every put with this item.
    answer: Option<u32>,
    state: u64,
    next: u32,
    items: BTreeMap<u32, Stored>,
    randoms: usize,
    puts: usize,
    deletes: Vec<u32>,
}

impl Fake {
    fn new() -> Self {
        let (yes, state) = (true, 0x9E37_79B9_7F4A_7C15);
        Self { entropy: yes, put_ok: yes, delete_ok: yes, kept: yes, state, ..Self::default() }
    }
}

fn step(state: &mut u64) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state as u8
}

impl World for Fake {
    fn random(&mut self, out: &mut [u8]) -> bool {
        self.randoms += 1;
        if self.entropy {
            out.iter_mut().for_each(|byte| *byte = step(&mut self.state));
        }
        self.entropy
    }

    fn put_item(&mut self, label: &[u8], key: &NetworkKey, passphrase: &[u8]) -> Result<Item, No> {
        self.puts += 1;
        if !self.put_ok {
            return Err(No::Unavailable);
        }
        self.next += 1;
        let id = self.answer.unwrap_or(self.next);
        let stored =
            Stored { label: label.to_vec(), key: *key.expose(), passphrase: passphrase.to_vec() };
        self.items.insert(id, stored);
        Ok(Item { id, kept: self.kept })
    }

    fn delete_item(&mut self, id: u32) -> Result<(), No> {
        self.deletes.push(id);
        if !self.delete_ok {
            return Err(No::Unavailable);
        }
        self.items.remove(&id);
        Ok(())
    }
}

/// One line of `NET_LIST`, owned.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: u8,
    security: u8,
    name: Vec<u8>,
    auto: bool,
    kept: bool,
    address: [u8; 6],
    item: u32,
}

fn rows(nets: &Networks) -> Vec<Row> {
    let row = |e: nexus_wire::settingsd::networks::Entry<'_>| Row {
        id: e.id,
        security: e.which.security,
        name: e.which.name.to_vec(),
        auto: e.auto,
        kept: e.kept,
        address: e.address,
        item: e.item,
    };
    nets.entries().map(row).collect()
}

/// Everything a refusal must leave alone: the blob carries the items still to delete.
fn state(nets: &Networks) -> (Vec<u8>, Vec<Row>) {
    (nets.to_blob(), rows(nets))
}

/// `save` answers `no`, changes nothing and asks the vault `puts` times.
#[track_caller]
fn refused(
    nets: &mut Networks,
    world: &mut Fake,
    which: Which<'_>,
    phrase: &[u8],
    no: No,
    puts: usize,
) {
    let (before, had, deleted) = (state(nets), world.puts, world.deletes.len());
    assert_eq!(nets.save(&which, phrase, world), Err(no));
    assert_eq!(state(nets), before);
    assert_eq!(world.puts - had, puts);
    assert_eq!(world.deletes.len(), deleted);
}

fn holds(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn save_keeps_a_record_and_puts_one_item() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    assert!(nets.is_empty());
    assert_eq!(nets.save(&net(b"made-up-a"), PHRASE, &mut world), Ok(Saved { id: 0, kept: true }));
    let list = rows(&nets);
    assert_eq!((nets.len(), list.len(), world.puts), (1, 1, 1));
    let row = &list[0];
    assert_eq!((row.id, row.security, row.auto, row.kept, row.item), (0, PASS, true, true, 1));
    assert_eq!(row.name, b"made-up-a");
    // Locally administered, not a group.
    assert_eq!(row.address[0] & 0b11, 0b10);
    let stored = &world.items[&1];
    assert_eq!(stored.label, b"made-up-a");
    assert_eq!(stored.passphrase, PHRASE);
    assert_eq!(&stored.key, derive(PHRASE, b"made-up-a").unwrap().expose());
    assert_eq!(nets.id_of(&net(b"made-up-a")), Ok(0));
}

#[test]
fn save_again_keeps_id_and_address_and_retires_the_old_item() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    nets.save(&net(b"made-up-a"), PHRASE, &mut world).unwrap();
    let first = rows(&nets)[0].clone();
    assert_eq!(nets.set_auto(&net(b"made-up-a"), false), Ok(true));
    let blob = nets.to_blob();

    // A known network needs no entropy: its address stays.
    world.entropy = false;
    assert_eq!(nets.save(&net(b"made-up-a"), OTHER, &mut world), Ok(Saved { id: 0, kept: true }));
    let second = rows(&nets)[0].clone();
    assert_eq!(second, Row { item: 2, auto: true, ..first });
    assert_eq!((nets.len(), world.randoms), (1, 1));
    // Both items are in the vault until the disk has the record of the new one.
    assert!(world.deletes.is_empty() && world.items.len() == 2);
    assert_ne!(nets.to_blob(), blob);

    // A vault that cannot delete now is asked again the next time.
    world.delete_ok = false;
    assert!(!nets.saved(&mut world));
    world.delete_ok = true;
    let blob = nets.to_blob();
    assert!(nets.saved(&mut world));
    assert_eq!(world.deletes, [1, 1]);
    assert_ne!(nets.to_blob(), blob);
    assert!(world.items.contains_key(&2) && world.items.len() == 1);
    assert!(!nets.saved(&mut world));

    // A vault that keeps the number replaced the item itself: nothing is left to delete.
    world.answer = Some(2);
    nets.save(&net(b"made-up-a"), PHRASE, &mut world).unwrap();
    assert_eq!(rows(&nets)[0].item, 2);
    assert!(!nets.saved(&mut world));
    assert_eq!(world.deletes.len(), 2);
}

#[test]
fn auto_is_per_network_and_says_when_it_changed() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    nets.save(&net(b"made-up-a"), PHRASE, &mut world).unwrap();
    nets.save(&net(b"made-up-b"), PHRASE, &mut world).unwrap();
    assert_eq!(nets.set_auto(&net(b"made-up-b"), true), Ok(false));
    assert_eq!(nets.set_auto(&net(b"made-up-b"), false), Ok(true));
    assert_eq!(nets.set_auto(&net(b"made-up-b"), false), Ok(false));
    let auto: Vec<bool> = rows(&nets).iter().map(|row| row.auto).collect();
    assert_eq!(auto, [true, false]);
}

#[test]
fn forget_deletes_the_item_first_and_frees_the_id() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    for name in [b"made-up-a", b"made-up-b", b"made-up-c"] {
        nets.save(&net(name), PHRASE, &mut world).unwrap();
    }
    // A vault that refuses leaves the network, so that the user can forget it again.
    world.delete_ok = false;
    let before = state(&nets);
    assert_eq!(nets.forget(&net(b"made-up-b"), &mut world), Err(No::Unavailable));
    assert_eq!(state(&nets), before);
    world.delete_ok = true;
    assert_eq!(nets.forget(&net(b"made-up-b"), &mut world), Ok(1));
    assert_eq!(world.deletes, [2, 2]);
    assert_eq!(nets.id_of(&net(b"made-up-b")), Err(No::NotKnown));
    assert_eq!(nets.len(), 2);
    // Nothing is left for `saved` to delete, and the lowest free id is used again.
    assert!(!nets.saved(&mut world));
    assert_eq!(nets.save(&net(b"made-up-d"), PHRASE, &mut world), Ok(Saved { id: 1, kept: true }));
    let ids: Vec<u8> = rows(&nets).iter().map(|row| row.id).collect();
    assert_eq!(ids, [0, 2, 1]);
}

#[test]
fn an_open_network_has_no_item_and_is_never_joined_unasked() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    assert_eq!(nets.save(&open(b"made-up-a"), b"", &mut world), Ok(Saved { id: 0, kept: true }));
    let row = rows(&nets)[0].clone();
    assert_eq!((row.security, row.auto, row.kept, row.item), (OPEN, false, true, 0));
    assert_eq!(row.address[0] & 0b11, 0b10);
    assert_eq!(nets.set_auto(&open(b"made-up-a"), true), Err(No::Unsupported));
    assert_eq!(nets.set_auto(&open(b"made-up-a"), false), Ok(false));
    // Saving it again changes nothing.
    let before = state(&nets);
    assert_eq!(nets.save(&open(b"made-up-a"), b"", &mut world), Ok(Saved { id: 0, kept: true }));
    assert_eq!(state(&nets), before);
    // The same name behind a passphrase is another network.
    assert_eq!(nets.save(&net(b"made-up-a"), PHRASE, &mut world), Ok(Saved { id: 1, kept: true }));
    assert_eq!(rows(&nets)[0], row);
    assert_eq!(nets.forget(&open(b"made-up-a"), &mut world), Ok(0));
    assert_eq!((world.puts, world.deletes.len(), nets.len()), (1, 0, 1));
}

#[test]
fn a_network_whose_item_is_not_on_the_disk_is_listed_and_not_written() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    let empty = nets.to_blob();
    world.kept = false;
    assert_eq!(nets.save(&net(b"made-up-a"), PHRASE, &mut world), Ok(Saved { id: 0, kept: false }));
    let row = rows(&nets)[0].clone();
    assert_eq!((row.kept, row.item, row.auto), (false, 1, true));
    assert_eq!(nets.to_blob(), empty);
    assert!(Networks::from_blob(&nets.to_blob()).unwrap().is_empty());
    // Saved again into a vault that keeps: now it is written.
    world.kept = true;
    assert_eq!(nets.save(&net(b"made-up-a"), PHRASE, &mut world), Ok(Saved { id: 0, kept: true }));
    // The item it replaces is gone with this start: after the next one its number may be another
    // network's, so the disk does not hear of it.
    let mut back = Networks::from_blob(&nets.to_blob()).unwrap();
    assert_eq!((back.len(), back.owes_deletions(), nets.owes_deletions()), (1, false, true));
    assert!(!back.saved(&mut world) && world.deletes.is_empty());
    assert!(!nets.saved(&mut world), "the blob is the same without it");
    assert_eq!((&world.deletes[..], nets.owes_deletions()), (&[1][..], false));
}

/// Two networks, one of them saved twice: records, an address each, an item to delete.
fn busy() -> (Networks, Fake) {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    nets.save(&net(b"made-up-a"), PHRASE, &mut world).unwrap();
    nets.save(&net(b"made-up-a"), OTHER, &mut world).unwrap();
    nets.save(&open(b"made-up-b"), b"", &mut world).unwrap();
    (nets, world)
}

#[test]
fn test_reject_unsupported_security_or_name() {
    let (mut nets, mut world) = busy();
    for security in [0, SAE, 4, 0xff] {
        let which = Which { security, name: b"made-up-c" };
        refused(&mut nets, &mut world, which, PHRASE, No::Unsupported, 0);
    }
    // A name that shows nothing, and one longer than a name is.
    for name in [&b""[..], &[0; 8], &[b'n'; 33]] {
        refused(&mut nets, &mut world, net(name), PHRASE, No::Unsupported, 0);
        refused(&mut nets, &mut world, open(name), b"", No::Unsupported, 0);
    }
    assert_eq!(world.randoms, 2);
}

#[test]
fn test_reject_bad_passphrase() {
    let (mut nets, mut world) = busy();
    let bad: [&[u8]; 6] = [b"", b"1234567", &[b'a'; 65], b"1234567\n", &[b'g'; 64], &[0x80; 12]];
    for phrase in bad {
        // A network not known yet, and one that is: it keeps the secret it had.
        refused(&mut nets, &mut world, net(b"made-up-c"), phrase, No::BadPassphrase, 0);
        refused(&mut nets, &mut world, net(b"made-up-a"), phrase, No::BadPassphrase, 0);
    }
    // An open network has none.
    refused(&mut nets, &mut world, open(b"made-up-c"), PHRASE, No::BadPassphrase, 0);
    refused(&mut nets, &mut world, open(b"made-up-b"), PHRASE, No::BadPassphrase, 0);
    assert_eq!(world.randoms, 2);
}

#[test]
fn test_reject_more_networks_than_may_be_known() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    let name = |i: usize| format!("made-up-{i:02}").into_bytes();
    for i in 0..KNOWN_MAX {
        let saved = nets.save(&net(&name(i)), &hex(i), &mut world);
        assert_eq!(saved, Ok(Saved { id: i as u8, kept: true }));
    }
    assert!(rows(&nets).iter().all(|row| row.address[0] & 0b11 == 0b10));
    refused(&mut nets, &mut world, net(b"made-up-one-more"), PHRASE, No::Full, 0);
    refused(&mut nets, &mut world, open(b"made-up-one-more"), b"", No::Full, 0);
    // Full is known before the entropy service is asked.
    assert_eq!((nets.len(), world.randoms), (KNOWN_MAX, KNOWN_MAX));
    // A known one is still saved, and a forgotten one makes room: its id is the new one's.
    assert!(nets.save(&net(&name(7)), &hex(1), &mut world).is_ok());
    assert_eq!(nets.forget(&net(&name(5)), &mut world), Ok(5));
    let saved = nets.save(&net(b"made-up-one-more"), PHRASE, &mut world);
    assert_eq!(saved, Ok(Saved { id: 5, kept: true }));
    // 32 networks and an item to delete go to the disk and come back.
    let blob = nets.to_blob();
    let back = Networks::from_blob(&blob).unwrap();
    assert_eq!((back.to_blob(), rows(&back)), (blob, rows(&nets)));
}

#[test]
fn test_reject_no_entropy_for_an_address() {
    let (mut nets, mut world) = busy();
    world.entropy = false;
    refused(&mut nets, &mut world, net(b"made-up-c"), PHRASE, No::Unavailable, 0);
    refused(&mut nets, &mut world, open(b"made-up-c"), b"", No::Unavailable, 0);
    assert_eq!(world.randoms, 4);
}

#[test]
fn test_reject_vault_that_refuses_the_item() {
    let (mut nets, mut world) = busy();
    world.put_ok = false;
    refused(&mut nets, &mut world, net(b"made-up-c"), PHRASE, No::Unavailable, 1);
    refused(&mut nets, &mut world, net(b"made-up-a"), PHRASE, No::Unavailable, 1);
    assert_eq!(world.items.len(), 2);
}

#[test]
fn test_reject_item_zero_or_another_networks_item() {
    let (mut nets, mut world) = busy();
    nets.save(&net(b"made-up-c"), PHRASE, &mut world).unwrap();
    let taken = rows(&nets)[2].item;
    for answer in [0, taken] {
        world.answer = Some(answer);
        refused(&mut nets, &mut world, net(b"made-up-d"), PHRASE, No::Unavailable, 1);
        refused(&mut nets, &mut world, net(b"made-up-a"), PHRASE, No::Unavailable, 1);
    }
    // No item is named by two networks.
    let mut items: Vec<u32> = rows(&nets).iter().map(|row| row.item).filter(|i| *i != 0).collect();
    items.dedup();
    assert_eq!(items, [2, 3]);
}

#[test]
fn test_reject_more_items_to_delete_than_networks() {
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    for i in 0..=KNOWN_MAX {
        nets.save(&net(b"made-up-a"), &hex(i), &mut world).unwrap();
    }
    // 32 replaced items wait for the disk; one more is refused before the vault is asked.
    refused(&mut nets, &mut world, net(b"made-up-a"), PHRASE, No::Unavailable, 0);
    // A network with no item to replace is not in the way.
    assert!(nets.save(&net(b"made-up-b"), PHRASE, &mut world).is_ok());
    assert!(Networks::from_blob(&nets.to_blob()).is_some());
    assert!(nets.saved(&mut world));
    assert_eq!(world.deletes, (1..=KNOWN_MAX as u32).collect::<Vec<_>>());
    assert!(nets.save(&net(b"made-up-a"), PHRASE, &mut world).is_ok());
}

#[test]
fn test_reject_network_that_is_not_known() {
    let (mut nets, mut world) = busy();
    let before = state(&nets);
    // Another name, and the same name with another kind of security.
    for which in [net(b"made-up-c"), open(b"made-up-a"), net(b"made-up-b"), net(b"")] {
        assert_eq!(nets.id_of(&which), Err(No::NotKnown));
        assert_eq!(nets.set_auto(&which, true), Err(No::NotKnown));
        assert_eq!(nets.forget(&which, &mut world), Err(No::NotKnown));
    }
    assert_eq!(state(&nets), before);
    assert!(world.deletes.is_empty());
}

fn record(id: u8, security: u8, auto: u8, first: u8, item: u32, name: &[u8]) -> Vec<u8> {
    let mut out = vec![id, security, auto, first, 0x11, 0x22, 0x33, 0x44, 0x55];
    out.extend(item.to_le_bytes());
    out.push(name.len() as u8);
    out.extend(name);
    out
}

fn blob(records: &[Vec<u8>], retired: &[u32]) -> Vec<u8> {
    let mut out = b"NXN\x01".to_vec();
    out.push(records.len() as u8);
    records.iter().for_each(|record| out.extend(record));
    out.push(retired.len() as u8);
    retired.iter().for_each(|item| out.extend(item.to_le_bytes()));
    out
}

fn good() -> [Vec<u8>; 2] {
    [record(0, PASS, 1, 0x02, 7, b"made-up-a"), record(3, OPEN, 0, 0x06, 0, b"made-up-b")]
}

#[test]
fn the_blob_goes_to_the_disk_and_comes_back() {
    let (mut nets, mut world) = busy();
    nets.set_auto(&net(b"made-up-a"), false).unwrap();
    let bytes = nets.to_blob();
    let mut back = Networks::from_blob(&bytes).unwrap();
    assert_eq!((back.to_blob(), rows(&back)), (bytes, rows(&nets)));
    // The item to delete came back too.
    assert!(back.owes_deletions() && back.saved(&mut world) && !back.owes_deletions());
    assert_eq!(world.deletes, [1]);

    let bytes = blob(&good(), &[9, 10]);
    let nets = Networks::from_blob(&bytes).unwrap();
    assert_eq!(nets.to_blob(), bytes);
    assert_eq!(nets.id_of(&open(b"made-up-b")), Ok(3));
    assert!(Networks::from_blob(&Networks::new().to_blob()).unwrap().is_empty());
}

#[test]
fn test_reject_blob_cut_short_or_with_bytes_behind_it() {
    let bytes = blob(&good(), &[9, 10]);
    for len in 0..bytes.len() {
        assert!(Networks::from_blob(&bytes[..len]).is_none(), "cut at {len}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Networks::from_blob(&longer).is_none());
    for at in 0..4 {
        let mut other = bytes.clone();
        other[at] ^= 1;
        assert!(Networks::from_blob(&other).is_none(), "head byte {at}");
    }
}

#[test]
fn test_reject_blob_that_save_never_writes() {
    let with = |third: Vec<u8>, retired: &[u32]| {
        let [a, b] = good();
        Networks::from_blob(&blob(&[a, b, third], retired))
    };
    assert!(with(record(1, PASS, 0, 0x02, 8, b"made-up-c"), &[9]).is_some());
    let bad = [
        ("a duplicate id", record(0, PASS, 0, 0x02, 8, b"made-up-c")),
        ("a duplicate network", record(1, PASS, 0, 0x02, 8, b"made-up-a")),
        ("an item two networks name", record(1, PASS, 0, 0x02, 7, b"made-up-c")),
        ("a group address", record(1, PASS, 0, 0x03, 8, b"made-up-c")),
        ("an address that is another's", record(1, PASS, 0, 0x00, 8, b"made-up-c")),
        ("an item where none belongs", record(1, OPEN, 0, 0x02, 8, b"made-up-c")),
        ("no item where one belongs", record(1, PASS, 0, 0x02, 0, b"made-up-c")),
        ("an open network joined unasked", record(1, OPEN, 1, 0x02, 0, b"made-up-c")),
        ("no kind of security", record(1, 0, 0, 0x02, 8, b"made-up-c")),
        ("a kind of security nobody knows", record(1, 9, 0, 0x02, 8, b"made-up-c")),
        ("an auto that is no flag", record(1, PASS, 2, 0x02, 8, b"made-up-c")),
        ("an id beyond the last", record(KNOWN_MAX as u8, PASS, 0, 0x02, 8, b"made-up-c")),
        ("no name", record(1, PASS, 0, 0x02, 8, b"")),
        ("a name too long", record(1, PASS, 0, 0x02, 8, &[b'n'; 33])),
    ];
    for (what, third) in bad {
        assert!(with(third, &[9]).is_none(), "{what}");
    }
    // An item to delete is one no network names, and never none.
    assert!(with(record(1, PASS, 0, 0x02, 8, b"made-up-c"), &[7]).is_none());
    assert!(with(record(1, PASS, 0, 0x02, 8, b"made-up-c"), &[0]).is_none());
}

#[test]
fn test_reject_blob_with_a_count_above_32() {
    let many = |n: usize| -> Vec<Vec<u8>> {
        let one = |i| record((i % KNOWN_MAX) as u8, OPEN, 0, 0x02, 0, format!("n{i}").as_bytes());
        (0..n).map(one).collect()
    };
    let items = |n: u32| (1..=n).collect::<Vec<u32>>();
    assert!(Networks::from_blob(&blob(&many(KNOWN_MAX), &items(32))).is_some());
    assert!(Networks::from_blob(&blob(&many(KNOWN_MAX + 1), &[])).is_none());
    assert!(Networks::from_blob(&blob(&many(1), &items(33))).is_none());
    // A count that promises more than the bytes hold.
    let mut bytes = blob(&many(2), &[]);
    bytes[4] = 0xff;
    assert!(Networks::from_blob(&bytes).is_none());
}

#[test]
fn generated_bytes_never_panic_and_what_is_read_is_written_the_same() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let check = |bytes: &[u8]| {
        if let Some(nets) = Networks::from_blob(bytes) {
            assert_eq!(nets.to_blob(), bytes);
            assert!(nets.len() <= KNOWN_MAX);
        }
    };
    // Bytes of any kind, then bytes behind a head that is right.
    for round in 0..4000 {
        let len = usize::from(step(&mut state) % 96);
        let mut bytes = if round % 2 == 1 { b"NXN\x01\x01".to_vec() } else { Vec::new() };
        bytes.extend((0..len).map(|_| step(&mut state)));
        check(&bytes);
    }
    // A blob that is right with one byte changed, one byte gone, one byte more.
    let right = blob(&good(), &[9, 10]);
    for at in 0..right.len() {
        for _ in 0..16 {
            let mut bytes = right.clone();
            bytes[at] = step(&mut state);
            check(&bytes);
            bytes.insert(at, step(&mut state));
            check(&bytes);
        }
        let mut bytes = right.clone();
        bytes.remove(at);
        check(&bytes);
    }
}

/// The ways a `Debug` could show bytes.
fn shown(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let decimal: Vec<String> = bytes.iter().map(|byte| format!("{byte}")).collect();
    let upper = hex.join("").to_uppercase();
    vec![text, hex.join(""), hex.join(":"), hex.join(", "), upper, decimal.join(", ")]
}

#[test]
fn test_reject_secret_in_a_record_or_a_line() {
    const NAME: &[u8] = b"CANARY-NAME-made-up";
    const SECRET: &[u8] = b"CANARY-PHRASE made up 01";
    let key = *derive(SECRET, NAME).unwrap().expose();
    let (mut nets, mut world) = (Networks::new(), Fake::new());
    let first = nets.save(&net(NAME), PHRASE, &mut world);
    let second = nets.save(&net(NAME), SECRET, &mut world);
    world.put_ok = false;
    let third = nets.save(&net(NAME), SECRET, &mut world);
    let bad = nets.save(&net(NAME), &SECRET[..7], &mut world);
    // The canary is live: the vault got both, and nothing else did.
    let stored = &world.items[&2];
    assert!(stored.passphrase == SECRET && stored.key == key && stored.label == NAME);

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
    assert!(!holds(&bytes, SECRET) && !holds(&bytes, &SECRET[..8]) && !holds(&bytes, &key));
    assert!(!holds(&bytes, &key[..8]) && !holds(&bytes, &key[24..]));

    let item = Item { id: 2, kept: true };
    let no = [No::NotKnown, No::BadPassphrase, No::Unsupported, No::Full, No::Unavailable];
    let lines = format!("{nets:?} {first:?} {second:?} {third:?} {bad:?} {item:?} {no:?}");
    assert!(lines.contains("Name(len=19)") && lines.contains("BadPassphrase"));
    for secret in [SECRET, &key, NAME, &address] {
        for text in shown(secret) {
            assert!(!lines.contains(&text), "a line shows {} bytes of a canary", secret.len());
        }
        // Not a part of it either.
        for text in shown(&secret[..6]) {
            assert!(!lines.contains(&text));
        }
    }
}
