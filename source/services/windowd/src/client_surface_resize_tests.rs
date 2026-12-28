// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of a surface that takes another size inside its buffer (`OP_SURFACE_RESIZE`,
//! RFC-0114 §3, ADR-0119): what is refused changes nothing, what is staged takes effect with the
//! next accepted present and the layers sent for it.

use super::*;
use nexus_display_proto::client_surface::LayerDesc;
use nexus_display_proto::surface_layers::{validate_tree, SurfaceTree};

const OWNER: u64 = 0xA11CE;

fn buffer(width: u16, rows: u16) -> SurfaceBuffer {
    SurfaceBuffer { source: 9, stride: u32::from(width) * 4, width, rows, slots: 2, cache_block: 0 }
}

/// A 640×480 surface with a store down to row 960, in a buffer of 1024×1600.
fn roomy(t: &mut ClientSurfaces) -> u32 {
    let id = t.create(640, 480, (960, 640), FORMAT_BGRA8888).expect("creates");
    t.bind_buffer(id, buffer(1024, 1600), None).expect("binds");
    id
}

fn geometry(t: &ClientSurfaces, id: u32) -> Geometry {
    let s = t.get_by_id(id).expect("live");
    (s.width, s.height, s.rows, s.store_w)
}

/// A structure of one region of `w`×`h` at the origin.
fn tree(w: u16, h: u16) -> SurfaceTree {
    let mut tree = SurfaceTree::EMPTY;
    tree.regions[0] = LayerDesc { w, h, ..LayerDesc::default() };
    tree.region_count = 1;
    tree
}

/// `resize` of `id` by its owner to `g` is refused with `status` and leaves no trace.
fn refused(t: &mut ClientSurfaces, id: u32, sender: u64, g: Geometry, status: u8) {
    let before = t.get_by_id(id).copied();
    assert_eq!(t.resize(id, Some(OWNER), sender, g), Err(status), "{g:?}");
    assert_eq!(t.get_by_id(id).copied(), before, "nothing changed");
}

#[test]
fn test_reject_resize_past_the_buffer() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    let bad = SURFACE_STATUS_MALFORMED;
    refused(&mut t, id, OWNER, (1025, 480, 960, 640), bad);
    refused(&mut t, id, OWNER, (640, 480, 1601, 640), bad);
    refused(&mut t, id, OWNER, (u16::MAX, u16::MAX, u16::MAX, u16::MAX), bad);
    // The create's own rule holds too: rows hold the base, a store exactly when there are rows
    // for one, never wider than the surface.
    refused(&mut t, id, OWNER, (640, 480, 479, 0), bad);
    refused(&mut t, id, OWNER, (640, 480, 480, 640), bad);
    refused(&mut t, id, OWNER, (640, 480, 960, 0), bad);
    refused(&mut t, id, OWNER, (640, 480, 960, 641), bad);
    // To the last column and row it is taken.
    assert_eq!(t.resize(id, Some(OWNER), OWNER, (1024, 800, 1600, 1024)), Ok(()));
    // A refusal after a stage leaves that stage standing.
    refused(&mut t, id, OWNER, (1025, 800, 1600, 1024), bad);
    assert_eq!(t.staged_geometry(id), Some((1024, 800, 1600, 1024)));
}

#[test]
fn test_reject_resize_below_the_minimum() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    refused(&mut t, id, OWNER, (15, 480, 960, 15), SURFACE_STATUS_MALFORMED);
    refused(&mut t, id, OWNER, (640, 15, 960, 640), SURFACE_STATUS_MALFORMED);
    refused(&mut t, id, OWNER, (0, 0, 0, 0), SURFACE_STATUS_MALFORMED);
}

#[test]
fn test_reject_resize_of_anothers_surface() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    let g = (800, 600, 1200, 800);
    refused(&mut t, id, OWNER + 1, g, SURFACE_STATUS_DENIED);
    refused(&mut t, id, 0, g, SURFACE_STATUS_DENIED);
    // An owner without a name owns nothing, not even to another nameless one.
    assert_eq!(t.resize(id, Some(0), 0, g), Err(SURFACE_STATUS_DENIED));
    // A surface of no window.
    assert_eq!(t.resize(id + 1, None, OWNER, g), Err(SURFACE_STATUS_BAD_SURFACE));
    assert_eq!(t.staged_geometry(id), None);
}

#[test]
fn test_reject_resize_of_a_retiring_surface() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    t.present(id, (1, 0), &[], 0).expect("presents");
    t.resize(id, Some(OWNER), OWNER, (800, 600, 1200, 800)).expect("stages");
    t.retire(id).expect("retires");
    assert_eq!(t.staged_geometry(id), None, "what was staged went with it");
    refused(&mut t, id, OWNER, (700, 500, 1000, 700), SURFACE_STATUS_BAD_SURFACE);
    assert_eq!(geometry(&t, id), (640, 480, 960, 640), "its last picture shows as it was");
}

#[test]
fn test_reject_resize_before_the_buffer() {
    let mut t = ClientSurfaces::new();
    let id = t.create(640, 480, (960, 640), FORMAT_BGRA8888).expect("creates");
    refused(&mut t, id, OWNER, (640, 400, 800, 640), SURFACE_STATUS_BAD_SURFACE);
}

#[test]
fn a_present_commits_the_staged_geometry_and_its_tree() {
    let mut t = ClientSurfaces::new();
    let mut layers = SurfaceLayers::EMPTY;
    let id = roomy(&mut t);
    layers.stage(tree(640, 480));
    let (s, ..) = t.present(id, (1, 0), &[], 0).expect("presents");
    assert_eq!(s.committed, Committed::Nothing);
    activate_layers(&mut layers, &s);

    t.resize(id, Some(OWNER), OWNER, (900, 700, 1500, 900)).expect("stages");
    layers.stage(tree(900, 700));
    t.note_tree(id);
    assert_eq!(geometry(&t, id), (640, 480, 960, 640), "nothing before the present");
    assert_eq!(layers.tree, tree(640, 480));

    // A present that is refused commits nothing.
    assert_eq!(t.present(id, (3, 1), &[], 0).map(|_| ()), Err(SURFACE_STATUS_BAD_SEQ));
    assert_eq!(t.present(id, (2, 2), &[], 0).map(|_| ()), Err(SURFACE_STATUS_MALFORMED));
    assert_eq!(geometry(&t, id), (640, 480, 960, 640));

    // The damage is measured against the new geometry.
    let damage = [DamageRect { x: 800, y: 600, width: 500, height: 2000 }];
    let (s, rects, n) = t.present(id, (2, 1), &damage, 0).expect("presents");
    assert_eq!((s.width, s.height, s.rows, s.store_w), (900, 700, 1500, 900));
    assert_eq!(s.committed, Committed::WithTree);
    assert_eq!((n, rects[0]), (1, DamageRect { x: 800, y: 600, width: 100, height: 900 }));
    let change = activate_layers(&mut layers, &s);
    assert!(change.whole, "another geometry changes the whole surface");
    assert_eq!(layers.tree, tree(900, 700));
    assert_eq!(s.buffer, Some(buffer(1024, 1600)), "in the same buffer");

    // Once: the next present is an ordinary one.
    let (s, ..) = t.present(id, (3, 0), &[], 0).expect("presents");
    assert_eq!((s.committed, s.width), (Committed::Nothing, 900));
}

#[test]
fn a_commit_without_a_tree_clears_the_layers() {
    let mut t = ClientSurfaces::new();
    let mut layers = SurfaceLayers::EMPTY;
    let id = roomy(&mut t);
    layers.stage(tree(640, 480));
    let (s, ..) = t.present(id, (1, 0), &[], 0).expect("presents");
    activate_layers(&mut layers, &s);
    // A tree for the first resize, then a second resize: the tree was not made for it.
    t.resize(id, Some(OWNER), OWNER, (900, 700, 1500, 900)).expect("stages");
    layers.stage(tree(900, 700));
    t.note_tree(id);
    t.resize(id, Some(OWNER), OWNER, (500, 300, 600, 500)).expect("stages again");
    let (s, ..) = t.present(id, (2, 1), &[], 0).expect("presents");
    assert_eq!((s.width, s.height), (500, 300), "the latest");
    assert_eq!(s.committed, Committed::Bare);
    let change = activate_layers(&mut layers, &s);
    assert!(change.whole);
    assert_eq!(layers.tree, SurfaceTree::EMPTY, "no layer of another size is drawn");
    // And the tree that waited is gone for good.
    let (s, ..) = t.present(id, (3, 0), &[], 0).expect("presents");
    activate_layers(&mut layers, &s);
    assert_eq!(layers.tree, SurfaceTree::EMPTY);
}

#[test]
fn a_client_that_was_refused_a_tree_is_not_said_again_after_a_resize() {
    let mut t = ClientSurfaces::new();
    let mut layers = SurfaceLayers::EMPTY;
    let id = roomy(&mut t);
    t.present(id, (1, 0), &[], 0).expect("presents");
    assert!(layers.first_refusal());
    t.resize(id, Some(OWNER), OWNER, (500, 300, 600, 500)).expect("stages");
    let (s, ..) = t.present(id, (2, 1), &[], 0).expect("presents");
    activate_layers(&mut layers, &s);
    assert!(!layers.first_refusal(), "one line per surface");
}

#[test]
fn a_tree_is_checked_against_the_staged_geometry() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    let fits = |t: &ClientSurfaces, tree: &SurfaceTree| {
        let (w, h, rows, store_w) = t.tree_geometry(id).expect("live");
        validate_tree(tree, w, h, rows, store_w).is_ok()
    };
    assert!(fits(&t, &tree(640, 480)));
    assert!(!fits(&t, &tree(900, 700)));
    t.resize(id, Some(OWNER), OWNER, (900, 700, 1500, 900)).expect("stages");
    assert!(fits(&t, &tree(900, 700)), "the size its present will have");
    // Smaller: what fits the surface as it is does not fit the one to come.
    t.resize(id, Some(OWNER), OWNER, (500, 300, 600, 500)).expect("stages");
    assert!(!fits(&t, &tree(640, 480)));
    assert!(fits(&t, &tree(500, 300)));
    t.present(id, (1, 0), &[], 0).expect("presents");
    assert!(fits(&t, &tree(500, 300)));
    assert_eq!(t.tree_geometry(id + 1), None);
}

/// The table's invariant over many steps, taken and refused: a surface lies inside its buffer.
#[test]
fn a_surface_lies_inside_its_buffer_at_every_instant() {
    let mut t = ClientSurfaces::new();
    let id = roomy(&mut t);
    let mut seq = 0;
    let mut x = 0x2545_F491u32;
    let mut draw = |n: u32| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x % n
    };
    for _ in 0..4000 {
        let g = (draw(1400) as u16, draw(1200) as u16, draw(2400) as u16, draw(1400) as u16);
        let sender = if draw(4) == 0 { OWNER + 1 } else { OWNER };
        let _ = t.resize(id, Some(OWNER), sender, g);
        if draw(3) == 0 && t.present(id, (seq + 1, (seq % 2) as u8), &[], 0).is_ok() {
            seq += 1;
        }
        let (w, h, rows, store_w) = geometry(&t, id);
        assert!(w <= 1024 && rows <= 1600 && h <= rows && store_w <= w);
        assert_eq!(rows > h, store_w > 0);
    }
    assert!(seq > 1000);
}
