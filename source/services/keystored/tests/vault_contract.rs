// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Contract tests of the vault's core (RFC-0138 part 1) over a memory shelf and a
//!   scripted host: who gets a use part, who deletes, what a changed record does, ids, bounds
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file is the coverage; all values are synthetic

use std::collections::BTreeMap;

use keystored::vault::record;
use keystored::vault::seal::KEY_LABEL;
use keystored::vault::{
    is_vault_label, Counters, Host, Kept, PutRequest, Shelf, ShelfError, Stored, UsePart, Vault,
    VaultError, CAP_STORE, CAP_USE, MAX_ITEMS, MAX_ITEMS_PER_OWNER,
};
use nexus_wire::vault::{self as wire, Readers};

const SETTINGS: u64 = 0x51;
const WIFI: u64 = 0x71;
const SIM: u64 = 0x72;
const OTHER: u64 = 0x99;

const USE: &[u8] = b"CANARY-USE-0123456789abcdef-part";
const REVEAL: &[u8] = b"CANARY-REVEAL passphrase as typed";
const LABEL: &[u8] = b"CANARY-LABEL";
const USER: &[u8] = b"CANARY-USER";

struct TestHost {
    entropy: bool,
    /// `Some(b)`: "succeeds" and fills every byte with `b` (a source that is stuck).
    stuck: Option<u8>,
    state: u64,
    signature: Option<[u8; 64]>,
    allowed: Vec<(u64, &'static str)>,
    signed: Vec<Vec<u8>>,
}

impl TestHost {
    fn new() -> Self {
        Self {
            entropy: true,
            stuck: None,
            state: 0x9E37_79B9_7F4A_7C15,
            signature: Some([0x42; 64]),
            allowed: vec![(SETTINGS, CAP_STORE), (WIFI, CAP_USE), (SIM, CAP_USE), (OTHER, CAP_USE)],
            signed: Vec::new(),
        }
    }
}

impl Host for TestHost {
    fn random(&mut self, out: &mut [u8]) -> bool {
        if !self.entropy {
            return false;
        }
        for byte in out.iter_mut() {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            *byte = self.stuck.unwrap_or(self.state as u8);
        }
        true
    }

    fn device_signature(&mut self, label: &[u8]) -> Option<[u8; 64]> {
        self.signed.push(label.to_vec());
        self.signature
    }

    fn allows(&mut self, sender: u64, cap: &str) -> bool {
        self.allowed.iter().any(|(s, c)| *s == sender && *c == cap)
    }
}

struct MemShelf {
    records: BTreeMap<u32, Vec<u8>>,
    next: u32,
    kept: Kept,
    counter_kept: Kept,
    /// The record write fails (the cut between the counter and the record).
    cut: bool,
    broken: bool,
    reads: usize,
    writes: usize,
}

impl MemShelf {
    fn new() -> Self {
        Self {
            records: BTreeMap::new(),
            next: 0,
            kept: Kept::Disk,
            counter_kept: Kept::Disk,
            cut: false,
            broken: false,
            reads: 0,
            writes: 0,
        }
    }

    fn up(&self) -> Result<(), ShelfError> {
        if self.broken {
            Err(ShelfError)
        } else {
            Ok(())
        }
    }
}

impl Shelf for MemShelf {
    fn read(&mut self, id: u32) -> Result<Option<Vec<u8>>, ShelfError> {
        self.up()?;
        self.reads += 1;
        Ok(self.records.get(&id).cloned())
    }
    fn write(&mut self, id: u32, record: &[u8]) -> Result<Kept, ShelfError> {
        self.up()?;
        if self.cut {
            return Err(ShelfError);
        }
        self.writes += 1;
        self.records.insert(id, record.to_vec());
        Ok(self.kept)
    }
    fn remove(&mut self, id: u32) -> Result<(), ShelfError> {
        self.up()?;
        self.writes += 1;
        self.records.remove(&id);
        Ok(())
    }
    fn ids(&mut self) -> Result<Vec<u32>, ShelfError> {
        self.up()?;
        Ok(self.records.keys().copied().collect())
    }
    fn next(&mut self) -> Result<u32, ShelfError> {
        self.up()?;
        Ok(self.next)
    }
    fn set_next(&mut self, next: u32) -> Result<Kept, ShelfError> {
        self.up()?;
        self.writes += 1;
        self.next = next;
        Ok(self.counter_kept)
    }
}

fn request() -> PutRequest<'static> {
    let readers = Readers::new(&[WIFI, SIM]).unwrap();
    PutRequest { kind: 1, readers, label: LABEL, use_part: USE, reveal: REVEAL }
}

fn refusal<T>(result: Result<T, VaultError>) -> VaultError {
    match result {
        Ok(_) => panic!("must be refused"),
        Err(err) => err,
    }
}

fn opened(result: Result<UsePart, VaultError>) -> UsePart {
    match result {
        Ok(part) => part,
        Err(err) => panic!("must open: {err:?}"),
    }
}

/// A vault, a host and a shelf with one item of SETTINGS for WIFI and SIM under id 1.
fn with_item() -> (Vault, TestHost, MemShelf, u32) {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    let stored = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap();
    (vault, host, shelf, stored.id)
}

#[test]
fn an_item_is_put_and_its_use_part_goes_to_a_named_reader() {
    let (mut vault, mut host, mut shelf, id) = with_item();
    assert_eq!(id, 1);
    for reader in [WIFI, SIM] {
        let part = opened(vault.use_part(&mut host, &mut shelf, reader, id));
        assert_eq!((part.kind(), part.bytes()), (1, USE));
    }
    assert_eq!(vault.counters(), Counters { used: 2, refused: 0, unreadable: 0 });
    // The record on the shelf carries no byte run of either part.
    let bytes = &shelf.records[&id];
    assert!(bytes.len() <= record::MAX_RECORD_LEN);
    // (The label and the user's name are in the clear header and share the canaries' prefix.)
    for secret in [&USE[7..], &REVEAL[7..]] {
        assert!(!bytes.windows(8).any(|w| secret.windows(8).any(|s| s == w)));
    }
    // The owner got nothing by storing: it is not a reader.
    host.allowed.push((SETTINGS, CAP_USE));
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, SETTINGS, id)), VaultError::Deny);
}

#[test]
fn test_reject_item_use_from_a_sender_the_item_does_not_name() {
    let (mut vault, mut host, mut shelf, id) = with_item();
    let signed = host.signed.len();
    // OTHER holds `vault.use`; the item names WIFI and SIM.
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, OTHER, id)), VaultError::Deny);
    assert_eq!(host.signed.len(), signed, "refused before the key was derived");
    assert_eq!(vault.counters().refused, 1);
    // An item without readers goes to nobody.
    let nobody = PutRequest { readers: Readers::NONE, ..request() };
    let stored = vault.put(&mut host, &mut shelf, SETTINGS, USER, &nobody).unwrap();
    for sender in [WIFI, SIM, OTHER, SETTINGS] {
        let got = vault.use_part(&mut host, &mut shelf, sender, stored.id);
        assert_eq!(refusal(got), VaultError::Deny);
    }
}

#[test]
fn test_reject_item_use_without_the_capability() {
    let (mut vault, mut host, mut shelf, id) = with_item();
    host.allowed.retain(|(sender, _)| *sender != WIFI);
    let (reads, signed) = (shelf.reads, host.signed.len());
    // Named by the item, not allowed by policyd.
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)), VaultError::Deny);
    // An id that does not exist: DENY to it, NOT_FOUND to a sender policyd allows.
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, 77)), VaultError::Deny);
    assert_eq!((shelf.reads, host.signed.len()), (reads, signed), "refused before the shelf");
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, SIM, 77)), VaultError::NotFound);
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, OTHER, 77)), VaultError::NotFound);
    // `vault.store` is not `vault.use`.
    host.allowed.push((WIFI, CAP_STORE));
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)), VaultError::Deny);
    assert_eq!(vault.counters().refused, 3);
}

#[test]
fn test_reject_item_use_from_an_unattributed_sender() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    // Even an item that names 0 and a policy that allows 0 give nothing to sender 0.
    host.allowed.extend([(0, CAP_USE), (0, CAP_STORE)]);
    let names_zero = PutRequest { readers: Readers::new(&[0, WIFI]).unwrap(), ..request() };
    let stored = vault.put(&mut host, &mut shelf, SETTINGS, USER, &names_zero).unwrap();
    let reads = shelf.reads;
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, 0, stored.id)), VaultError::Deny);
    assert_eq!(shelf.reads, reads);
    assert_eq!(refusal(vault.put(&mut host, &mut shelf, 0, USER, &request())), VaultError::Deny);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, 0, stored.id)), VaultError::Deny);
    assert_eq!(shelf.records.len(), 1);
}

#[test]
fn test_reject_item_del_from_another_owner() {
    let (mut vault, mut host, mut shelf, id) = with_item();
    host.allowed.push((OTHER, CAP_STORE));
    // Another service that may store, a reader, and a reader that may store: none is the owner.
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, OTHER, id)), VaultError::Deny);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, WIFI, id)), VaultError::Deny);
    host.allowed.push((WIFI, CAP_STORE));
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, WIFI, id)), VaultError::Deny);
    assert!(shelf.records.contains_key(&id));
    // A missing id: NOT_FOUND to who may store, DENY to who may not.
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, OTHER, 77)), VaultError::NotFound);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, SIM, 77)), VaultError::Deny);
    // The owner deletes, and the item is gone for its readers.
    vault.delete(&mut host, &mut shelf, SETTINGS, id).unwrap();
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)), VaultError::NotFound);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, SETTINGS, id)), VaultError::NotFound);
    // The owner without the capability (policy withdrawn) deletes nothing.
    let again = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap();
    host.allowed.retain(|(sender, _)| *sender != SETTINGS);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, SETTINGS, again.id)), VaultError::Deny);
}

#[test]
fn test_reject_a_part_spliced_onto_another_item() {
    let (mut vault, mut host, mut shelf, a) = with_item();
    // Same owner, kind, readers, label and user: only the id and the nonces differ.
    let short_reveal = PutRequest { reveal: b"CANARY-REVEAL short", ..request() };
    let b = vault.put(&mut host, &mut shelf, SETTINGS, USER, &short_reveal).unwrap().id;
    let (rec_a, rec_b) = (shelf.records[&a].clone(), shelf.records[&b].clone());
    let (Some(da), Some(db)) = (record::decode(&rec_a), record::decode(&rec_b)) else {
        panic!("both decode")
    };

    // The whole record of A under B's id.
    shelf.records.insert(b, rec_a.clone());
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, b)), VaultError::NotFound);
    // A's use part inside B's record.
    shelf.records.insert(b, [db.header_bytes, da.use_bytes, db.reveal_bytes].concat());
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, b)), VaultError::NotFound);
    // B's own use part beside A's reveal part: the use part is bound to its record.
    shelf.records.insert(b, [db.header_bytes, db.use_bytes, da.reveal_bytes].concat());
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, b)), VaultError::NotFound);
    // use <-> reveal of the same item: the reveal part does not open as the use part.
    assert!(db.reveal.is_some_and(|p| p.ciphertext.len() <= wire::MAX_USE_LEN));
    shelf.records.insert(b, [db.header_bytes, db.reveal_bytes, db.use_bytes].concat());
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, b)), VaultError::NotFound);
    // ... and not with the use part dropped either.
    shelf.records.insert(b, [db.header_bytes, db.reveal_bytes, &[0u8][..]].concat());
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, b)), VaultError::NotFound);
    // Put back, B opens again: the refusals above were the splices.
    shelf.records.insert(b, rec_b.clone());
    assert_eq!(opened(vault.use_part(&mut host, &mut shelf, WIFI, b)).bytes(), USE);
    assert_eq!(vault.counters().unreadable, 5);
}

#[test]
fn test_reject_a_record_with_a_flipped_byte() {
    for req in [request(), PutRequest { reveal: &[], ..request() }] {
        let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
        let id = vault.put(&mut host, &mut shelf, SETTINGS, USER, &req).unwrap().id;
        let good = shelf.records[&id].clone();
        // Every byte: header (version, kind, owner, user, readers, label), both parts.
        for at in 0..good.len() {
            for delta in [0x01u8, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[at] ^= delta;
                shelf.records.insert(id, bad);
                for reader in [WIFI, SIM] {
                    let err = refusal(vault.use_part(&mut host, &mut shelf, reader, id));
                    assert!(
                        matches!(err, VaultError::NotFound | VaultError::Deny),
                        "byte {at} xor {delta:#04x}"
                    );
                }
            }
        }
        // A shorter record, at every length.
        for cut in 0..good.len() {
            shelf.records.insert(id, good[..cut].to_vec());
            let err = refusal(vault.use_part(&mut host, &mut shelf, WIFI, id));
            assert_eq!(err, VaultError::NotFound, "cut to {cut}");
        }
        // A reader swapped in on the disk gets DENY's opposite only up to the seal: the header
        // is under it, so the part stays shut.
        let Some(at) = good.windows(8).position(|w| w == SIM.to_le_bytes()) else {
            panic!("the reader id is in the clear header")
        };
        let mut swapped = good.clone();
        swapped[at..at + 8].copy_from_slice(&OTHER.to_le_bytes());
        shelf.records.insert(id, swapped);
        assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, OTHER, id)), VaultError::NotFound);
        shelf.records.insert(id, good);
        assert_eq!(opened(vault.use_part(&mut host, &mut shelf, WIFI, id)).bytes(), USE);
    }
}

#[test]
fn test_reject_put_without_entropy() {
    let (mut vault, mut shelf) = (Vault::new(), MemShelf::new());
    let unavailable = |vault: &mut Vault, host: &mut TestHost, shelf: &mut MemShelf| {
        let err = refusal(vault.put(host, shelf, SETTINGS, USER, &request()));
        assert_eq!(err, VaultError::Unavailable);
        assert_eq!((shelf.writes, shelf.next, shelf.records.len()), (0, 0, 0), "nothing written");
    };
    // No entropy.
    let mut host = TestHost { entropy: false, ..TestHost::new() };
    unavailable(&mut vault, &mut host, &mut shelf);
    // A source that says yes and fills nothing.
    let mut host = TestHost { stuck: Some(0), ..TestHost::new() };
    unavailable(&mut vault, &mut host, &mut shelf);
    // A source that repeats itself: two parts would share a nonce under one key.
    let mut host = TestHost { stuck: Some(0x5A), ..TestHost::new() };
    unavailable(&mut vault, &mut host, &mut shelf);
    // No device key.
    let mut host = TestHost { signature: None, ..TestHost::new() };
    unavailable(&mut vault, &mut host, &mut shelf);
    // A shelf that fails.
    shelf.broken = true;
    let mut host = TestHost::new();
    unavailable(&mut vault, &mut host, &mut shelf);
    assert_eq!(refusal(vault.use_part(&mut host, &mut shelf, WIFI, 1)), VaultError::Unavailable);
    assert_eq!(refusal(vault.delete(&mut host, &mut shelf, SETTINGS, 1)), VaultError::Unavailable);
    shelf.broken = false;
    // Two puts of the same request never share a nonce: the records differ in both parts.
    let a = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap().id;
    let b = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap().id;
    let (ra, rb) = (&shelf.records[&a], &shelf.records[&b]);
    let (Some(da), Some(db)) = (record::decode(ra), record::decode(rb)) else { panic!("decode") };
    let nonces = [da.use_part, da.reveal, db.use_part, db.reveal].map(|p| p.map(|p| *p.nonce));
    for (i, nonce) in nonces.iter().enumerate() {
        assert!(nonce.is_some() && !nonces[..i].contains(nonce), "nonce {i} is fresh");
    }
}

#[test]
fn test_reject_the_257th_item() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    let owners: Vec<u64> =
        (0..(MAX_ITEMS / MAX_ITEMS_PER_OWNER) as u64).map(|i| 0x100 + i).collect();
    let small = PutRequest { reveal: &[], ..request() };
    for owner in &owners {
        host.allowed.push((*owner, CAP_STORE));
        for _ in 0..MAX_ITEMS_PER_OWNER {
            vault.put(&mut host, &mut shelf, *owner, USER, &small).unwrap();
        }
        // The 65th of one owner.
        let writes = shelf.writes;
        assert_eq!(
            refusal(vault.put(&mut host, &mut shelf, *owner, USER, &small)),
            VaultError::Full
        );
        assert_eq!(shelf.writes, writes, "nothing written");
    }
    assert_eq!(shelf.records.len(), MAX_ITEMS);
    // The 257th, from an owner that has none.
    let (writes, next) = (shelf.writes, shelf.next);
    assert_eq!(refusal(vault.put(&mut host, &mut shelf, SETTINGS, USER, &small)), VaultError::Full);
    assert_eq!((shelf.writes, shelf.next), (writes, next), "nothing written");
    // A delete makes room for that owner again, under a new id.
    vault.delete(&mut host, &mut shelf, owners[0], 1).unwrap();
    let stored = vault.put(&mut host, &mut shelf, owners[0], USER, &small).unwrap();
    assert_eq!(stored.id, MAX_ITEMS as u32 + 1);
    assert_eq!(wire::STATUS_FULL, VaultError::Full.status());
}

#[test]
fn an_id_is_never_given_twice() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    let mut put = |shelf: &mut MemShelf| vault.put(&mut host, shelf, SETTINGS, USER, &request());
    let ids: Vec<u32> = (0..3).map(|_| put(&mut shelf).unwrap().id).collect();
    assert_eq!(ids, [1, 2, 3]);
    // After a delete of the newest: its id stays used.
    shelf.records.remove(&3);
    assert_eq!(put(&mut shelf).unwrap().id, 4);
    // A cut between the two writes: the counter is on the shelf, the record is not.
    shelf.cut = true;
    assert_eq!(refusal(put(&mut shelf)), VaultError::Unavailable);
    assert!(!shelf.records.contains_key(&5));
    shelf.cut = false;
    assert_eq!(put(&mut shelf).unwrap().id, 6);
    // A counter that was lost (never written): the shelf's ids still stand.
    shelf.next = 0;
    assert_eq!(put(&mut shelf).unwrap().id, 7);
    // A counter behind the shelf, and a shelf behind the counter.
    shelf.next = 2;
    assert_eq!(put(&mut shelf).unwrap().id, 8);
    shelf.next = 100;
    assert_eq!(put(&mut shelf).unwrap().id, 100);
    // The ids end: the last one is given once, then FULL, with nothing written.
    shelf.next = u32::MAX - 1;
    assert_eq!(put(&mut shelf).unwrap().id, u32::MAX - 1);
    let writes = shelf.writes;
    assert_eq!(refusal(put(&mut shelf)), VaultError::Full);
    shelf.next = 0;
    assert_eq!(refusal(put(&mut shelf)), VaultError::Full);
    assert_eq!(shelf.writes, writes);
}

#[test]
fn an_item_survives_a_reopen() {
    let (_, _, mut shelf, id) = with_item();
    // A new start: a new vault and host, the same shelf and device key.
    let (mut vault, mut host) = (Vault::new(), TestHost::new());
    host.state = 7;
    assert_eq!(opened(vault.use_part(&mut host, &mut shelf, WIFI, id)).bytes(), USE);
    assert_eq!(vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap().id, id + 1);
    // Another device key: the item is absent, and counted.
    let mut other = TestHost { signature: Some([0x43; 64]), ..TestHost::new() };
    assert_eq!(refusal(vault.use_part(&mut other, &mut shelf, WIFI, id)), VaultError::NotFound);
    assert_eq!(vault.counters().unreadable, 1);
    // No device key (yet): unavailable, not absent.
    let mut none = TestHost { signature: None, ..TestHost::new() };
    assert_eq!(refusal(vault.use_part(&mut none, &mut shelf, WIFI, id)), VaultError::Unavailable);
}

#[test]
fn persisted_is_false_on_a_shelf_without_a_disk() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    let stored = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap();
    assert_eq!((stored, stored.persisted()), (Stored { id: 1, kept: Kept::Disk }, true));
    shelf.kept = Kept::ThisStart;
    shelf.counter_kept = Kept::ThisStart;
    let stored = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap();
    assert_eq!((stored.kept, stored.persisted()), (Kept::ThisStart, false));
    // The item is there for this start.
    assert_eq!(opened(vault.use_part(&mut host, &mut shelf, WIFI, stored.id)).bytes(), USE);
    // One of the two writes in memory is not persisted either.
    shelf.kept = Kept::Disk;
    assert!(!vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap().persisted());
    (shelf.kept, shelf.counter_kept) = (Kept::ThisStart, Kept::Disk);
    assert!(!vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()).unwrap().persisted());
    assert_eq!(wire::encode_put_value(stored.id, stored.persisted()), [2, 0, 0, 0, 0]);
}

#[test]
fn test_reject_put_that_is_not_an_item() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    let mut put = |host: &mut TestHost, sender: u64, user: &[u8], req: &PutRequest<'_>| {
        let err = refusal(vault.put(host, &mut shelf, sender, user, req));
        assert_eq!(shelf.writes, 0);
        err
    };
    let long = [7u8; wire::MAX_REVEAL_LEN + 1];
    let neither = PutRequest { use_part: &[], reveal: &[], ..request() };
    for req in [PutRequest { kind: 0, ..request() }, PutRequest { label: &[], ..request() }] {
        assert_eq!(put(&mut host, SETTINGS, USER, &req), VaultError::Malformed);
    }
    assert_eq!(put(&mut host, SETTINGS, USER, &neither), VaultError::Malformed);
    for req in [
        PutRequest { label: &long[..wire::MAX_LABEL_LEN + 1], ..request() },
        PutRequest { use_part: &long[..wire::MAX_USE_LEN + 1], ..request() },
        PutRequest { reveal: &long, ..request() },
    ] {
        assert_eq!(put(&mut host, SETTINGS, USER, &req), VaultError::TooLarge);
    }
    // The session's user is the caller's to bound, not the sender's.
    let user = [b'u'; record::MAX_OWNER_USER_LEN + 1];
    assert_eq!(put(&mut host, SETTINGS, &user, &request()), VaultError::Unavailable);
    // A reader, and a service policyd does not know: no put, whatever the request is.
    assert_eq!(put(&mut host, WIFI, USER, &request()), VaultError::Deny);
    assert_eq!(put(&mut host, 0xDEAD, USER, &neither), VaultError::Deny);
}

#[test]
fn the_reveal_part_leaves_by_no_function() {
    let (mut vault, mut host, mut shelf) = (Vault::new(), TestHost::new(), MemShelf::new());
    // An item with a reveal part only: its readers get NOT_FOUND, not the reveal part.
    let only_reveal = PutRequest { use_part: &[], ..request() };
    let id = vault.put(&mut host, &mut shelf, SETTINGS, b"", &only_reveal).unwrap().id;
    for reader in [WIFI, SIM] {
        let err = refusal(vault.use_part(&mut host, &mut shelf, reader, id));
        assert_eq!(err, VaultError::NotFound);
    }
    assert_eq!(vault.counters(), Counters { used: 0, refused: 0, unreadable: 0 });
    // The op that will reveal is reserved: the dispatch answers it UNSUPPORTED.
    assert!(wire::is_reserved_op(wire::OP_ITEM_REVEAL));
}

#[test]
fn the_vaults_label_is_one_the_sign_op_refuses() {
    let (_, host, _, _) = with_item();
    // The only thing the vault ever asks the device key to sign is its own label.
    assert!(!host.signed.is_empty() && host.signed.iter().all(|label| label == KEY_LABEL));
    assert!(is_vault_label(KEY_LABEL));
    assert!(is_vault_label(b"keystored.vault."));
    assert!(is_vault_label(b"keystored.vault.v2.user"));
    let near: [&[u8]; 4] = [b"", b"keystored.vault", b"statefs.envelope.v1", b" keystored.vault."];
    for other in near {
        assert!(!is_vault_label(other));
    }
}

#[test]
fn no_error_or_debug_output_carries_a_secret() {
    let (mut vault, mut host, mut shelf, id) = with_item();
    let mut out: Vec<String> = Vec::new();
    let mut say = |text: String| out.push(text);
    // Every refusal of the three ops, through `Debug` and through its status.
    host.allowed.push((OTHER, CAP_STORE));
    let no_kind = PutRequest { kind: 0, ..request() };
    let long_label = PutRequest { label: &[b'C'; 65], ..request() };
    let mut errors = vec![
        refusal(vault.use_part(&mut host, &mut shelf, OTHER, id)),
        refusal(vault.use_part(&mut host, &mut shelf, 0, id)),
        refusal(vault.use_part(&mut host, &mut shelf, WIFI, 77)),
        refusal(vault.delete(&mut host, &mut shelf, OTHER, id)),
        refusal(vault.put(&mut host, &mut shelf, WIFI, USER, &request())),
        refusal(vault.put(&mut host, &mut shelf, SETTINGS, USER, &no_kind)),
        refusal(vault.put(&mut host, &mut shelf, SETTINGS, USER, &long_label)),
    ];
    let good = shelf.records[&id].clone();
    let mut bad = good.clone();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    shelf.records.insert(id, bad);
    errors.push(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)));
    shelf.records.insert(id, good[..40].to_vec());
    errors.push(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)));
    errors.push(refusal(vault.delete(&mut host, &mut shelf, SETTINGS, id)));
    shelf.records.insert(id, good);
    host.entropy = false;
    errors.push(refusal(vault.put(&mut host, &mut shelf, SETTINGS, USER, &request())));
    host.entropy = true;
    shelf.cut = true;
    errors.push(refusal(vault.put(&mut host, &mut shelf, SETTINGS, USER, &request())));
    shelf.cut = false;
    shelf.broken = true;
    errors.push(refusal(vault.use_part(&mut host, &mut shelf, WIFI, id)));
    say(format!("{:?} {:?}", shelf.read(id).err(), VaultError::from(ShelfError)));
    shelf.broken = false;
    for _ in 0..MAX_ITEMS_PER_OWNER {
        if let Err(err) = vault.put(&mut host, &mut shelf, SETTINGS, USER, &request()) {
            errors.push(err);
        }
    }
    let classes: std::collections::BTreeSet<u8> = errors.iter().map(|e| e.status()).collect();
    assert_eq!(classes.len(), 6, "every class of refusal was met");
    for err in &errors {
        say(format!("{err:?} {:#?} status={}", err, err.status()));
    }
    let stored = vault.put(&mut host, &mut shelf, OTHER, USER, &request()).unwrap();
    say(format!("{stored:?} {:?} {:#?}", stored.kept, vault.counters()));
    let text = out.join("\n");
    for needle in ["CANARY", "canary", "43414e415259", "67, 65, 78, 65, 82, 89", "[67"] {
        assert!(!text.contains(needle), "output carries {needle}");
    }
    // The types that hold a secret have no `Debug` at all: `PutRequest`, `UsePart`, the record
    // view, the key and an opened part. That is a compile-time fact; this is its witness for
    // the answer type the OS half holds longest.
    let part = opened(vault.use_part(&mut host, &mut shelf, WIFI, id));
    assert_eq!(part.bytes(), USE);
}
