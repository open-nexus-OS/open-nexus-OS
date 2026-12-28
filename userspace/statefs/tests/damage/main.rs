// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The damage matrix of RFC-0139 ("statefs survives a damaged
//! block"). One fixture — a container v3 store on 256 blocks of 512 bytes,
//! generation 3, both regions used, 40 keys plus one 9000-byte value in the
//! snapshot and twelve records behind it — and a model of what must be
//! left after any one block is damaged. Three damage forms: garbage, zeros,
//! a block that cannot be read. The test modules below use the fixture; a
//! few build their own small store.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this directory IS the coverage (deterministic)

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use statefs::{JournalEngine, Location};
use storage::{BlockDevice, BlockError, MemBlockDevice};

#[path = "../common/devices.rs"]
mod devices;
#[path = "../common/legacy.rs"]
mod legacy;
#[path = "../common/raw.rs"]
mod raw;

mod journal;
mod layouts;
mod matrix;
mod superblocks;

pub const BS: usize = 512;
pub const BLOCKS: u64 = 256;
/// Stream bytes per region block.
pub const P: usize = BS - 20;

pub type State = BTreeMap<String, Vec<u8>>;

/// How a block is damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Garbage,
    Zeros,
    ReadError,
}

pub const FORMS: [Form; 3] = [Form::Garbage, Form::Zeros, Form::ReadError];

/// A device with faults: blocks that cannot be read, a device that stops
/// answering, writes that fail; it counts what it is asked.
pub struct FaultDevice {
    pub inner: MemBlockDevice,
    pub unreadable: BTreeSet<u64>,
    /// Fails the next read of this block once (a transient error).
    pub transient: Cell<Option<u64>>,
    pub all_reads_fail: bool,
    /// The device stops answering after this many reads.
    pub probe_dies_after: Option<usize>,
    pub writes_fail: bool,
    pub reads: Cell<usize>,
    /// Shared, so a refused mount (which drops the device) can be asked.
    pub writes: Rc<Cell<usize>>,
}

impl FaultDevice {
    pub fn new(inner: MemBlockDevice) -> Self {
        Self {
            inner,
            unreadable: BTreeSet::new(),
            transient: Cell::new(None),
            all_reads_fail: false,
            probe_dies_after: None,
            writes_fail: false,
            reads: Cell::new(0),
            writes: Rc::new(Cell::new(0)),
        }
    }

    /// A copy of `base` with `block` damaged.
    pub fn damaged(base: &MemBlockDevice, block: u64, form: Form) -> Self {
        let mut device = Self::new(devices::copy_of(base));
        device.damage(block, form);
        device
    }

    pub fn damage(&mut self, block: u64, form: Form) {
        match form {
            // A fixed non-zero pattern that is no header and no record.
            Form::Garbage => self.inner.raw_block_mut(block).expect("block").fill(0xA5),
            Form::Zeros => self.inner.raw_block_mut(block).expect("block").fill(0),
            Form::ReadError => {
                self.unreadable.insert(block);
            }
        }
    }
}

impl BlockDevice for FaultDevice {
    fn block_size(&self) -> usize {
        self.inner.block_size()
    }
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }
    fn read_block(&self, block_idx: u64, buf: &mut [u8]) -> Result<(), BlockError> {
        self.reads.set(self.reads.get() + 1);
        if self.transient.get() == Some(block_idx) {
            self.transient.set(None);
            return Err(BlockError::IoError);
        }
        let silent = self.probe_dies_after.is_some_and(|after| self.reads.get() > after);
        if silent || self.all_reads_fail || self.unreadable.contains(&block_idx) {
            return Err(BlockError::IoError);
        }
        self.inner.read_block(block_idx, buf)
    }
    fn write_block(&mut self, block_idx: u64, buf: &[u8]) -> Result<(), BlockError> {
        self.writes.set(self.writes.get() + 1);
        if self.writes_fail {
            return Err(BlockError::IoError);
        }
        self.inner.write_block(block_idx, buf)
    }
    fn sync(&mut self) -> Result<(), BlockError> {
        if self.writes_fail {
            return Err(BlockError::IoError);
        }
        self.inner.sync()
    }
}

/// The state of a mounted engine: every key with its value.
pub fn state_of<B: BlockDevice>(engine: &JournalEngine<B>) -> State {
    let mut state = State::new();
    for key in engine.list("/state/", usize::MAX).expect("list") {
        let value = engine.get(&key).expect("get");
        state.insert(key, value);
    }
    state
}

/// One record appended behind the snapshot, with its stream range.
pub struct TailOp {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

pub enum Kind {
    Put(String, Vec<u8>),
    Delete(String),
    Prepare(u64),
    Payload(u64, String, Vec<u8>),
    Commit(u64),
}

/// What a block of the fixture holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    SuperNear,
    SuperFar,
    /// Active region, only snapshot bytes (the first one opens with the
    /// checkpoint).
    Snapshot,
    /// Active region, the block in which the snapshot ends and the
    /// appended records begin.
    SnapshotEnd,
    /// Active region, only appended records, not the last such block.
    Tail,
    /// Active region, the block that holds the write head.
    Head,
    /// Active region, behind the head.
    Unused,
    Inactive,
}

pub struct Fixture {
    pub image: MemBlockDevice,
    pub at: Location,
    /// The state of the snapshot (generation 3).
    pub snapshot_state: State,
    /// The state of the undamaged store.
    pub expected: State,
    pub tail: Vec<TailOp>,
    /// Every value each key ever had (committed).
    pub history: BTreeMap<String, Vec<Vec<u8>>>,
    /// The transaction-id limit both superblock copies carry.
    pub txn_limit: u64,
    /// Highest transaction id the fixture used.
    pub last_txn: u64,
}

pub fn key(i: usize) -> String {
    format!("/state/fix/k{i:02}")
}

/// A value that names its key and its version (so an older value of the
/// same key never passes for the current one).
pub fn value(i: usize, version: u8) -> Vec<u8> {
    let len = 100 + (i * 53 + usize::from(version) * 211) % 601;
    let mut bytes = vec![(i as u8).wrapping_mul(7) ^ version; len];
    bytes[0] = version;
    bytes[1] = i as u8;
    bytes
}

pub const BIG_KEY: &str = "/state/fix/big";
pub const GHOST_KEY: &str = "/state/fix/ghost";

struct Builder {
    engine: JournalEngine<MemBlockDevice>,
    history: BTreeMap<String, Vec<Vec<u8>>>,
    tail: Vec<TailOp>,
}

impl Builder {
    fn put(&mut self, key: &str, value: &[u8]) {
        let start = self.engine.journal_bytes();
        self.engine.put(key, value).expect("put");
        self.note(key, value);
        self.op(start, Kind::Put(key.into(), value.to_vec()));
    }

    fn delete(&mut self, key: &str) {
        let start = self.engine.journal_bytes();
        self.engine.delete(key).expect("delete");
        self.op(start, Kind::Delete(key.into()));
    }

    /// A transaction over `entries`; `commit` false leaves it open.
    fn txn(&mut self, entries: &[(&str, Vec<u8>)], commit: bool) -> u64 {
        let start = self.engine.journal_bytes();
        let id = self.engine.txn_begin().expect("begin");
        self.op(start, Kind::Prepare(id));
        for (key, value) in entries {
            // Chunks of at most 4500 bytes: a large value is several records.
            for chunk in value.chunks(4500) {
                let start = self.engine.journal_bytes();
                self.engine.txn_append(id, key, chunk).expect("append");
                self.op(start, Kind::Payload(id, (*key).into(), chunk.to_vec()));
            }
        }
        if commit {
            let start = self.engine.journal_bytes();
            self.engine.txn_commit(id).expect("commit");
            self.op(start, Kind::Commit(id));
            for (key, value) in entries {
                self.note(key, value);
            }
        }
        id
    }

    fn note(&mut self, key: &str, value: &[u8]) {
        self.history.entry(key.into()).or_default().push(value.to_vec());
    }

    fn op(&mut self, start: usize, kind: Kind) {
        self.tail.push(TailOp { start, end: self.engine.journal_bytes(), kind });
    }
}

impl Fixture {
    pub fn build() -> Self {
        let engine = JournalEngine::open(MemBlockDevice::new(BS, BLOCKS)).expect("open");
        let mut b = Builder { engine, history: BTreeMap::new(), tail: Vec::new() };

        // Generation 1 (region A): a journal LONGER than generation 3 will
        // be, so valid records of an older generation lie behind its head.
        for i in 0..40 {
            b.put(&key(i), &value(i, 0));
        }
        b.txn(&[(BIG_KEY, vec![0xB1u8; 9000])], true);
        for i in 0..30 {
            b.put(&key(i), &value(i, 1));
        }
        for version in 0..3 {
            b.put(GHOST_KEY, &value(90, version));
        }
        b.delete(GHOST_KEY);
        let generation_1_bytes = b.engine.journal_bytes();
        b.engine.compact_now().expect("to region B");

        // Generation 2 (region B): the journal the repair reads.
        for i in 0..10 {
            b.put(&key(i), &value(i, 2));
        }
        b.txn(&[(&key(12), value(12, 2)), (&key(13), value(13, 2))], true);
        b.delete(&key(39));
        b.engine.compact_now().expect("back to region A");
        assert_eq!(b.engine.generation(), 3);
        let snapshot_state = state_of(&b.engine);
        assert_eq!(snapshot_state.len(), 40, "39 keys and the big value");

        // Twelve records behind the snapshot.
        b.tail.clear();
        b.put(&key(1), &value(1, 3));
        b.put(&key(20), &value(20, 3));
        b.put("/state/fix/n1", &value(41, 3));
        b.put("/state/fix/n2", &value(42, 3));
        b.delete(&key(30));
        b.txn(&[(&key(5), value(5, 3)), ("/state/fix/n3", value(43, 3))], true);
        b.put(&key(11), &value(11, 3));
        let last_txn = b.txn(&[("/state/fix/n4", value(44, 3))], false);
        assert_eq!(b.tail.len(), 12);
        b.engine.sync().expect("sync");

        let expected = state_of(&b.engine);
        let (_, txn_limit) = b.engine.txn_reservation();
        let head = b.engine.journal_bytes();
        let image = b.engine.into_device();
        let at = statefs::locate(&image).expect("locate");
        assert_eq!((at.generation, at.head, at.active_first), (3, head, 1));
        assert_eq!(at.snapshot_bytes, b.tail[0].start);
        assert!(!at.head.is_multiple_of(P), "the head lies inside a block");
        assert!(!at.snapshot_bytes.is_multiple_of(P), "the snapshot ends inside a block");
        assert!(
            generation_1_bytes / P > at.head / P + 3,
            "records of generation 1 lie behind the head"
        );
        Self {
            image,
            at,
            snapshot_state,
            expected,
            tail: b.tail,
            history: b.history,
            txn_limit,
            last_txn,
        }
    }

    /// Stream range of an active-region block, `None` for any other block.
    pub fn stream_range(&self, block: u64) -> Option<(usize, usize)> {
        let index = block.checked_sub(self.at.active_first)?;
        (index < self.at.region_blocks).then(|| (index as usize * P, (index as usize + 1) * P))
    }

    pub fn class_of(&self, block: u64) -> Class {
        if block == self.at.superblock_near {
            return Class::SuperNear;
        }
        if block == self.at.superblock_far {
            return Class::SuperFar;
        }
        let Some((lo, hi)) = self.stream_range(block) else { return Class::Inactive };
        if hi <= self.at.snapshot_bytes {
            Class::Snapshot
        } else if lo < self.at.snapshot_bytes {
            Class::SnapshotEnd
        } else if hi < self.at.head {
            Class::Tail
        } else if lo < self.at.head {
            Class::Head
        } else {
            Class::Unused
        }
    }

    /// True when an appended record that starts in front of `block` runs
    /// into it.
    pub fn record_crosses_into(&self, block: u64) -> bool {
        let Some((lo, _)) = self.stream_range(block) else { return false };
        self.tail.iter().any(|op| op.start < lo && op.end > lo)
    }

    /// Every block of one class.
    pub fn blocks_of(&self, class: Class) -> Vec<u64> {
        (0..BLOCKS).filter(|&block| self.class_of(block) == class).collect()
    }

    /// The state the store must have when the appended records for which
    /// `lost` holds are gone: a transaction applies only if none of its
    /// records is lost and no record is lost while it is open.
    pub fn model(&self, lost: &dyn Fn(&TailOp) -> bool) -> State {
        let mut state = self.snapshot_state.clone();
        // Per open transaction: its puts, or `None` once it cannot apply.
        type Puts = Option<Vec<(String, Vec<u8>)>>;
        let mut open: BTreeMap<u64, Puts> = BTreeMap::new();
        for op in &self.tail {
            if lost(op) {
                for txn in open.values_mut() {
                    *txn = None;
                }
                continue;
            }
            match &op.kind {
                Kind::Put(key, value) => {
                    state.insert(key.clone(), value.clone());
                }
                Kind::Delete(key) => {
                    state.remove(key);
                }
                Kind::Prepare(id) => {
                    open.insert(*id, Some(Vec::new()));
                }
                Kind::Payload(id, key, chunk) => {
                    if let Some(Some(entries)) = open.get_mut(id) {
                        match entries.iter_mut().find(|(k, _)| k == key) {
                            Some((_, value)) => value.extend_from_slice(chunk),
                            None => entries.push((key.clone(), chunk.clone())),
                        }
                    }
                }
                Kind::Commit(id) => {
                    if let Some(Some(entries)) = open.remove(id) {
                        state.extend(entries);
                    }
                }
            }
        }
        state
    }

    /// The state the store must have after `block` alone was damaged: the
    /// snapshot whole (repaired from generation 2), and every appended
    /// record that does not overlap the block.
    pub fn expected_after(&self, block: u64) -> State {
        match self.stream_range(block) {
            Some((lo, hi)) => self.model(&|op: &TailOp| op.start < hi && op.end > lo),
            None => self.expected.clone(),
        }
    }

    /// Mount a copy of the fixture with one damaged block.
    pub fn mount(&self, block: u64, form: Form) -> JournalEngine<FaultDevice> {
        JournalEngine::open(FaultDevice::damaged(&self.image, block, form))
            .unwrap_or_else(|err| panic!("block {block} {form:?}: mount refused: {err:?}"))
    }
}
