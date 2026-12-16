// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: memory two processes share while both run (RFC-0125): the trait [`SharedMem`] a
//! shared ring is written against, and the OS mapping `MappedMem` behind it. The other holder
//! of the object reads and writes it at any time and is not trusted, so nothing here hands out
//! a reference into the memory: a word is one atomic access (SeqCst — the ring's wake protocol
//! needs the total order), bytes are copied volatile, and every access is bounded against the
//! mapping — a word outside it or unaligned is refused (0 / no write, counted), a copy is
//! clamped (counted). This module is the one place that touches such memory with `unsafe`;
//! [`holds`] and [`span`] are its bounds, pure, shared with the host stand-in
//! (`nexus_driverkit::shared_ring::HostMem`).
//! OWNERS: @runtime
//! STATUS: Functional
//! PUBLIC API: SharedMem, holds(), within(), span(); OS: MappedMem::{map, of_dma, runs, handle, refused}
//! TEST_COVERAGE: `tests` below (the bounds); the ring's host tests in nexus-driverkit; every
//!   QEMU lane with a network device ring (RFC-0105)

/// Memory another process reads and writes concurrently. Offsets are bytes from the start of
/// the mapping; words are little-endian.
pub trait SharedMem {
    /// Bytes mapped. Constant for the life of the value.
    fn len(&self) -> usize;
    /// True for a mapping of no bytes.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The 4-aligned word at `at` (SeqCst); 0 when refused.
    fn load32(&self, at: usize) -> u32;
    /// Stores the 4-aligned word at `at` (SeqCst); no write when refused.
    fn store32(&self, at: usize, v: u32);
    /// Stores `v` and returns what the word held, as one step (SeqCst); 0 when refused.
    fn swap32(&self, at: usize, v: u32) -> u32;
    /// The 8-aligned word at `at` (SeqCst); 0 when refused.
    fn load64(&self, at: usize) -> u64;
    /// Stores the 8-aligned word at `at` (SeqCst); no write when refused.
    fn store64(&self, at: usize, v: u64);
    /// Copies `out.len()` bytes from `at`; bytes past the mapping are left as they were.
    fn read(&self, at: usize, out: &mut [u8]);
    /// Copies `src` to `at`; bytes past the mapping are not written.
    fn write(&self, at: usize, src: &[u8]);
}

/// A handle to a mapping is the mapping — `&M`, `Rc<M>`, `Arc<M>`: the rings of one object each
/// hold one, and the mapping ends with the last of them.
impl<P: core::ops::Deref> SharedMem for P
where
    P::Target: SharedMem,
{
    fn len(&self) -> usize {
        (**self).len()
    }
    fn load32(&self, at: usize) -> u32 {
        (**self).load32(at)
    }
    fn store32(&self, at: usize, v: u32) {
        (**self).store32(at, v)
    }
    fn swap32(&self, at: usize, v: u32) -> u32 {
        (**self).swap32(at, v)
    }
    fn load64(&self, at: usize) -> u64 {
        (**self).load64(at)
    }
    fn store64(&self, at: usize, v: u64) {
        (**self).store64(at, v)
    }
    fn read(&self, at: usize, out: &mut [u8]) {
        (**self).read(at, out)
    }
    fn write(&self, at: usize, src: &[u8]) {
        (**self).write(at, src)
    }
}

/// Whether a `width`-byte word at `at` lies inside `len` bytes and is aligned to its width.
pub const fn holds(len: usize, at: usize, width: usize) -> bool {
    width != 0 && at.is_multiple_of(width) && at <= len && len - at >= width
}

/// Whether the `n` bytes from `at` lie inside `len` bytes — a RANGE, any offset, any length
/// (cache maintenance of a frame). Not [`holds`]: a word's alignment is no range's business
/// (board 2026-12-15: the word predicate refused two of three receive buffers and nearly every
/// frame, so no `cbo` ran and the device and the CPU read different bytes).
pub const fn within(len: usize, at: usize, n: usize) -> bool {
    n != 0 && at <= len && len - at >= n
}

/// How many of `want` bytes from `at` lie inside `len` bytes (0 at or past the end).
pub const fn span(len: usize, at: usize, want: usize) -> usize {
    if at >= len {
        0
    } else if want < len - at {
        want
    } else {
        len - at
    }
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub use mapped::MappedMem;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod mapped {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use super::{holds, span, within, SharedMem};
    use crate::{page_flags, AbiError, DmaRun, DmaVmo, Handle, SysResult};

    /// What keeps the mapping alive and what ends it.
    enum Backing {
        /// An object another task made: unmapped and its capability closed at drop.
        Vmo(Handle),
        /// This task's own DMA object: it unmaps and destroys itself when dropped with us.
        Dma(DmaVmo),
    }

    /// A shared object mapped read-write in this task, reachable only through [`SharedMem`].
    /// The value owns the mapping: it lives exactly as long as the value.
    pub struct MappedMem {
        base: usize,
        len: usize,
        backing: Backing,
        refused: AtomicU32,
    }

    impl MappedMem {
        /// The first `len` bytes (page-rounded) of the object `vmo` this task holds. Takes the
        /// capability: it is closed with the mapping, or here when the map is refused (a
        /// read-only alias, a range past the object). The caller bounds `len` (`cap_query`).
        pub fn map(vmo: Handle, len: usize) -> SysResult<Self> {
            let Some(len) = len.checked_next_multiple_of(4096).filter(|l| *l != 0) else {
                let _ = crate::cap_close(vmo);
                return Err(AbiError::InvalidArgument);
            };
            let flags = page_flags::VALID | page_flags::USER | page_flags::READ | page_flags::WRITE;
            match crate::vm_map(vmo, 0, len, flags) {
                Ok(base) => {
                    Ok(Self { base, len, backing: Backing::Vmo(vmo), refused: AtomicU32::new(0) })
                }
                Err(err) => {
                    let _ = crate::cap_close(vmo);
                    Err(err)
                }
            }
        }

        /// The object a driver made for its device, shared from now on. Takes it by value: the
        /// mapping must outlive every access, and no `&[u8]` view of it may exist beside a peer
        /// that writes. The device's runs and the capability stay reachable here.
        pub fn of_dma(dma: DmaVmo) -> Self {
            let (base, len) = {
                let bytes = dma.bytes();
                (bytes.as_ptr() as usize, bytes.len())
            };
            Self { base, len, backing: Backing::Dma(dma), refused: AtomicU32::new(0) }
        }

        /// What the device is programmed with (empty for an object mapped with [`Self::map`]).
        pub fn runs(&self) -> &[DmaRun] {
            match &self.backing {
                Backing::Vmo(_) => &[],
                Backing::Dma(dma) => dma.runs(),
            }
        }

        /// The object's capability in this task (to `cap_clone` for the peer).
        pub fn handle(&self) -> Handle {
            match &self.backing {
                Backing::Vmo(vmo) => *vmo,
                Backing::Dma(dma) => dma.handle(),
            }
        }

        /// Accesses refused or clamped so far (wrapping). Not 0 = a bug in the caller's bounds.
        pub fn refused(&self) -> u32 {
            self.refused.load(Ordering::Relaxed)
        }

        /// Writes `len` bytes at `at` back (`cbo.clean`, `block` = the device's cache block):
        /// the device reads them next — a frame the stack wrote, for a non-coherent DMA master.
        /// A range outside the mapping is refused (counted), never touched.
        pub fn clean(&self, at: usize, len: usize, block: usize) {
            if within(self.len, at, len) {
                crate::syscall::dma::cache_clean_mapped(self.base + at, len, block);
            } else {
                self.refuse();
            }
        }

        /// Writes `len` bytes at `at` back and drops them (`cbo.flush`): the device writes them,
        /// or wrote them and the CPU reads next. Bounds as [`Self::clean`].
        pub fn flush(&self, at: usize, len: usize, block: usize) {
            if within(self.len, at, len) {
                crate::syscall::dma::cache_flush_mapped(self.base + at, len, block);
            } else {
                self.refuse();
            }
        }

        fn refuse(&self) {
            self.refused.fetch_add(1, Ordering::Relaxed);
        }

        /// The address of the `width`-byte word at `at`: inside the mapping and aligned.
        fn word(&self, at: usize, width: usize) -> Option<usize> {
            let addr = self.base.wrapping_add(at);
            if holds(self.len, at, width) && addr % width == 0 {
                Some(addr)
            } else {
                self.refuse();
                None
            }
        }

        fn word32(&self, at: usize) -> Option<&AtomicU32> {
            let addr = self.word(at, 4)?;
            // SAFETY: `addr..addr + 4` lies inside this value's read-write mapping, which stays
            // mapped until drop (the borrow ties the reference to `self`), and is 4-aligned —
            // both checked by `word`. The peer may write the word at any time; an atomic is the
            // type for exactly that, and every access through it is one atomic instruction.
            Some(unsafe { &*(addr as *const AtomicU32) })
        }

        fn word64(&self, at: usize) -> Option<&AtomicU64> {
            let addr = self.word(at, 8)?;
            // SAFETY: as `word32`, for 8 bytes, 8-aligned.
            Some(unsafe { &*(addr as *const AtomicU64) })
        }
    }

    impl SharedMem for MappedMem {
        fn len(&self) -> usize {
            self.len
        }

        fn load32(&self, at: usize) -> u32 {
            self.word32(at).map_or(0, |w| u32::from_le(w.load(Ordering::SeqCst)))
        }

        fn store32(&self, at: usize, v: u32) {
            if let Some(w) = self.word32(at) {
                w.store(v.to_le(), Ordering::SeqCst);
            }
        }

        fn swap32(&self, at: usize, v: u32) -> u32 {
            self.word32(at).map_or(0, |w| u32::from_le(w.swap(v.to_le(), Ordering::SeqCst)))
        }

        fn load64(&self, at: usize) -> u64 {
            self.word64(at).map_or(0, |w| u64::from_le(w.load(Ordering::SeqCst)))
        }

        fn store64(&self, at: usize, v: u64) {
            if let Some(w) = self.word64(at) {
                w.store(v.to_le(), Ordering::SeqCst);
            }
        }

        fn read(&self, at: usize, out: &mut [u8]) {
            let n = span(self.len, at, out.len());
            if n != out.len() {
                self.refuse();
            }
            let mut i = 0;
            while i < n {
                // `at + i < len` (from `span`), so the address is inside the mapping.
                let addr = self.base + at + i;
                if addr % 8 == 0 && n - i >= 8 {
                    // SAFETY: `addr..addr + 8` lies inside this value's mapping (`at + i + 8 <=
                    // at + n <= len`) and is 8-aligned. Volatile: the peer decides the value;
                    // the copy lands in private memory and is what the caller parses.
                    let word = unsafe { (addr as *const u64).read_volatile() };
                    out[i..i + 8].copy_from_slice(&word.to_ne_bytes());
                    i += 8;
                } else {
                    // SAFETY: `at + i < len`: one byte inside this value's mapping.
                    out[i] = unsafe { (addr as *const u8).read_volatile() };
                    i += 1;
                }
            }
        }

        fn write(&self, at: usize, src: &[u8]) {
            let n = span(self.len, at, src.len());
            if n != src.len() {
                self.refuse();
            }
            let mut i = 0;
            while i < n {
                // `at + i < len` (from `span`), so the address is inside the mapping.
                let addr = self.base + at + i;
                if addr % 8 == 0 && n - i >= 8 {
                    let mut word = [0u8; 8];
                    word.copy_from_slice(&src[i..i + 8]);
                    // SAFETY: `addr..addr + 8` lies inside this value's read-write mapping
                    // (`at + i + 8 <= at + n <= len`) and is 8-aligned; a volatile write.
                    unsafe { (addr as *mut u64).write_volatile(u64::from_ne_bytes(word)) };
                    i += 8;
                } else {
                    // SAFETY: `at + i < len`: one byte inside this value's read-write mapping.
                    unsafe { (addr as *mut u8).write_volatile(src[i]) };
                    i += 1;
                }
            }
        }
    }

    impl Drop for MappedMem {
        fn drop(&mut self) {
            if let Backing::Vmo(vmo) = self.backing {
                let _ = crate::vm_unmap(self.base, self.len);
                let _ = crate::cap_close(vmo);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{holds, span, within};

    /// The board's case (2026-12-15): 2048-byte buffers after a 4 KiB header, armed for 1536
    /// bytes — the word predicate passed one buffer in three (6144 = 4 x 1536) and refused the
    /// rest (8192), and refused nearly every frame of its own length.
    #[test]
    fn a_maintenance_range_at_any_offset_and_length_is_within() {
        assert!(holds(4 << 20, 4096 + 2048, 1536), "the one buffer in three that passed");
        assert!(!holds(4 << 20, 4096 + 2 * 2048, 1536), "the defect: a word's alignment");
        assert!(!holds(4 << 20, 4096 + 2048, 590), "a frame of its own length");
        assert!(within(4 << 20, 4096 + 2 * 2048, 1536) && within(4 << 20, 4096 + 2048, 590));
        assert!(within(4096, 7, 59), "odd offset, odd length");
        assert!(within(4096, 0, 4096) && within(4096, 4095, 1));
    }

    #[test]
    fn test_reject_maintenance_range_outside_the_mapping() {
        assert!(!within(4096, 4090, 7), "the end past the mapping");
        assert!(!within(4096, 4097, 1), "beyond the end");
        assert!(!within(4096, usize::MAX - 3, 8), "no wrap");
        assert!(!within(4096, 0, 0) && !within(0, 0, 1), "nothing to maintain");
    }

    #[test]
    fn a_word_inside_the_mapping_and_aligned_is_held() {
        assert!(holds(4096, 0, 4) && holds(4096, 4092, 4) && holds(4096, 4088, 8));
        assert!(holds(8, 0, 8) && holds(4, 0, 4));
    }

    #[test]
    fn test_reject_a_word_outside_the_mapping_or_unaligned() {
        assert!(!holds(4096, 4096, 4), "one past the end");
        assert!(!holds(4096, 4094, 4) && !holds(4096, 2, 4), "unaligned");
        assert!(!holds(4096, 4092, 8), "an 8-byte word at a 4-aligned offset");
        assert!(!holds(6, 4, 4), "the word's tail leaves the mapping");
        assert!(!holds(4096, usize::MAX - 3, 4), "no wrap");
        assert!(!holds(0, 0, 4) && !holds(4096, 0, 0));
    }

    #[test]
    fn test_reject_a_copy_past_the_mapping_is_clamped() {
        assert_eq!(span(4096, 0, 4096), 4096);
        assert_eq!(span(4096, 4090, 16), 6, "clamped to the end");
        assert_eq!(span(4096, 4096, 1), 0, "at the end");
        assert_eq!(span(4096, usize::MAX, usize::MAX), 0, "no wrap");
    }
}
