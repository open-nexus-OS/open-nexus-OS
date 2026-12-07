// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Naming a picture allocates nothing. A layout names its pictures while it is built, and an
//! app builds a frame in memory that does not last (its frame arena, ADR-0065): a table that
//! grew there would be overwritten two frames later. So `intern` — a new path, a known one,
//! one that makes room in a full table — must not reach the allocator, and neither must what
//! the painter reads of a picture.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is passed to the system allocator unchanged; the count is the only
// addition.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn naming_and_reading_a_picture_never_reach_the_allocator() {
    // Paths made before the count starts.
    let paths: Vec<String> =
        (0..picture_store::table::MAX_PICTURES + 8).map(|i| format!("/Pictures/{i}.jpg")).collect();
    let mut out = [0u8; 64];
    let view = picture_store::View {
        box_w: 16,
        box_h: 16,
        fit: picture_store::Fit::Contain,
        zoom: picture_store::ZOOM_FITTED,
    };
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let mut last = 0;
    for (i, path) in paths.iter().enumerate() {
        // Every eighth layout is a new one: older pictures make room once the table is full.
        if i % 8 == 0 {
            picture_store::with(picture_store::Table::next_round);
        }
        last = picture_store::intern(path);
        assert_ne!(last, 0, "picture {i} has a number");
        assert_eq!(picture_store::intern(path), last, "and keeps it");
        assert!(picture_store::shown_row(last, view, 0, (0, 16), &mut out).is_none());
        assert_eq!(picture_store::with(|t| t.phase(last)), Some(picture_store::Phase::Waiting));
    }
    assert_eq!(ALLOCATIONS.load(Ordering::Relaxed), before, "naming allocated");
    assert_eq!(
        picture_store::with(|t| t.path(last).map(String::from)).as_deref(),
        paths.last().map(String::as_str)
    );
}
