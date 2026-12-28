// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Device helpers shared by the statefs integration tests: a copy
//! of an image, the observable state of a store, and a device that records
//! every write in order (crash cuts are prefixes of that log).
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: helper for tests/crash_injection.rs and tests/damage/

use statefs::JournalEngine;
use storage::{BlockDevice, BlockError, MemBlockDevice};

/// A block-for-block copy of `device`.
pub fn copy_of(device: &MemBlockDevice) -> MemBlockDevice {
    let mut copy = MemBlockDevice::new(device.block_size(), device.block_count());
    let mut buf = vec![0u8; device.block_size()];
    for idx in 0..device.block_count() {
        device.read_block(idx, &mut buf).expect("read");
        copy.write_block(idx, &buf).expect("write");
    }
    copy
}

/// Full observable state: every key with its value, in key order.
pub fn state_of(device: MemBlockDevice) -> (Vec<(String, Vec<u8>)>, MemBlockDevice) {
    let engine = JournalEngine::open(device).expect("open");
    let mut out = Vec::new();
    for key in engine.list("/state/", usize::MAX).expect("list") {
        out.push((key.clone(), engine.get(&key).expect("get")));
    }
    (out, engine.into_device())
}

/// Records every write in order so tests can replay arbitrary prefixes onto
/// a copy (block-granular crash simulation).
pub struct SpyDevice {
    pub inner: MemBlockDevice,
    pub log: Vec<(u64, Vec<u8>)>,
}

impl SpyDevice {
    pub fn new(inner: MemBlockDevice) -> Self {
        Self { inner, log: Vec::new() }
    }

    /// The image `base` after the first `cut` writes of the log.
    pub fn image_at(&self, base: &MemBlockDevice, cut: usize) -> MemBlockDevice {
        let mut image = copy_of(base);
        for (idx, data) in &self.log[..cut] {
            image.write_block(*idx, data).expect("replay write");
        }
        image
    }
}

impl BlockDevice for SpyDevice {
    fn block_size(&self) -> usize {
        self.inner.block_size()
    }
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }
    fn read_block(&self, block_idx: u64, buf: &mut [u8]) -> Result<(), BlockError> {
        self.inner.read_block(block_idx, buf)
    }
    fn write_block(&mut self, block_idx: u64, buf: &[u8]) -> Result<(), BlockError> {
        self.log.push((block_idx, buf.to_vec()));
        self.inner.write_block(block_idx, buf)
    }
    fn sync(&mut self) -> Result<(), BlockError> {
        self.inner.sync()
    }
}
