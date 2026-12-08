// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host proofs for [`crate::va_space`] (RFC-0085) — the tests that would
//! catch a WRONG design, not merely exercise a correct one. Un-gated
//! sibling module (the `image_allocs` family), so `cargo test -p neuron`
//! runs every one of them on the host.

use crate::va_space::{
    superpage_plan, MapChunk, RegionKind, VaError, VaRegion, VaSpace, SUPERPAGE,
};

const PAGE: usize = 4096;
/// A small test window: policy code takes the window as data, so the tests
/// need no 768 MiB pretend-space. 0x10_0000 base, 64 MiB long.
const BASE: usize = 0x10_0000;
const LEN: usize = 64 * 1024 * 1024;

fn space() -> VaSpace {
    VaSpace::new(BASE, LEN)
}

fn vmo(va: usize, len: usize, pa: usize) -> VaRegion {
    VaRegion {
        va,
        len,
        pa,
        flags: 0xF,
        kind: RegionKind::Vmo,
        vmo: 0,
        offset: 0,
        lazy: false,
        unsettled: false,
    }
}

/// TASK-0333 6b-1 (ADR-0077): a fault resolves the region that contains its address.
#[test]
fn find_names_the_region_that_contains_an_address() {
    let mut s = space();
    s.insert(vmo(BASE + 4 * PAGE, 2 * PAGE, 0x8000_0000)).unwrap();
    s.insert(vmo(BASE, 2 * PAGE, 0x9000_0000)).unwrap();
    assert_eq!(s.find(BASE).map(|r| r.pa), Some(0x9000_0000));
    assert_eq!(s.find(BASE + 2 * PAGE - 1).map(|r| r.pa), Some(0x9000_0000));
    assert_eq!(s.find(BASE + 2 * PAGE), None, "the gap between regions");
    assert_eq!(s.find(BASE + 5 * PAGE + 7).map(|r| r.pa), Some(0x8000_0000));
    assert_eq!(s.find(BASE + 6 * PAGE), None, "one past the last region");
    assert_eq!(s.find(BASE - 1), None, "below the first region");
}

/// A lazy region is kernel property over an object, merges with nothing and guards no physical
/// range — it has none.
#[test]
fn a_lazy_region_is_recorded_unmergeable_and_guards_no_physical_range() {
    let mut s = space();
    s.record_lazy(0x2000_0000, 4 * PAGE, 0x7, 9).unwrap();
    let r = s.find(0x2000_0000 + PAGE).expect("recorded");
    assert_eq!((r.kind, r.vmo, r.offset, r.lazy, r.pa), (RegionKind::Fixed, 9, 0, true, 0));
    assert!(!s.any_backed_by(0, PAGE), "no physical base, no physical guard");
    // A fixed record right after it with a pa that would look contiguous stays its own region.
    s.record_fixed(0x2000_0000 + 4 * PAGE, PAGE, 4 * PAGE, 0x7);
    assert_eq!(s.region_count(), 2);
    assert_eq!(s.peek_exact(0x2000_0000, 4 * PAGE), Err(VaError::FixedRegion), "not unmappable");
}

#[test]
fn test_reject_a_lazy_record_without_an_object_or_over_another_region() {
    let mut s = space();
    assert_eq!(s.record_lazy(0x2000_0000, PAGE, 0x7, 0), Err(VaError::BadInput));
    s.record_lazy(0x2000_0000, 2 * PAGE, 0x7, 3).unwrap();
    assert_eq!(s.record_lazy(0x2000_0000 + PAGE, PAGE, 0x7, 4), Err(VaError::Occupied));
    assert_eq!(s.region_count(), 1);
}

/// TASK-0333 6a (RFC-0100 §1): the objects a space maps, each once, the object-less regions
/// (MMIO, kernel-placed: `vmo == 0`) left out — what a reap may free once the space is gone.
#[test]
fn vmo_ids_names_each_mapped_object_once_and_no_object_less_region() {
    let mut s = space();
    let mut a = vmo(BASE, 2 * PAGE, 0x8000_0000);
    a.vmo = 7;
    s.insert(a).unwrap();
    let mut b = vmo(BASE + 2 * PAGE, PAGE, 0x8010_0000);
    b.vmo = 7;
    s.insert(b).unwrap();
    let mut c = vmo(BASE + 3 * PAGE, PAGE, 0x8020_0000);
    c.vmo = 9;
    s.insert(c).unwrap();
    s.insert(vmo(BASE + 4 * PAGE, PAGE, 0x8030_0000)).unwrap();
    let mut ids = Vec::new();
    s.vmo_ids(&mut ids);
    assert_eq!(ids, vec![7, 9]);
}

/// A reader in steps (a usage read holds the space for a few regions at a time): resuming
/// behind the last region read, it reads each region that stays exactly once — whatever is
/// unmapped before it, mapped behind it, or was the one it stopped at.
#[test]
fn a_read_in_steps_reads_each_region_that_stays_once() {
    let mut s = space();
    for i in 0..6 {
        s.insert(vmo(BASE + 2 * i * PAGE, PAGE, 0x8000_0000 + i * PAGE)).unwrap();
    }
    let mut read = Vec::new();
    let mut from = 0;
    let step = |s: &VaSpace, from: &mut usize, read: &mut Vec<usize>| {
        for region in s.regions_from(*from).iter().take(2) {
            read.push(region.va);
            *from = region.va + region.len;
        }
    };
    step(&s, &mut from, &mut read);
    // Between two holds: one read already goes, the one the reader would resume at goes, one
    // is mapped behind the reader and one before it.
    s.remove_exact(BASE, PAGE).unwrap();
    s.remove_exact(BASE + 4 * PAGE, PAGE).unwrap();
    s.insert(vmo(BASE + 5 * PAGE, PAGE, 0x9000_0000)).unwrap();
    s.insert(vmo(BASE + PAGE, PAGE, 0x9100_0000)).unwrap();
    step(&s, &mut from, &mut read);
    step(&s, &mut from, &mut read);
    step(&s, &mut from, &mut read);
    let at = |i: usize| BASE + i * PAGE;
    assert_eq!(read, vec![at(0), at(2), at(5), at(6), at(8), at(10)]);
    assert!(s.regions_from(from).is_empty());
    assert_eq!(s.regions_from(0).len(), s.regions().len());
}

/// ① Determinism: a fixed op sequence yields EXACT addresses, byte for byte.
/// This is the normative artifact — if first-fit, sorting, or the window
/// base ever change behavior, this fails before any boot does.
#[test]
fn golden_sequence_yields_exact_addresses() {
    let mut s = space();
    let a = s.find_hole(8 * PAGE, PAGE, 0).unwrap();
    assert_eq!(a, BASE);
    s.insert(vmo(a, 8 * PAGE, 0x8000_0000)).unwrap();

    let b = s.find_hole(4 * PAGE, PAGE, 0).unwrap();
    assert_eq!(b, BASE + 8 * PAGE);
    s.insert(vmo(b, 4 * PAGE, 0x8010_0000)).unwrap();

    let c = s.find_hole(SUPERPAGE, SUPERPAGE, 0).unwrap();
    assert_eq!(c, BASE + SUPERPAGE - (BASE % SUPERPAGE), "first 2M-aligned va past the tail");
    s.insert(vmo(c, SUPERPAGE, 0x8020_0000)).unwrap();
}

/// ② First-fit reuse — the anti-virgl-arena test. gpud's old slot allocator
/// was monotonic and never reused a released VA; the whole point of a real
/// allocator is that unmap gives the address back.
#[test]
fn unmapped_region_is_reused() {
    let mut s = space();
    let a = s.find_hole(16 * PAGE, PAGE, 0).unwrap();
    s.insert(vmo(a, 16 * PAGE, 0x8000_0000)).unwrap();
    let b = s.find_hole(16 * PAGE, PAGE, 0).unwrap();
    s.insert(vmo(b, 16 * PAGE, 0x8100_0000)).unwrap();
    assert_ne!(a, b);

    s.remove_exact(a, 16 * PAGE).unwrap();
    let c = s.find_hole(8 * PAGE, PAGE, 0).unwrap();
    assert_eq!(c, a, "a smaller mapping lands in the freed hole, lowest-first");
}

/// ③a Phase-aligned holes: the chosen va is 2 MiB-congruent with pa, which
/// is the precondition for superpage promotion.
#[test]
fn phase_aligned_hole_matches_pa_phase() {
    let mut s = space();
    // Occupy the window start so the hole search has to skip.
    s.insert(vmo(BASE, 3 * PAGE, 0x9000_0000)).unwrap();
    let pa = 0x8000_0000 + 5 * PAGE; // phase = 5 pages into a 2M frame
    let phase = pa & (SUPERPAGE - 1);
    let va = s.find_hole(4 * SUPERPAGE, SUPERPAGE, phase).unwrap();
    assert_eq!(va & (SUPERPAGE - 1), phase);
    assert!(va >= BASE + 3 * PAGE);
}

/// ③b The superpage plan tiles exactly: head + maximal 2M interior + tail,
/// no gap, no overlap — exhaustively over every page phase in a 2M frame.
#[test]
fn superpage_plan_tiles_exactly_for_every_phase() {
    let len = 8 * SUPERPAGE + 12 * PAGE;
    for phase_pages in 0..(SUPERPAGE / PAGE) {
        let off = phase_pages * PAGE;
        let va = 0x5000_0000 + off;
        let pa = 0x8000_0000 + off; // congruent by construction
        let chunks: [Option<MapChunk>; 3] = superpage_plan(va, pa, len);
        let mut cursor_va = va;
        let mut cursor_pa = pa;
        let mut super_bytes = 0;
        for chunk in chunks.into_iter().flatten() {
            assert_eq!(chunk.va, cursor_va, "no gap/overlap at phase {phase_pages}");
            assert_eq!(chunk.pa, cursor_pa);
            if chunk.superpage {
                assert_eq!(chunk.va % SUPERPAGE, 0);
                assert_eq!(chunk.pa % SUPERPAGE, 0);
                assert_eq!(chunk.len % SUPERPAGE, 0);
                super_bytes += chunk.len;
            }
            cursor_va += chunk.len;
            cursor_pa += chunk.len;
        }
        assert_eq!(cursor_va, va + len, "full coverage at phase {phase_pages}");
        // Maximality: interior superpages must cover every fully-contained
        // 2M frame.
        let head = if va % SUPERPAGE == 0 { 0 } else { SUPERPAGE - (va % SUPERPAGE) };
        let expected = ((len - head) / SUPERPAGE) * SUPERPAGE;
        assert_eq!(super_bytes, expected, "maximal promotion at phase {phase_pages}");
    }
}

/// ③c Incongruent va/pa never promote — a superpage over mismatched frames
/// would translate to the wrong physical pages.
#[test]
fn superpage_plan_refuses_incongruent_ranges() {
    let chunks = superpage_plan(0x5000_0000, 0x8000_0000 + PAGE, 8 * SUPERPAGE);
    let promoted = chunks.into_iter().flatten().any(|c| c.superpage);
    assert!(!promoted);
}

/// ④ Exhaustion leaves the allocator bit-identical: a refused map must not
/// perturb later decisions (determinism across failures).
#[test]
fn window_exhaustion_leaves_state_unchanged() {
    let mut s = space();
    let a = s.find_hole(LEN, PAGE, 0).unwrap();
    s.insert(vmo(a, LEN, 0x8000_0000)).unwrap();
    let before_count = s.region_count();

    assert!(s.find_hole(PAGE, PAGE, 0).is_none(), "window is full");
    assert_eq!(s.region_count(), before_count);
    // The allocator still answers the observability query correctly.
    assert_eq!(s.largest_free_hole(), 0);
}

/// ⑤ The 65th region is recorded — the table grew (ADR-0093) — and while the pool refuses, a
/// record that needs a growth is refused with NO phantom entry.
#[test]
fn the_table_grows_past_sixty_four_and_a_refused_growth_leaves_no_phantom() {
    let mut s = space();
    for i in 0..65 {
        let va = BASE + i * 2 * PAGE; // gaps, so no coalescing possibility
        s.insert(vmo(va, PAGE, 0x8000_0000 + i * PAGE)).unwrap();
    }
    assert_eq!((s.region_count(), s.peak_regions()), (65, 65));
    while s.region_count() < s.region_capacity() {
        let i = s.region_count();
        s.insert(vmo(BASE + i * 2 * PAGE, PAGE, 0x8000_0000 + i * PAGE)).unwrap();
    }
    let full = s.region_count();
    let overflow_va = BASE + full * 2 * PAGE;
    let refuses = crate::kheap::refusal::PoolRefuses::new();
    assert_eq!(s.insert(vmo(overflow_va, PAGE, 0x9000_0000)), Err(VaError::TableFull));
    assert_eq!((s.region_count(), s.peak_regions()), (full, full), "no phantom");
    drop(refuses);
    s.insert(vmo(overflow_va, PAGE, 0x9000_0000)).unwrap();
    assert_eq!(s.region_count(), full + 1);
}

/// ⑥ Bounded deterministic fuzz: after every op the invariant holds —
/// regions pairwise disjoint, sorted, kernel-chosen kinds in-window.
#[test]
fn fuzz_invariant_disjoint_sorted_in_window() {
    let mut s = space();
    let mut lcg: u64 = 0x2545_F491_4F6C_DD1D;
    let mut live: [Option<(usize, usize)>; 32] = [None; 32];
    for step in 0..2000 {
        lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = (lcg >> 33) as usize;
        let slot = r % live.len();
        match live[slot] {
            None => {
                let pages = 1 + (r >> 8) % 64;
                if let Some(va) = s.find_hole(pages * PAGE, PAGE, 0) {
                    s.insert(vmo(va, pages * PAGE, 0x8000_0000 + step * PAGE)).unwrap();
                    live[slot] = Some((va, pages * PAGE));
                }
            }
            Some((va, len)) => {
                s.remove_exact(va, len).unwrap();
                live[slot] = None;
            }
        }
        // Invariant walk after EVERY op.
        let mut prev_end = 0usize;
        for i in 0..s.region_count() {
            let (va, len) = s.region_at(i);
            assert!(va >= prev_end, "sorted + disjoint violated at step {step}");
            assert!(va >= BASE && va + len <= BASE + LEN, "in-window violated at step {step}");
            prev_end = va + len;
        }
    }
}

/// ⑦ Unmap discrimination: unknown va vs wrong length vs double-unmap.
#[test]
fn unmap_discriminates_not_found_and_len_mismatch() {
    let mut s = space();
    s.insert(vmo(BASE, 4 * PAGE, 0x8000_0000)).unwrap();

    assert_eq!(s.remove_exact(BASE + 16 * PAGE, PAGE), Err(VaError::NotFound));
    assert_eq!(s.remove_exact(BASE, 2 * PAGE), Err(VaError::LenMismatch));
    assert!(s.remove_exact(BASE, 4 * PAGE).is_ok());
    assert_eq!(s.remove_exact(BASE, 4 * PAGE), Err(VaError::NotFound), "double unmap");
}

/// TASK-0330 P3: an unmap's first step leaves the region recorded and stops its filling — a
/// fault of another thread before the forget finds nothing lazy there.
#[test]
fn a_region_being_unmapped_stays_recorded_and_is_filled_no_more() {
    let mut s = space();
    let lazy = VaRegion { vmo: 7, lazy: true, pa: 0, ..vmo(BASE, 4 * PAGE, 0) };
    s.insert(lazy).unwrap();
    assert_eq!(s.find(BASE + PAGE).map(|r| r.lazy), Some(true));

    assert_eq!(s.begin_unmap(BASE, 4 * PAGE), Ok(lazy), "answers the region as it was");
    let closing = s.find(BASE + PAGE).expect("its va is not free yet");
    assert_eq!((closing.unsettled, closing.vmo, closing.len), (true, 7, 4 * PAGE));
    let mut ids = Vec::new();
    s.vmo_ids(&mut ids);
    assert_eq!(ids, vec![7], "the object is still named until the forget");
    assert!(!s.any_backed_by(0, PAGE), "a lazy region going away still has no physical base");
    assert_eq!(s.remove_exact(BASE, 4 * PAGE).map(|r| r.vmo), Ok(7));
    assert_eq!(s.find(BASE + PAGE), None);
}

/// Two threads unmap one region: the second is refused at its first step, so its forget never
/// runs — it would take whatever a third thread mapped at this va after the first one's.
#[test]
fn test_reject_a_second_unmap_of_a_region_going_away() {
    let mut s = space();
    s.insert(vmo(BASE, 4 * PAGE, 0x8000_0000)).unwrap();
    assert!(s.begin_unmap(BASE, 4 * PAGE).is_ok());
    assert_eq!(s.begin_unmap(BASE, 4 * PAGE), Err(VaError::NotFound));
    assert!(s.remove_exact(BASE, 4 * PAGE).is_ok(), "the first one's forget");
    // The va is free again, and what is mapped there now is a region of its own.
    s.insert(vmo(BASE, 4 * PAGE, 0x9000_0000)).unwrap();
    assert_eq!(s.begin_unmap(BASE, 4 * PAGE).map(|r| r.pa), Ok(0x9000_0000));
}

/// TASK-0330 P10: a map writes its leaves in steps, the space free between them. Until the
/// region settles no unmap takes it — its forget would leave the leaves the map writes after it.
#[test]
fn test_reject_an_unmap_of_a_region_still_being_mapped() {
    let mut s = space();
    s.insert(VaRegion { unsettled: true, ..vmo(BASE, 4 * PAGE, 0x8000_0000) }).unwrap();
    assert_eq!(s.begin_unmap(BASE, 4 * PAGE), Err(VaError::NotFound));
    assert_eq!(s.settle(BASE, 2 * PAGE), Err(VaError::NotFound), "not this region");
    assert_eq!(s.settle(BASE, 4 * PAGE), Ok(()));
    assert_eq!(s.settle(BASE, 4 * PAGE), Err(VaError::NotFound), "settled once");
    assert_eq!(s.begin_unmap(BASE, 4 * PAGE).map(|r| r.unsettled), Ok(false));
}

/// The leaves `superpage_plan` names for a run, as `(va, pa, superpage)`.
fn leaves(va: usize, pa: usize, len: usize) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    for chunk in superpage_plan(va, pa, len).into_iter().flatten() {
        let step = if chunk.superpage { SUPERPAGE } else { PAGE };
        for off in (0..chunk.len).step_by(step) {
            out.push((chunk.va + off, chunk.pa + off, chunk.superpage));
        }
    }
    out
}

/// A run mapped in steps gets the leaves it gets in one piece — every superpage whole — and
/// no step is longer than its budget.
#[test]
fn a_map_in_steps_writes_the_leaves_of_the_one_plan() {
    use crate::va_space::map_step;
    let pa0 = 0x8000_0000usize;
    for (va, pa, len) in [
        (0x5000_0000, pa0, 8 * SUPERPAGE),
        (0x5000_0000 + 3 * PAGE, pa0 + 3 * PAGE, 3 * SUPERPAGE + 5 * PAGE),
        (0x5000_0000 + 3 * PAGE, pa0 + 3 * PAGE, SUPERPAGE),
        (0x5000_0000, pa0 + PAGE, 2 * SUPERPAGE),
        (0x5000_0000 + 500 * PAGE, pa0 + 500 * PAGE, 700 * PAGE),
        (0x5000_0000, pa0, 7 * PAGE),
    ] {
        for budget in [1, 7, 128, 4096] {
            let (mut at, mut stepped) = (0usize, Vec::new());
            while at < len {
                let bytes = map_step(va + at, pa + at, len - at, budget);
                assert!(bytes > 0 && bytes % PAGE == 0 && bytes <= len - at);
                let one_span = bytes == SUPERPAGE && leaves(va + at, pa + at, bytes).len() == 1;
                assert!(bytes <= budget * PAGE || one_span, "va={va:#x} budget={budget}");
                stepped.extend(leaves(va + at, pa + at, bytes));
                at += bytes;
            }
            assert_eq!(stepped, leaves(va, pa, len), "va={va:#x} pa={pa:#x} len={len:#x}");
        }
    }
}

#[test]
fn test_reject_begin_unmap_of_what_is_not_one_unmappable_region() {
    let mut s = space();
    s.insert(VaRegion { vmo: 7, lazy: true, pa: 0, ..vmo(BASE, 4 * PAGE, 0) }).unwrap();
    assert_eq!(s.begin_unmap(BASE + 16 * PAGE, PAGE), Err(VaError::NotFound));
    assert_eq!(s.begin_unmap(BASE, 2 * PAGE), Err(VaError::LenMismatch));
    assert_eq!(s.begin_unmap(BASE + 1, PAGE), Err(VaError::BadInput));
    assert_eq!(s.find(BASE).map(|r| r.unsettled), Some(false), "a refusal changes nothing");
}

/// RFC-0124 §4: a thread's stack is the kernel's — userspace neither unmaps nor forgets it, its
/// lowest page is the guard, and only the kernel's release takes it down, once.
#[test]
fn test_reject_a_user_unmap_of_a_thread_stack() {
    let mut s = space();
    let stack = VaRegion { kind: RegionKind::Stack, vmo: 7, lazy: true, ..vmo(BASE, 5 * PAGE, 0) };
    s.insert(stack).unwrap();
    assert!(stack.guards(BASE) && stack.guards(BASE + PAGE - 1), "the lowest page");
    assert!(!stack.guards(BASE + PAGE), "the stack above it is filled on touch");
    assert!(!vmo(BASE, PAGE, 0).guards(BASE), "no other kind has a guard");
    assert_eq!(s.begin_unmap(BASE, 5 * PAGE), Err(VaError::FixedRegion));
    assert_eq!(s.remove_exact(BASE, 5 * PAGE), Err(VaError::FixedRegion));
    assert_eq!(s.find_hole(PAGE, PAGE, 0), Some(BASE + 5 * PAGE), "the guard's va is taken");
    assert_eq!(s.begin_stack_release(BASE, 4 * PAGE), Err(VaError::NotFound));
    assert_eq!(s.begin_stack_release(BASE, 5 * PAGE).map(|r| r.vmo), Ok(7));
    assert_eq!(s.begin_stack_release(BASE, 5 * PAGE), Err(VaError::NotFound), "once");
    assert_eq!(s.remove_exact(BASE, 5 * PAGE).map(|r| r.vmo), Ok(7));
    // The release is a stack's alone.
    s.insert(VaRegion { vmo: 8, lazy: true, ..vmo(BASE, PAGE, 0) }).unwrap();
    assert_eq!(s.begin_stack_release(BASE, PAGE), Err(VaError::NotFound));
}

/// ⑧ The invariant's negative test: a caller-chosen (fixed) VA inside the
/// managed window is refused — that is what keeps the hole-finder sound
/// without ever consulting the page table.
#[test]
fn fixed_map_into_managed_window_is_refused() {
    let s = space();
    assert_eq!(s.admits_fixed(BASE + PAGE, PAGE), Err(VaError::Occupied));
    // Straddling the window boundary is refused too.
    assert_eq!(s.admits_fixed(BASE - PAGE, 4 * PAGE), Err(VaError::Occupied));
    // Clear of the window: admitted.
    assert!(s.admits_fixed(0x2000_0000, 4 * PAGE).is_ok());
}

/// ⑨ Fixed-record coalescing: a page-by-page legacy loop collapses into one
/// record; differing flags break the chain; overflow counts.
#[test]
fn fixed_records_coalesce_and_overflow_counts() {
    let mut s = space();
    for page in 0..1000 {
        s.record_fixed(0x2000_0000 + page * PAGE, PAGE, 0x9000_0000 + page * PAGE, 0x7);
    }
    assert_eq!(s.region_count(), 1, "1000-page loop = ONE record");

    // A flag change starts a new record.
    s.record_fixed(0x2000_0000 + 1000 * PAGE, PAGE, 0x9000_0000 + 1000 * PAGE, 0x3);
    assert_eq!(s.region_count(), 2);

    // Fill the table to its capacity with scattered fixed records; then the pool refuses the
    // growth the next one needs: counted.
    let mut i = 0;
    while s.region_count() < s.region_capacity() {
        s.record_fixed(0x3000_0000 + i * 4 * PAGE, PAGE, 0xA000_0000 + i * PAGE, 0x7);
        i += 1;
    }
    let before = s.untracked_fixed();
    let _refuses = crate::kheap::refusal::PoolRefuses::new();
    s.record_fixed(0x4000_0000, PAGE, 0xB000_0000, 0x7);
    assert_eq!(s.untracked_fixed(), before + 1, "overflow is counted, never forgotten");
}

/// ⑩ The vmo_destroy guard: live while mapped, clear after unmap; Fixed
/// regions never block a destroy (they are not VMO-backed userspace maps).
#[test]
fn destroy_guard_tracks_live_backings() {
    let mut s = space();
    s.insert(vmo(BASE, 8 * PAGE, 0x8000_0000)).unwrap();
    assert!(s.any_backed_by(0x8000_0000 + 4 * PAGE, PAGE));
    assert!(!s.any_backed_by(0x8000_0000 + 8 * PAGE, PAGE), "past the mapping");

    s.remove_exact(BASE, 8 * PAGE).unwrap();
    assert!(!s.any_backed_by(0x8000_0000, 8 * PAGE));

    s.record_fixed(0x2000_0000, PAGE, 0x8000_0000, 0x7);
    assert!(!s.any_backed_by(0x8000_0000, PAGE), "Fixed records do not block destroy");
}

/// ⑪ Edge guards: zero length, unaligned inputs, address-space overflow.
#[test]
fn edge_inputs_are_refused() {
    let mut s = space();
    assert!(s.find_hole(0, PAGE, 0).is_none());
    assert!(s.find_hole(PAGE, 3, 0).is_none(), "non-power-of-two align");
    assert!(s.find_hole(PAGE, PAGE, PAGE).is_none(), "phase >= align");
    assert_eq!(s.insert(vmo(BASE + 1, PAGE, 0)), Err(VaError::BadInput));
    assert_eq!(s.insert(vmo(BASE, PAGE + 1, 0)), Err(VaError::BadInput));
    assert_eq!(s.insert(vmo(usize::MAX & !0xFFF, 2 * PAGE, 0)), Err(VaError::BadInput));
    assert_eq!(s.remove_exact(BASE, 0), Err(VaError::BadInput));
}
