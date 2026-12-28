// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the magazines under real threads (host, miri) — a model heap wired as the OS glue
//! wires the real one: a thread's magazine first, the central lists under a lock, a bump below.

use std::alloc::Layout;
use std::collections::HashSet;
use std::sync::{Arc, Barrier, Mutex};
use std::vec::Vec;

use super::*;
use crate::extents::words_for;
use crate::freelist::BLOCK_ALIGN;

/// Holds the busiest test's working set: per class at most 8 threads × 48 blocks, 64 passed on
/// and what the magazines park.
const HEAP_BYTES: usize = 8 * 1024 * 1024;

struct Locked {
    central: Central,
    cursor: usize,
    carved: usize,
}

struct Heap {
    base: usize,
    /// The address of the one extent's bitmap words.
    bitmap: usize,
    bits: Extents,
    locked: Mutex<Locked>,
}

impl Heap {
    fn layout() -> Layout {
        Layout::from_size_align(HEAP_BYTES, BLOCK_ALIGN).expect("layout")
    }

    fn bitmap_layout() -> Layout {
        Layout::from_size_align(words_for(HEAP_BYTES) * 8, 8).expect("layout")
    }

    fn new() -> Arc<Self> {
        // SAFETY: non-zero layouts; both regions are freed in `Drop`.
        let (base, bitmap) = unsafe {
            (
                std::alloc::alloc_zeroed(Self::layout()) as usize,
                std::alloc::alloc_zeroed(Self::bitmap_layout()) as usize,
            )
        };
        assert!(base != 0 && bitmap != 0);
        let bits = Extents::empty();
        // SAFETY: this thread is the table's one writer; the bitmap is zero, sized for the
        // extent and freed only with the heap.
        unsafe { bits.register(base, HEAP_BYTES, bitmap as *mut _, 0) }.expect("slot 0");
        let locked = Mutex::new(Locked { central: Central::empty(), cursor: base, carved: 0 });
        Arc::new(Self { base, bitmap, bits, locked })
    }

    /// An allocation as the glue makes it.
    fn alloc(&self, mags: &mut Magazines, class: usize) -> usize {
        if let Some(addr) = mags.take(&self.bits, class) {
            return addr;
        }
        let mut locked = self.locked.lock().expect("lock");
        // SAFETY: the central lists hold only blocks `free` parked.
        if let Some(addr) = unsafe { mags.refill(&self.bits, class, &mut locked.central) } {
            return addr;
        }
        let addr = locked.cursor;
        locked.cursor += CLASS_SIZES[class];
        locked.carved += 1;
        assert!(locked.cursor <= self.base + HEAP_BYTES, "the model heap is too small");
        addr
    }

    /// A free as the glue makes it.
    fn free(&self, mags: &mut Magazines, class: usize, addr: usize) -> Result<(), Refused> {
        // SAFETY: the tests free blocks `alloc` handed out — or ones that are not, to be refused.
        if unsafe { mags.give(&self.bits, class, addr, true) }? {
            let mut locked = self.locked.lock().expect("lock");
            // SAFETY: the magazine holds only blocks of this heap.
            unsafe { mags.spill(class, &mut locked.central) };
        }
        Ok(())
    }

    /// A thread's end.
    fn retire(&self, mags: &mut Magazines) {
        let mut locked = self.locked.lock().expect("lock");
        // SAFETY: as `free`.
        unsafe { mags.spill_all(&mut locked.central) };
    }

    fn central(&self) -> usize {
        self.locked.lock().expect("lock").central.free_blocks()
    }

    fn carved(&self) -> usize {
        self.locked.lock().expect("lock").carved
    }

    /// With nothing handed out and every magazine retired: every block ever carved is on a
    /// central list, once, and its bit is set.
    fn assert_every_block_is_on_one_list(&self) {
        let mut locked = self.locked.lock().expect("lock");
        let carved = locked.carved;
        assert_eq!(locked.central.free_blocks(), carved, "a block is missing or doubled");
        assert_eq!(self.bits.claimed(), carved, "a bit disagrees with its block");
        let mut seen = HashSet::new();
        for class in 0..CLASSES {
            // SAFETY: as `alloc`.
            while let Some(addr) = unsafe { locked.central.pop(class) } {
                assert!(seen.insert(addr), "block {addr:#x} is on a list twice");
                assert!(addr >= self.base && addr < locked.cursor);
            }
        }
        assert_eq!(seen.len(), carved);
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` with these layouts; no thread uses the heap any more.
        unsafe {
            std::alloc::dealloc(self.base as *mut u8, Self::layout());
            std::alloc::dealloc(self.bitmap as *mut u8, Self::bitmap_layout());
        }
    }
}

/// A handed-out block and what its owner wrote into it.
#[derive(Clone, Copy)]
struct Owned {
    addr: usize,
    class: usize,
    tag: u64,
}

fn write_tag(block: Owned) {
    // SAFETY: the block is handed out to the caller; every class holds 16 bytes.
    unsafe { core::ptr::write((block.addr + 8) as *mut u64, block.tag) };
}

/// The owner's tag is still there: nobody else was handed this block meanwhile.
fn assert_sole_owner(block: Owned) {
    // SAFETY: as `write_tag`.
    let found = unsafe { core::ptr::read((block.addr + 8) as *const u64) };
    assert_eq!(found, block.tag, "block {:#x} had two owners", block.addr);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize
    }
}

/// THE invariant (D5): a block is in exactly one of — handed out, one thread's magazine, a
/// central list. Threads allocate, free their own blocks and free each other's; an owner's tag
/// survives until its free, and at the end every carved block is on one list, once.
#[test]
fn a_block_is_in_exactly_one_place_under_many_threads() {
    let (threads, rounds) = if cfg!(miri) { (3, 400) } else { (8, 40_000) };
    let heap = Heap::new();
    let passed: Arc<Mutex<Vec<Owned>>> = Arc::new(Mutex::new(Vec::new()));
    let started: Vec<_> = (0..threads)
        .map(|idx| {
            let (heap, passed) = (heap.clone(), passed.clone());
            std::thread::spawn(move || {
                let mut mags = Magazines::empty();
                let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (idx as u64 + 1));
                let mut own: Vec<Owned> = Vec::new();
                let mut serial = 0_u64;
                for _ in 0..rounds {
                    match rng.next() % 4 {
                        0 | 1 if own.len() < 48 => {
                            let class = rng.next() % CLASSES;
                            serial += 1;
                            let block = Owned {
                                addr: heap.alloc(&mut mags, class),
                                class,
                                tag: ((idx as u64 + 1) << 48) | serial,
                            };
                            write_tag(block);
                            own.push(block);
                        }
                        2 if !own.is_empty() => {
                            let block = own.swap_remove(rng.next() % own.len());
                            assert_sole_owner(block);
                            heap.free(&mut mags, block.class, block.addr).expect("its one free");
                        }
                        _ => {
                            // Hand a block to whoever comes next, or free one another thread
                            // allocated.
                            let mut passed = passed.lock().expect("lock");
                            if own.len() > 24 && passed.len() < 64 {
                                passed.push(own.swap_remove(rng.next() % own.len()));
                            } else if let Some(block) = passed.pop() {
                                drop(passed);
                                assert_sole_owner(block);
                                heap.free(&mut mags, block.class, block.addr)
                                    .expect("its one free");
                            }
                        }
                    }
                }
                for block in own {
                    assert_sole_owner(block);
                    heap.free(&mut mags, block.class, block.addr).expect("its one free");
                }
                heap.retire(&mut mags);
            })
        })
        .collect();
    for thread in started {
        thread.join().expect("a thread failed");
    }
    let mut mags = Magazines::empty();
    let left: Vec<Owned> = passed.lock().expect("lock").drain(..).collect();
    for block in left {
        assert_sole_owner(block);
        heap.free(&mut mags, block.class, block.addr).expect("its one free");
    }
    heap.retire(&mut mags);
    assert_eq!(heap.bits.refused(), 0);
    heap.assert_every_block_is_on_one_list();
}

/// A block one thread freed is refused when another frees it again: nothing is parked, the
/// refusal is counted, and the block is handed out once afterwards. And of two threads freeing
/// one handed-out block at the same moment, exactly one is granted.
#[test]
fn test_reject_double_free_across_threads() {
    let heap = Heap::new();
    let mut mine = Magazines::empty();
    let block = heap.alloc(&mut mine, 2);
    heap.free(&mut mine, 2, block).expect("the first free");

    let other = heap.clone();
    std::thread::spawn(move || {
        let mut theirs = Magazines::empty();
        assert_eq!(other.free(&mut theirs, 2, block), Err(Refused::Twice));
        assert_eq!(theirs.held(), 0, "a refused block was parked");
    })
    .join()
    .expect("the second thread");
    assert_eq!(heap.bits.refused(), 1);
    assert_eq!(heap.alloc(&mut mine, 2), block, "the block comes back once");
    assert_ne!(heap.alloc(&mut mine, 2), block, "and not twice");

    let rounds = if cfg!(miri) { 20 } else { 2_000 };
    for _ in 0..rounds {
        let block = heap.alloc(&mut mine, 0);
        let gate = Barrier::new(2);
        let granted: usize = std::thread::scope(|scope| {
            let racers: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        let mut theirs = Magazines::empty();
                        gate.wait();
                        let granted = heap.free(&mut theirs, 0, block).is_ok();
                        heap.retire(&mut theirs);
                        usize::from(granted)
                    })
                })
                .collect();
            racers.into_iter().map(|racer| racer.join().expect("a racer")).sum()
        });
        assert_eq!(granted, 1, "two frees of one block: exactly one is granted");
    }
    assert_eq!(heap.bits.refused(), 1 + rounds);
}

/// A full magazine gives half to the central lists; an empty one brings a batch back.
#[test]
fn a_full_magazine_spills_half_and_an_empty_one_refills_a_batch() {
    let heap = Heap::new();
    let mut mags = Magazines::empty();
    let blocks: Vec<usize> = (0..DEPTH).map(|_| heap.alloc(&mut mags, 3)).collect();
    for &block in &blocks {
        heap.free(&mut mags, 3, block).expect("freed");
    }
    assert_eq!((mags.held(), heap.central()), (BATCH, DEPTH - BATCH));
    for _ in 0..BATCH {
        assert!(mags.take(&heap.bits, 3).is_some());
    }
    assert_eq!(mags.take(&heap.bits, 3), None, "the magazine is empty");
    let carved = heap.carved();
    let refilled = heap.alloc(&mut mags, 3);
    assert!(blocks.contains(&refilled), "a parked block is reused before the bump carves");
    assert_eq!(heap.carved(), carved);
    assert_eq!((mags.held(), heap.central()), (BATCH, DEPTH - BATCH - BATCH - 1));
}

/// What a thread parked is the next thread's once it ended.
#[test]
fn a_thread_that_ends_gives_its_blocks_back() {
    let heap = Heap::new();
    let theirs = heap.clone();
    let freed: Vec<usize> = std::thread::spawn(move || {
        let mut mags = Magazines::empty();
        let blocks: Vec<usize> = (0..5).map(|_| theirs.alloc(&mut mags, 1)).collect();
        for &block in &blocks {
            theirs.free(&mut mags, 1, block).expect("freed");
        }
        assert_eq!(theirs.central(), 0, "five blocks fit the magazine");
        theirs.retire(&mut mags);
        blocks
    })
    .join()
    .expect("the thread");
    assert_eq!(heap.central(), 5);
    let mut mags = Magazines::empty();
    assert!(freed.contains(&heap.alloc(&mut mags, 1)));
}

/// A freed block's bytes after its first word are poison while it is parked — in a magazine
/// and on a central list alike (the first word is the list's link).
#[test]
fn a_freed_block_is_poisoned_wherever_it_is_parked() {
    let heap = Heap::new();
    let mut mags = Magazines::empty();
    let poisoned = |addr: usize, class: usize| {
        // SAFETY: a block of the model heap, `CLASS_SIZES[class]` bytes long.
        let bytes =
            unsafe { core::slice::from_raw_parts((addr + 8) as *const u8, CLASS_SIZES[class] - 8) };
        bytes.iter().all(|&byte| byte == 0xDE)
    };
    let block = heap.alloc(&mut mags, 2);
    heap.free(&mut mags, 2, block).expect("freed");
    assert!(poisoned(block, 2), "parked in the magazine");
    heap.retire(&mut mags);
    assert!(poisoned(block, 2), "parked on the central list");
}

/// A thread's control block starts as zero bytes: that is the empty state.
#[test]
fn zero_bytes_are_the_empty_magazines() {
    let mut words = [0_usize; WORDS];
    // SAFETY: `Magazines` is `repr(C)` integers of exactly `WORDS` words, `usize`-aligned.
    let mags = unsafe { &mut *words.as_mut_ptr().cast::<Magazines>() };
    let heap = Heap::new();
    assert_eq!(mags.held(), 0);
    assert_eq!(mags.take(&heap.bits, 0), None);
}
