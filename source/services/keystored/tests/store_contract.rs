// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Contract tests of keystored's store without a memory fallback (RFC-0139 D12): an
//!   error of the state store is never an absence, and a device key is made only when the
//!   store said that it holds none
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file is the coverage; the seeds are synthetic

use std::collections::BTreeMap;

use keystored::store::{status_from_statefs_error, Backend, Key, KeyStore, NoKey};
use nexus_wire::vault::{STATUS_DAMAGED, STATUS_NOT_FOUND, STATUS_OK, STATUS_UNAVAILABLE};
use statefs::StatefsError;
use zeroize::Zeroizing;

const SENDER: u64 = 0x51;
const SEED_ON_DISK: [u8; 32] = [0xD1; 32];
const SEED_FROM_ENTROPY: [u8; 32] = [0xE7; 32];

/// What the fake disk did, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Did {
    StoredKey,
    Checkpoint,
}

/// A state store that answers, or fails every read with one error.
#[derive(Default)]
struct Disk {
    values: BTreeMap<(u64, Vec<u8>), Vec<u8>>,
    seed: Option<[u8; 32]>,
    /// Every read and write fails with this.
    fails: Option<StatefsError>,
    /// The checkpoint alone fails with this.
    checkpoint_fails: Option<StatefsError>,
    /// It says "no device key" although one was stored.
    hides_seed: bool,
    did: Vec<Did>,
}

impl Disk {
    fn answers(&self) -> Result<(), StatefsError> {
        self.fails.map_or(Ok(()), Err)
    }
}

/// The store keeps the backend; the test keeps looking at it.
impl Backend for &mut Disk {
    fn get(&mut self, sender: u64, key: &[u8]) -> Result<Option<Vec<u8>>, StatefsError> {
        self.answers()?;
        Ok(self.values.get(&(sender, key.to_vec())).cloned())
    }

    fn put(&mut self, sender: u64, key: &[u8], value: &[u8]) -> Result<(), StatefsError> {
        self.answers()?;
        self.values.insert((sender, key.to_vec()), value.to_vec());
        Ok(())
    }

    fn delete(&mut self, sender: u64, key: &[u8]) -> Result<bool, StatefsError> {
        self.answers()?;
        Ok(self.values.remove(&(sender, key.to_vec())).is_some())
    }

    fn load_device_key(&mut self) -> Result<Option<[u8; 32]>, StatefsError> {
        self.answers()?;
        Ok(self.seed.filter(|_| !self.hides_seed))
    }

    fn store_device_key(&mut self, seed: &[u8; 32]) -> Result<(), StatefsError> {
        self.answers()?;
        self.seed = Some(*seed);
        self.did.push(Did::StoredKey);
        Ok(())
    }

    fn checkpoint(&mut self) -> Result<(), StatefsError> {
        self.answers()?;
        if let Some(err) = self.checkpoint_fails {
            return Err(err);
        }
        self.did.push(Did::Checkpoint);
        Ok(())
    }
}

/// An entropy source that counts how often it was asked.
fn entropy(asked: &mut u32) -> impl FnOnce(usize) -> Option<Zeroizing<Vec<u8>>> + '_ {
    move |len| {
        *asked += 1;
        Some(Zeroizing::new(SEED_FROM_ENTROPY[..len].to_vec()))
    }
}

/// Every error a state store can answer a read with, except "there is none".
const ERRORS: [StatefsError; 9] = [
    StatefsError::AccessDenied,
    StatefsError::Unavailable,
    StatefsError::Damaged,
    StatefsError::IoError,
    StatefsError::Corrupted,
    StatefsError::IntegrityViolation,
    StatefsError::RollbackDetected,
    StatefsError::Busy,
    StatefsError::ReplayLimitExceeded,
];

#[test]
fn a_store_that_answers_keeps_values_and_one_device_key() {
    let mut disk = Disk::default();
    let (mut store, failed) = KeyStore::open(Some(&mut disk));
    assert_eq!((failed, store.device_key_bytes()), (None, None));
    assert_eq!(store.get(SENDER, b"k"), Ok(None));
    assert_eq!(store.put(SENDER, b"k", b"synthetic"), Ok(()));
    assert_eq!(store.get(SENDER, b"k"), Ok(Some(b"synthetic".to_vec())));
    assert_eq!(store.get(SENDER + 1, b"k"), Ok(None), "another sender's scope");
    assert_eq!((store.delete(SENDER, b"k"), store.delete(SENDER, b"k")), (Ok(true), Ok(false)));

    // The store said "none": a key is made, stored, and put into both regions — in that order.
    let mut asked = 0;
    let made = store.ensure_device_key(entropy(&mut asked));
    assert_eq!(made, Ok((Key::Made, SEED_FROM_ENTROPY)));
    assert_eq!(store.device_key_bytes(), Some(SEED_FROM_ENTROPY));
    let held = store.ensure_device_key(entropy(&mut asked));
    assert_eq!((held, asked), (Ok((Key::Held, SEED_FROM_ENTROPY)), 1));
    assert_eq!(disk.seed, Some(SEED_FROM_ENTROPY));
    assert_eq!(disk.did, [Did::StoredKey, Did::Checkpoint]);

    // The next start finds it.
    let (mut store, failed) = KeyStore::open(Some(&mut disk));
    assert_eq!((failed, store.device_key_bytes()), (None, Some(SEED_FROM_ENTROPY)));
    assert_eq!(store.ensure_device_key(|_| None), Ok((Key::Held, SEED_FROM_ENTROPY)));
}

/// RFC-0139 test 37a. The old store read a refusal as "this disk is empty", moved into memory
/// and answered NOT_FOUND from there.
#[test]
fn test_reject_access_denied_is_not_an_empty_store() {
    let mut disk = Disk { seed: Some(SEED_ON_DISK), ..Disk::default() };
    disk.values.insert((SENDER, b"k".to_vec()), b"synthetic".to_vec());
    disk.fails = Some(StatefsError::AccessDenied);
    let (mut store, failed) = KeyStore::open(Some(&mut disk));
    assert_eq!(failed, Some(StatefsError::AccessDenied));
    assert_eq!(store.device_key_bytes(), None);

    // Not "no value", not "stored", not "nothing to delete".
    assert_eq!(store.get(SENDER, b"k"), Err(StatefsError::AccessDenied));
    assert_eq!(store.put(SENDER, b"k", b"other"), Err(StatefsError::AccessDenied));
    assert_eq!(store.delete(SENDER, b"k"), Err(StatefsError::AccessDenied));
    assert_eq!(store.reload_device_key(), Err(StatefsError::AccessDenied));
    let status = status_from_statefs_error(StatefsError::AccessDenied);
    assert!(status != STATUS_NOT_FOUND && status != STATUS_OK);

    let mut asked = 0;
    let key = store.ensure_device_key(entropy(&mut asked));
    assert_eq!((key, asked), (Err(NoKey::Store(StatefsError::AccessDenied)), 0));
    // The disk holds what it held, and the same store reads it once it is let in.
    assert!(disk.did.is_empty());
    assert_eq!(disk.values[&(SENDER, b"k".to_vec())], b"synthetic");
    disk.fails = None;
    let (mut store, _) = KeyStore::open(Some(&mut disk));
    assert_eq!(store.get(SENDER, b"k"), Ok(Some(b"synthetic".to_vec())));
    assert_eq!(store.ensure_device_key(|_| None), Ok((Key::Held, SEED_ON_DISK)));
}

/// RFC-0139 test 37b.
#[test]
fn test_reject_unavailable_store_is_not_absence() {
    // No state store at all: there is no memory to fall back to.
    let (mut store, failed) = KeyStore::<&mut Disk>::open(None);
    assert_eq!(failed, Some(StatefsError::Unavailable));
    assert_eq!(store.get(SENDER, b"k"), Err(StatefsError::Unavailable));
    assert_eq!(store.put(SENDER, b"k", b"synthetic"), Err(StatefsError::Unavailable));
    assert_eq!(store.get(SENDER, b"k"), Err(StatefsError::Unavailable), "nothing was kept");
    assert_eq!(store.delete(SENDER, b"k"), Err(StatefsError::Unavailable));
    assert_eq!(store.reload_device_key(), Err(StatefsError::Unavailable));
    let mut asked = 0;
    let key = store.ensure_device_key(entropy(&mut asked));
    assert_eq!((key, asked), (Err(NoKey::Store(StatefsError::Unavailable)), 0));
    assert_eq!(store.device_key_bytes(), None);

    // A store that is there and says that its disk is not: the same, and it goes on the wire
    // as its own status, as a damaged block does.
    for err in [StatefsError::Unavailable, StatefsError::Damaged] {
        let mut disk = Disk { seed: Some(SEED_ON_DISK), fails: Some(err), ..Disk::default() };
        let (mut store, failed) = KeyStore::open(Some(&mut disk));
        assert_eq!(failed, Some(err));
        assert_eq!(store.get(SENDER, b"k"), Err(err));
        assert_eq!(store.put(SENDER, b"k", b"synthetic"), Err(err));
    }
    assert_eq!(status_from_statefs_error(StatefsError::Unavailable), STATUS_UNAVAILABLE);
    assert_eq!(status_from_statefs_error(StatefsError::Damaged), STATUS_DAMAGED);
    for err in ERRORS {
        assert_ne!(status_from_statefs_error(err), STATUS_NOT_FOUND, "{err:?}");
        assert_ne!(status_from_statefs_error(err), STATUS_OK, "{err:?}");
    }
    assert_eq!(status_from_statefs_error(StatefsError::NotFound), STATUS_NOT_FOUND);
}

/// RFC-0139 test 37c. A second device key would orphan everything sealed under the first.
#[test]
fn test_reject_device_key_not_regenerated_on_error() {
    for err in ERRORS {
        let mut disk = Disk { seed: Some(SEED_ON_DISK), fails: Some(err), ..Disk::default() };
        let (mut store, failed) = KeyStore::open(Some(&mut disk));
        assert_eq!(failed, Some(err), "{err:?}");
        let mut asked = 0;
        for _ in 0..3 {
            let key = store.ensure_device_key(entropy(&mut asked));
            assert_eq!(key, Err(NoKey::Store(err)), "{err:?}");
        }
        assert_eq!((asked, store.device_key_bytes()), (0, None), "{err:?}: no entropy was asked");
        assert_eq!((disk.seed, disk.did.len()), (Some(SEED_ON_DISK), 0), "{err:?}");
        // The store answers again: the key is the one it always had.
        disk.fails = None;
        let (mut store, _) = KeyStore::open(Some(&mut disk));
        assert_eq!(store.ensure_device_key(entropy(&mut asked)), Ok((Key::Held, SEED_ON_DISK)));
        assert_eq!(asked, 0);
    }

    // A key that was made but not put into both regions is not held: the next look reads the
    // store again and takes what is there, never a third one.
    let mut disk = Disk { checkpoint_fails: Some(StatefsError::IoError), ..Disk::default() };
    let (mut store, _) = KeyStore::open(Some(&mut disk));
    let mut asked = 0;
    let key = store.ensure_device_key(entropy(&mut asked));
    assert_eq!(key, Err(NoKey::Store(StatefsError::IoError)));
    assert_eq!(store.device_key_bytes(), None);
    let key = store.ensure_device_key(entropy(&mut asked));
    assert_eq!((key, asked), (Ok((Key::Held, SEED_FROM_ENTROPY)), 1));

    // No entropy: no key, nothing stored. And a key in memory is the key, whatever the store
    // says later.
    let mut disk = Disk::default();
    let (mut store, _) = KeyStore::open(Some(&mut disk));
    assert_eq!(store.ensure_device_key(|_| None), Err(NoKey::Entropy));
    let short = |_| Some(Zeroizing::new(vec![0xE7; 31]));
    assert_eq!(store.ensure_device_key(short), Err(NoKey::Entropy));
    assert!(disk.did.is_empty() && disk.seed.is_none());
    disk.hides_seed = true;
    let (mut store, _) = KeyStore::open(Some(&mut disk));
    let mut asked = 0;
    assert_eq!(store.ensure_device_key(entropy(&mut asked)), Ok((Key::Made, SEED_FROM_ENTROPY)));
    for _ in 0..3 {
        let key = store.ensure_device_key(entropy(&mut asked));
        assert_eq!(key, Ok((Key::Held, SEED_FROM_ENTROPY)));
    }
    assert_eq!(asked, 1);
    assert_eq!(disk.did, [Did::StoredKey, Did::Checkpoint]);
}
