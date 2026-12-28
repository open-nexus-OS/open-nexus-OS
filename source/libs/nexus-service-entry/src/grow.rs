// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the heap's growth RULE (TASK-0111 P0, ADR-0118) — pure arithmetic, no memory: how
//! large the next growth extent is, what is tried after a refusal, and which requests get a
//! mapping of their own.
//!
//! THE RULE: the heap doubles. A request that does not fit the newest extent asks for
//! `max(need_len, total)` bytes — `need_len` the smallest extent that holds the request behind
//! its own header, `total` the bytes of every growth extent so far. A refused step is halved
//! until it is granted or the request's own `need_len` was refused too; then the allocation
//! fails. So each grant near a limit takes more than half of what was left, and
//! [`GROWTH_SLOTS`] extents cover the whole user window twice over.
//!
//! A request of [`DIRECT_MIN`] bytes or more (page alignment at most) is not the growth
//! extents' at all: [`direct_len`] gives it a mapping of its own, unmapped at its free. ONE
//! function for both paths, like `freelist::class_for`.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (host)
//! ADR: docs/adr/0118-a-process-pays-for-the-memory-objects-it-creates-an-apps-limit-is-a-fact-of-its-birth.md

use crate::extents::GROWTH_SLOTS;

/// The kernel's page: what a mapping's length is a multiple of.
pub(crate) const PAGE: usize = 4096;

/// Extent 0, in `.bss`: the smallest growth step. A process that stays under it never asks
/// the kernel for memory, and the allocator exists before any call.
pub(crate) const FIRST_EXTENT: usize = 1 << 20;

/// From this size on a request (aligned to a page at most) gets its own mapping. Above the
/// largest per-frame block measured (469 544 B of layout), so no frame maps and unmaps.
pub(crate) const DIRECT_MIN: usize = 1 << 20;

/// The user half of the address space (ADR-0093): what doubling has to be able to reach.
pub(crate) const USER_WINDOW: usize = 0x40_0000_0000;

// Doubling reaches the whole window in half the slots; the other half is for halved steps.
const _: () = assert!((FIRST_EXTENT << (GROWTH_SLOTS / 2)) >= USER_WINDOW);

/// One bitmap bit per 16 bytes: a mapped extent's first `len / 128` bytes are its bitmap.
pub(crate) const fn header_len(len: usize) -> usize {
    len / 128
}

/// The smallest mapped extent that serves `size` bytes aligned to `align` behind its header:
/// a multiple of [`PAGE`], at least [`FIRST_EXTENT`]. `None`: no such length exists.
pub(crate) fn need_len(size: usize, align: usize) -> Option<usize> {
    // The cursor behind a header sits on the 16-byte grid; aligning it further costs at most
    // `align - 16` bytes.
    let want = size.checked_add(align.saturating_sub(crate::freelist::BLOCK_ALIGN))?;
    // The smallest `len` with `len - len / 128 >= want` is about `want * 128 / 127`.
    let raw = want.checked_add(want / 127)?.checked_add(PAGE - 1)?;
    let mut len = (raw & !(PAGE - 1)).max(FIRST_EXTENT);
    while len - header_len(len) < want {
        len = len.checked_add(PAGE)?;
    }
    Some(len)
}

/// The first step for a request that needs `need_len` when the growth extents hold `total`.
pub(crate) fn first_step(need_len: usize, total: usize) -> usize {
    need_len.max(total & !(PAGE - 1))
}

/// The step after a refused `step`: half of it, never below `need_len`. `None`: `need_len`
/// itself was refused — the allocation fails.
pub(crate) fn next_step(step: usize, need_len: usize) -> Option<usize> {
    (step > need_len).then(|| ((step / 2) & !(PAGE - 1)).max(need_len))
}

/// The length of the mapping a request gets for itself, or `None` for one the growth extents
/// serve: smaller than [`DIRECT_MIN`], or aligned beyond a page.
///
/// ONE function for both paths: `alloc` maps this length and `dealloc` unmaps the same one,
/// from the same layout.
pub(crate) fn direct_len(size: usize, align: usize) -> Option<usize> {
    if size < DIRECT_MIN || align > PAGE {
        return None;
    }
    size.checked_add(PAGE - 1).map(|s| s & !(PAGE - 1)).filter(|&s| s <= isize::MAX as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps tried for a request when every one is refused.
    fn steps(need: usize, total: usize) -> Vec<usize> {
        let mut out = vec![first_step(need, total)];
        while let Some(next) = next_step(out[out.len() - 1], need) {
            out.push(next);
        }
        out
    }

    #[test]
    fn growth_doubles_the_heap_and_never_asks_less_than_the_request() {
        // A small request: the heap doubles, 1 → 2 → 4 → … MiB.
        let need = need_len(64, 16).expect("len");
        assert_eq!(need, FIRST_EXTENT);
        let mut total = FIRST_EXTENT;
        for _ in 0..12 {
            let step = first_step(need, total);
            assert_eq!(step, total, "the step is the heap so far");
            total += step;
        }
        assert_eq!(total, FIRST_EXTENT << 12);
        // A request larger than the heap so far: its own length, and that length holds it
        // behind the header — at every size around the points where rounding could cut short.
        for size in [1, 2064, 262_144, 1_040_384, 1_040_400, 1_048_576, 2_080_864, 5 << 20] {
            for align in [1, 16, 64, 4096, 1 << 16] {
                let len = need_len(size, align).expect("len");
                assert_eq!(len % PAGE, 0);
                assert!(len >= FIRST_EXTENT);
                let usable = len - header_len(len);
                assert!(usable >= size + align.saturating_sub(16), "{size:#x}/{align:#x}");
                assert!(first_step(len, FIRST_EXTENT) >= len);
                assert_eq!(header_len(len) % 16, 0, "the cursor starts on the grid");
            }
        }
        assert_eq!(need_len(usize::MAX - 8, 16), None, "no extent holds it");
    }

    #[test]
    fn a_refused_step_halves_down_to_the_request() {
        let mib = 1 << 20;
        assert_eq!(steps(mib, 8 * mib), [8 * mib, 4 * mib, 2 * mib, mib]);
        assert_eq!(steps(3 * mib, 8 * mib), [8 * mib, 4 * mib, 3 * mib], "never below it");
        assert_eq!(steps(mib, mib), [mib], "the request's own length is the last one tried");
        assert_eq!(steps(16 * mib, mib), [16 * mib]);
        // Every step is a mapping's length.
        for step in steps(mib + PAGE, 7 * mib + PAGE) {
            assert_eq!(step % PAGE, 0);
            assert!(step >= mib + PAGE);
        }
        // A granted half after a refused whole is more than half of what was left.
        let (refused, granted) = (8 * mib, next_step(8 * mib, mib).expect("half"));
        assert!(granted * 2 >= refused);
    }

    #[test]
    fn the_slots_cover_the_user_window() {
        let mut total = FIRST_EXTENT;
        let mut taken = 1;
        while total < USER_WINDOW {
            total += first_step(FIRST_EXTENT, total);
            taken += 1;
        }
        assert!(taken <= GROWTH_SLOTS / 2 + 1, "doubling took {taken} slots");
    }

    #[test]
    fn direct_len_is_one_rule_for_alloc_and_free() {
        assert_eq!(direct_len(DIRECT_MIN - 1, 8), None, "below the line: the growth extents'");
        assert_eq!(direct_len(DIRECT_MIN, 8), Some(DIRECT_MIN));
        assert_eq!(direct_len(DIRECT_MIN + 1, 4096), Some(DIRECT_MIN + PAGE));
        assert_eq!(direct_len(8 << 20, 8192), None, "aligned beyond a page: the extents'");
        assert_eq!(direct_len(usize::MAX - 100, 8), None, "no layout once rounded");
        // The answer depends on the layout alone — the same at the free as at the allocation —
        // and a direct size never has a class.
        for size in [DIRECT_MIN, DIRECT_MIN + 17, 64 << 20] {
            assert_eq!(direct_len(size, 16), direct_len(size, 16));
            assert_eq!(crate::freelist::class_for(size, 16), None);
            assert_eq!(direct_len(size, 16).map(|len| len % PAGE), Some(0));
        }
    }
}
