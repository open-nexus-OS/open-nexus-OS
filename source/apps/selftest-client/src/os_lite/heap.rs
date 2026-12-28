// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the runtime heap proof (TASK-0352 P8, TASK-0111 P0; ADR-0093, ADR-0118). A service's
//! heap is no fixed region: it grows with its use, and a request of 1 MiB or more is a mapping of
//! its own over a lazy object — reserving it costs nothing, a page costs the pool once it is
//! touched, and its free gives the mapping back. This client declared no heap size and allocates
//! 32 MiB, touches every page and frees it; its own resident bytes say what it cost (the pages
//! touched, no more) and what came back. (The pool's free count said it before; it is everybody's
//! number — on the board, 2026-11-11, an app exited during the touch and its returned frames
//! failed this proof.)
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — mmio phase, `SELFTEST: heap 32m ok (`.

extern crate alloc;

/// What the allocation proved.
pub(crate) struct HeapProof {
    /// Bytes allocated and touched.
    pub bytes: u64,
    /// Frames the touch committed to this address space (its resident bytes during minus before).
    pub committed_pages: u64,
    /// The free gave the block back: the process is charged and holds what it did before.
    pub given_back: bool,
}

/// 32 MiB from the heap, every page touched: the frames it cost this address space are the pages
/// touched, within a tenth (the allocator's own words). Freed, its bytes are the kernel's again:
/// neither the charge nor the resident bytes keep a tenth of it. Nothing another task does moves
/// the numbers.
pub(crate) fn heap_32m_probe() -> core::result::Result<HeapProof, ()> {
    const BYTES: usize = 32 * 1024 * 1024;
    const PAGE: usize = 4096;
    let before = nexus_abi::mm_stats().map_err(|_| ())?;
    let mut block: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    block.try_reserve_exact(BYTES).map_err(|_| ())?;
    block.resize(BYTES, 0);
    for page in (0..BYTES).step_by(PAGE) {
        // SAFETY: `page` is inside the vector's `BYTES` initialised bytes.
        unsafe { core::ptr::write_volatile(block.as_mut_ptr().add(page), 0xA5) };
    }
    let during = nexus_abi::mm_stats().map_err(|_| ())?;
    drop(block);
    let after = nexus_abi::mm_stats().map_err(|_| ())?;
    let kept = |after: u64, before: u64| after.saturating_sub(before) > BYTES as u64 / 10;
    let given_back = !kept(after.own_rss_bytes, before.own_rss_bytes)
        && !kept(after.own_charged_bytes, before.own_charged_bytes);
    let committed_pages = during.own_rss_bytes.saturating_sub(before.own_rss_bytes) / PAGE as u64;
    let pages = (BYTES / PAGE) as u64;
    if committed_pages < pages * 9 / 10 || committed_pages > pages * 11 / 10 || !given_back {
        return Err(());
    }
    Ok(HeapProof { bytes: BYTES as u64, committed_pages, given_back })
}
