// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: memory as a machine with a non-coherent DMA master has it (architect 5.1): the
//! device reads and writes DRAM by bus address, the CPU reads and writes its view, and the
//! two meet only where a cache line is written back or loaded. Per 64-byte line:
//! - a CPU store makes the line dirty; a write-back copies the WHOLE line to DRAM, stale
//!   neighbours included — the hazard the driver's block discipline exists for;
//! - `clean` writes dirty lines of a range back, `flush` writes them back and loads the range
//!   from DRAM; nothing else ever refreshes the view (a line stays cached, and so possibly
//!   stale, until it is flushed — the adversarial choice for a driver that reads or stores
//!   without `observe`);
//! - an eviction writes a dirty line back before the driver asked, at points the test's seed
//!   picks (`Machine::before` runs ahead of every access).
//!
//! The device side fails the test itself: an access outside every declared run, or a
//! descriptor or frame byte it takes that differs from the driver's view (a missing `clean`).
//!
//! Why not `dma-model` (the SD host's and xhcid's model): it writes back byte by byte (only
//! the bytes that changed), which hides exactly the whole-line overwrite; it has no eviction;
//! and it needs `CacheOps` slices, which a `SharedMem` object cannot give.
//!
//! A descriptor ring's CPU bytes live in [`RingMem`] (the driver borrows them as slices), so
//! the model learns of stores by comparing at the next access; one store that leaves a word
//! unchanged is not seen as dirty. The device ring object ([`BufMem`]) is tracked exactly.
//! OWNERS: @runtime @drivers

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use emacd::rings::FrameCache;
use nexus_abi::{DmaCoherence, DmaRun, SharedMem};
use nexus_driverkit::{CacheOps, DmaMemory, DmaShared};

use super::Machine;

/// Bytes of a cache line.
pub const LINE: usize = 64;
/// Lately dirtied lines an eviction picks from, per region.
const HOT: usize = 64;

fn lines(range: &Range<usize>) -> Range<usize> {
    range.start / LINE..range.end.div_ceil(LINE)
}

/// One DMA object.
pub struct Region {
    runs: Vec<DmaRun>,
    /// What the device reads and writes.
    pub dram: Vec<u8>,
    /// What the CPU reads and writes.
    pub view: Vec<u8>,
    dirty: Vec<bool>,
    hot: Vec<usize>,
}

impl Region {
    fn touch(&mut self, line: usize) {
        if !self.dirty[line] {
            self.dirty[line] = true;
            if self.hot.len() >= HOT {
                self.hot.clear();
            }
            self.hot.push(line);
        }
    }

    /// Writes `line` back if it is dirty; whether it was.
    fn write_back(&mut self, line: usize) -> bool {
        let span = line * LINE..(line + 1) * LINE;
        let was = std::mem::take(&mut self.dirty[line]);
        if was {
            self.dram[span.clone()].copy_from_slice(&self.view[span]);
            self.hot.retain(|hot| *hot != line);
        }
        was
    }
}

/// Every DMA object of the machine.
#[derive(Default)]
pub struct Cache {
    pub regions: Vec<Region>,
    /// Dirty lines an eviction wrote back.
    pub evictions: u64,
}

impl Cache {
    /// A zeroed object of `len` bytes the device addresses through `runs`; its region.
    pub fn add(&mut self, len: usize, runs: &[DmaRun]) -> usize {
        assert!(len.is_multiple_of(LINE) && runs.iter().map(|r| r.len).sum::<u64>() >= len as u64);
        self.regions.push(Region {
            runs: runs.to_vec(),
            dram: vec![0; len],
            view: vec![0; len],
            dirty: vec![false; len / LINE],
            hot: Vec::new(),
        });
        self.regions.len() - 1
    }

    /// The region and offset of `len` bytes at `bus`, inside ONE declared run.
    fn locate(&self, bus: u64, len: usize) -> (usize, usize) {
        for (id, region) in self.regions.iter().enumerate() {
            let mut at = 0u64;
            for run in &region.runs {
                if run.bus <= bus && bus + len as u64 <= run.bus + run.len {
                    return (id, (at + bus - run.bus) as usize);
                }
                at += run.len;
            }
        }
        panic!("the device was told to touch {len} bytes at {bus:#x}: outside every declared run");
    }

    /// The device reads memory.
    pub fn dev_read(&self, bus: u64, out: &mut [u8]) {
        let (id, at) = self.locate(bus, out.len());
        out.copy_from_slice(&self.regions[id].dram[at..at + out.len()]);
    }

    /// The device reads `what` to act on it: memory must hold what the driver sees there.
    pub fn dev_take(&self, bus: u64, out: &mut [u8], what: &str) {
        let (id, at) = self.locate(bus, out.len());
        let (region, span) = (&self.regions[id], at..at + out.len());
        assert!(
            region.dram[span.clone()] == region.view[span.clone()],
            "the device read a {what} at {bus:#x} that differs from the driver's view: no clean"
        );
        out.copy_from_slice(&region.dram[span]);
    }

    /// The device writes memory.
    pub fn dev_write(&mut self, bus: u64, data: &[u8]) {
        let (id, at) = self.locate(bus, data.len());
        self.regions[id].dram[at..at + data.len()].copy_from_slice(data);
    }

    fn cpu_read(&self, id: usize, at: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.regions[id].view[at..at + out.len()]);
    }

    fn cpu_write(&mut self, id: usize, at: usize, src: &[u8]) {
        let region = &mut self.regions[id];
        region.view[at..at + src.len()].copy_from_slice(src);
        for line in lines(&(at..at + src.len())) {
            region.touch(line);
        }
    }

    /// Takes in what the CPU stored into bytes the model does not hold (`cpu` = the view from
    /// the line-aligned offset `at` on): a line that differs was stored into.
    fn sync_in(&mut self, id: usize, at: usize, cpu: &[u8]) {
        let region = &mut self.regions[id];
        for (i, coarse) in cpu.chunks(16 * LINE).enumerate() {
            let base = at + i * 16 * LINE;
            if region.view[base..base + coarse.len()] == *coarse {
                continue;
            }
            for (j, line) in coarse.chunks(LINE).enumerate() {
                let span = base + j * LINE..base + j * LINE + line.len();
                if region.view[span.clone()] != *line {
                    region.view[span.clone()].copy_from_slice(line);
                    region.touch(span.start / LINE);
                }
            }
        }
    }

    /// `clean`: the dirty lines of `range` go to memory.
    pub fn clean(&mut self, id: usize, range: Range<usize>) {
        for line in lines(&range) {
            self.regions[id].write_back(line);
        }
    }

    /// `flush`: the dirty lines of `range` go to memory, then the CPU sees memory.
    pub fn flush(&mut self, id: usize, range: Range<usize>) {
        self.clean(id, range.clone());
        let region = &mut self.regions[id];
        let span = lines(&range).start * LINE..lines(&range).end * LINE;
        region.view[span.clone()].copy_from_slice(&region.dram[span]);
    }

    /// An eviction of one lately dirtied line of the region.
    pub fn evict(&mut self, id: usize, pick: u64) {
        let region = &mut self.regions[id];
        if !region.hot.is_empty() {
            let line = region.hot[pick as usize % region.hot.len()];
            self.evictions += u64::from(region.write_back(line));
        }
    }

    /// An eviction of `line`, if it is dirty.
    pub fn evict_line(&mut self, id: usize, line: usize) {
        self.evictions += u64::from(self.regions[id].write_back(line));
    }
}

/// A descriptor ring's memory: the CPU's bytes, the model's region behind them.
pub struct RingMem {
    m: Rc<RefCell<Machine>>,
    id: usize,
    cpu: Vec<u8>,
    runs: Vec<DmaRun>,
}

impl DmaMemory for RingMem {
    fn bytes(&self) -> &[u8] {
        &self.cpu
    }

    /// Every writable borrow is an access: the machine moves first.
    fn bytes_mut(&mut self) -> &mut [u8] {
        let mut m = self.m.borrow_mut();
        m.cache.sync_in(self.id, 0, &self.cpu);
        m.before(self.id, None);
        drop(m);
        &mut self.cpu
    }

    fn runs(&self) -> &[DmaRun] {
        &self.runs
    }
}

/// The cache instructions over a [`RingMem`].
pub struct RingCache {
    m: Rc<RefCell<Machine>>,
    id: usize,
    /// Where the CPU's bytes live (identity only).
    base: usize,
}

impl CacheOps for RingCache {
    fn clean(&self, bytes: &[u8], block: usize) {
        assert_eq!(block, LINE, "the harts' block");
        let at = bytes.as_ptr() as usize - self.base;
        let mut m = self.m.borrow_mut();
        m.cache.sync_in(self.id, at, bytes);
        m.before(self.id, Some(at..at + bytes.len()));
        m.cache.clean(self.id, at..at + bytes.len());
    }

    fn flush(&self, bytes: &mut [u8], block: usize) {
        assert_eq!(block, LINE, "the harts' block");
        let at = bytes.as_ptr() as usize - self.base;
        let mut m = self.m.borrow_mut();
        m.cache.sync_in(self.id, at, bytes);
        m.before(self.id, None);
        m.cache.flush(self.id, at..at + bytes.len());
        m.cache.cpu_read(self.id, at, bytes);
    }
}

/// A descriptor ring object of `len` bytes: one run at `bus`, on harts with 64-byte blocks.
pub fn ring_memory(
    m: &Rc<RefCell<Machine>>,
    bus: u64,
    len: usize,
) -> DmaShared<RingMem, RingCache> {
    let runs = vec![DmaRun { bus, len: len as u64 }];
    let id = m.borrow_mut().cache.add(len, &runs);
    let cpu = vec![0u8; len];
    let cache = RingCache { m: m.clone(), id, base: cpu.as_ptr() as usize };
    let mem = RingMem { m: m.clone(), id, cpu, runs };
    DmaShared::new(mem, DmaCoherence::Maintained { block: LINE }, cache).expect("maintainable")
}

/// The device ring object: shared memory of the driver and the stack, both behind the cache.
#[derive(Clone)]
pub struct BufMem {
    m: Rc<RefCell<Machine>>,
    id: usize,
    len: usize,
}

impl BufMem {
    fn word<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut out = [0u8; N];
        if at.is_multiple_of(N) {
            self.read(at, &mut out);
        }
        out
    }
}

impl SharedMem for BufMem {
    fn len(&self) -> usize {
        self.len
    }
    fn load32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.word(at))
    }
    fn store32(&self, at: usize, v: u32) {
        assert!(at.is_multiple_of(4) && at + 4 <= self.len, "a refused word store");
        self.write(at, &v.to_le_bytes());
    }
    fn swap32(&self, at: usize, v: u32) -> u32 {
        let old = self.load32(at);
        self.store32(at, v);
        old
    }
    fn load64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.word(at))
    }
    fn store64(&self, at: usize, v: u64) {
        assert!(at.is_multiple_of(8) && at + 8 <= self.len, "a refused word store");
        self.write(at, &v.to_le_bytes());
    }
    fn read(&self, at: usize, out: &mut [u8]) {
        let n = out.len().min(self.len.saturating_sub(at));
        let mut m = self.m.borrow_mut();
        m.before(self.id, None);
        m.cache.cpu_read(self.id, at.min(self.len), &mut out[..n]);
    }
    fn write(&self, at: usize, src: &[u8]) {
        let n = src.len().min(self.len.saturating_sub(at));
        let mut m = self.m.borrow_mut();
        m.before(self.id, None);
        m.cache.cpu_write(self.id, at.min(self.len), &src[..n]);
    }
}

/// The cache instructions over the device ring object's buffers.
pub struct BufCache {
    m: Rc<RefCell<Machine>>,
    id: usize,
}

impl FrameCache for BufCache {
    fn clean(&self, at: usize, len: usize) {
        let mut m = self.m.borrow_mut();
        m.before(self.id, Some(at..at + len));
        m.cache.clean(self.id, at..at + len);
    }

    fn flush(&self, at: usize, len: usize) {
        let mut m = self.m.borrow_mut();
        m.before(self.id, None);
        m.cache.flush(self.id, at..at + len);
    }
}

/// The device ring object of `len` bytes behind `runs`, and its cache instructions.
pub fn buffer_memory(m: &Rc<RefCell<Machine>>, len: usize, runs: &[DmaRun]) -> (BufMem, BufCache) {
    let id = m.borrow_mut().cache.add(len, runs);
    (BufMem { m: m.clone(), id, len }, BufCache { m: m.clone(), id })
}
