// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The stores that exist before container v3 (RFC-0139): a legacy
//! v1 or v2 store is read as it is and migrated by its first mutation, the
//! migration reopens to the full state at every cut, a blank or
//! garbage-filled partition is formatted by its first write. And the
//! engine half of the paged list.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage

use statefs::{HealOutcome, JournalEngine, StatefsError, StoreLayout};
use storage::{BlockDevice, MemBlockDevice};

use crate::devices::{copy_of, state_of as state_of_image, SpyDevice};
use crate::legacy::{legacy_v1_image, legacy_v2_image};
use crate::{state_of, BS};

const ENTRIES: [(&str, &[u8]); 4] = [
    ("/state/boot/slot", b"A"),
    ("/state/keystore/device-key", &[0xD1; 64]),
    ("/state/settings/theme", b"dark"),
    ("/state/test/wide", &[0x77; 900]),
];

/// Every legacy image the matrix covers: even and odd block counts, both
/// active regions.
fn legacy_images() -> Vec<(String, MemBlockDevice, StoreLayout, u32)> {
    let mut images = Vec::new();
    for blocks in [64u64, 65] {
        images.push((
            format!("v1/{blocks}"),
            legacy_v1_image(BS, blocks, &ENTRIES),
            StoreLayout::LegacyV1,
            0,
        ));
        for active in [0u8, 1] {
            images.push((
                format!("v2/{blocks}/active{active}"),
                legacy_v2_image(BS, blocks, active, 7, &ENTRIES),
                StoreLayout::LegacyV2,
                7,
            ));
        }
    }
    images
}

fn migrates(name: &str, image: MemBlockDevice, layout: StoreLayout, generation: u32) {
    let mut engine = JournalEngine::open(image).expect("open");
    assert_eq!(engine.layout(), layout, "{name}");
    assert_eq!(engine.generation(), generation, "{name}");
    assert_eq!(engine.len(), ENTRIES.len(), "{name}");
    for (key, value) in ENTRIES {
        assert_eq!(engine.get(key).expect("get"), value, "{name}: {key}");
    }
    assert!(!engine.mount_report().damaged(), "{name}: a legacy layout is not damage");
    // The first mutation migrates, then lands in the new layout.
    engine.put("/state/test/first", b"first write").expect("put");
    assert_eq!(engine.layout(), StoreLayout::V3, "{name}");
    assert_eq!(engine.generation(), generation + 1, "{name}");
    let engine = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(engine.layout(), StoreLayout::V3, "{name}");
    assert!(!engine.mount_report().damaged(), "{name}");
    assert_eq!(engine.len(), ENTRIES.len() + 1, "{name}");
    assert_eq!(engine.get("/state/test/wide").expect("get"), [0x77u8; 900], "{name}");
    assert_eq!(engine.get("/state/test/first").expect("get"), b"first write", "{name}");
}

/// Test 23a.
#[test]
fn legacy_v1_store_opens_and_migrates() {
    for (name, image, layout, generation) in legacy_images() {
        if layout == StoreLayout::LegacyV1 {
            migrates(&name, image, layout, generation);
        }
    }
}

/// Test 23b.
#[test]
fn legacy_v2_store_opens_and_migrates() {
    for (name, image, layout, generation) in legacy_images() {
        if layout == StoreLayout::LegacyV2 {
            migrates(&name, image, layout, generation);
        }
    }
}

/// Test 23c: every write prefix of the migration reopens to the full state.
#[test]
fn migration_is_crash_safe_at_every_cut() {
    for (name, image, _, generation) in legacy_images() {
        let (full, image) = state_of_image(image);
        assert_eq!(full.len(), ENTRIES.len());
        let mut engine = JournalEngine::open(SpyDevice::new(copy_of(&image))).expect("open");
        let healed = engine.heal_now().expect("migrate");
        assert!(matches!(healed, HealOutcome::Migrated { .. }), "{name}: {healed:?}");
        let spy = engine.into_device();
        assert!(spy.log.len() >= 4, "{name}: snapshot blocks and two superblock writes");
        let mut migrated_at = None;
        for cut in 0..=spy.log.len() {
            let mut engine = JournalEngine::open(spy.image_at(&image, cut))
                .unwrap_or_else(|err| panic!("{name} cut {cut}: {err:?}"));
            let state: Vec<_> = state_of(&engine).into_iter().collect();
            assert_eq!(state, full, "{name} cut {cut}");
            assert!(!engine.mount_report().damaged(), "{name} cut {cut}");
            if engine.layout() == StoreLayout::V3 {
                migrated_at.get_or_insert(cut);
                assert_eq!(engine.generation(), generation + 1, "{name} cut {cut}");
            } else {
                assert!(migrated_at.is_none(), "{name} cut {cut}: the layout went back");
            }
            // Whatever the cut left, the next write lands and is read back.
            engine.put("/state/test/after", b"after the cut").expect("put");
            let engine = JournalEngine::open(engine.into_device()).expect("reopen");
            assert_eq!(engine.len(), full.len() + 1, "{name} cut {cut}");
            assert_eq!(engine.layout(), StoreLayout::V3);
        }
        // The far copy alone makes the store a v3 store.
        assert_eq!(migrated_at, Some(spy.log.len() - 1), "{name}");
    }
}

/// Test 24a.
#[test]
fn blank_device_formats_on_first_write() {
    let engine = JournalEngine::open(MemBlockDevice::new(BS, 64)).expect("open");
    assert_eq!(engine.layout(), StoreLayout::Blank);
    assert!(engine.is_empty());
    assert!(!engine.mount_report().damaged());
    assert_eq!(engine.get("/state/test/x"), Err(StatefsError::NotFound));
    // Reading formats nothing.
    let device = engine.into_device();
    let mut buf = vec![0u8; BS];
    for block in 0..64 {
        device.read_block(block, &mut buf).expect("read");
        assert!(buf.iter().all(|&b| b == 0), "block {block} was written by a mount");
    }
    let mut engine = JournalEngine::open(device).expect("open");
    let healed = engine.heal_now().expect("format");
    let HealOutcome::Formatted(stats) = healed else { panic!("expected a format: {healed:?}") };
    assert_eq!((stats.generation, stats.entries), (1, 0));
    assert_eq!(engine.layout(), StoreLayout::V3);
    engine.put("/state/test/x", b"first").expect("put");
    let engine = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!((engine.layout(), engine.generation()), (StoreLayout::V3, 1));
    assert_eq!(engine.get("/state/test/x").expect("get"), b"first");
}

/// Test 24b: a fresh partition is not always zeros.
#[test]
fn garbage_filled_fresh_partition_is_blank() {
    let fills: [&dyn Fn(u64, usize) -> u8; 3] = [
        &|_, _| 0xFF,
        &|_, _| 0xA5,
        // A fixed pseudo-random pattern.
        &|block, i| ((block.wrapping_mul(2_654_435_761) >> 7) as usize ^ i.wrapping_mul(131)) as u8,
    ];
    for (n, fill) in fills.iter().enumerate() {
        let mut device = MemBlockDevice::new(BS, 64);
        for block in 0..64 {
            let raw = device.raw_block_mut(block).expect("block");
            for (i, byte) in raw.iter_mut().enumerate() {
                *byte = fill(block, i);
            }
        }
        let mut engine = JournalEngine::open(device).expect("open");
        assert_eq!(engine.layout(), StoreLayout::Blank, "fill {n}");
        assert!(engine.is_empty());
        engine.put("/state/test/x", b"first").expect("put");
        for i in 0..40 {
            engine.put(&format!("/state/test/k{i:02}"), &[i as u8; 300]).expect("put");
        }
        let engine = JournalEngine::open(engine.into_device()).expect("reopen");
        assert_eq!(engine.layout(), StoreLayout::V3, "fill {n}");
        assert!(!engine.mount_report().damaged(), "fill {n}: {:?}", engine.mount_report());
        assert_eq!(engine.len(), 41, "fill {n}");
    }
}

/// Test 30 (engine half): pages are complete, ordered, and say when cut.
#[test]
fn list_pages_are_complete_and_ordered() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BS, 512)).expect("open");
    for i in 0..600 {
        engine.put(&format!("/state/list/k{i:03}"), b"v").expect("put");
    }
    engine.put("/state/lisz/outside", b"v").expect("put");
    engine.put("/state/aaa/outside", b"v").expect("put");
    let mut all = Vec::new();
    let mut after = String::new();
    let mut pages = 0;
    loop {
        let (page, more) = engine.list_after("/state/list/", &after, 37).expect("list");
        pages += 1;
        assert!(page.len() <= 37);
        all.extend(page.iter().cloned());
        if !more {
            break;
        }
        assert_eq!(page.len(), 37, "a page that says more is full");
        after = page.last().expect("a key").clone();
    }
    assert_eq!(pages, 17);
    assert_eq!(all.len(), 600);
    assert!(all.windows(2).all(|pair| pair[0] < pair[1]), "ordered, no key twice");
    assert_eq!(all[599], "/state/list/k599");
    // A cut is never silent; the exact fit is not a cut.
    assert!(engine.list_after("/state/list/", "", 599).expect("list").1);
    assert!(!engine.list_after("/state/list/", "", 600).expect("list").1);
    // A cursor outside the prefix cannot widen the answer.
    let (page, more) = engine.list_after("/state/list/", "/state/aaa/", 3).expect("list");
    assert_eq!((page[0].as_str(), more), ("/state/list/k000", true));
    let (page, more) = engine.list_after("/state/list/", "/state/zzz", 3).expect("list");
    assert!(page.is_empty() && !more);
}
