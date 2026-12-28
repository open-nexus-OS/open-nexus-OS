// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Which scroll container is which across two emits. A host keeps a container's offset
//! beside the scene, and the scene's box ids are numbers: whatever comes or goes before a
//! container moves them, so an offset kept by number lands on another list — or on none — when
//! the sidebar goes with a narrower window. A container is found again by where it stands: the
//! program's node (`nodeId`, `docs/dev/dsl/ir.md`) at the same place in the scene, or, when the
//! page puts it elsewhere for another size, that node alone if there is only one of it.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests below + `tests/dsl_apps_conformance/tests/resize_state.rs` (every app)

use crate::emit::EmitCtx;
use alloc::vec::Vec;
use nexus_layout_types::{LayoutNode, Overflow};

/// A scroll container of one scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollPlace {
    /// Its box in this scene (`LayoutBox::node_id`).
    pub box_id: usize,
    /// The program's node that emitted it.
    node: u64,
    /// Its path of child indices, hashed.
    place: u64,
}

/// The container `was` of the scene with `before`, in the scene with `now`: its box id there.
/// `None`: it left, or which one it is cannot be told — a host starts that one at its top.
#[must_use]
pub fn follow(was: &ScrollPlace, before: &[ScrollPlace], now: &[ScrollPlace]) -> Option<usize> {
    let of_node = |p: &&ScrollPlace| p.node == was.node;
    if let Some(same) = now.iter().filter(of_node).find(|p| p.place == was.place) {
        return Some(same.box_id);
    }
    let mut there = now.iter().filter(of_node);
    match (before.iter().filter(of_node).count(), there.next(), there.next()) {
        (1, Some(only), None) => Some(only.box_id),
        _ => None,
    }
}

/// Notes `emitted` when it is a scroll container.
pub(crate) fn note(ctx: &mut EmitCtx<'_, '_>, node_id: u64, emitted: &LayoutNode) {
    let overflow = match emitted {
        LayoutNode::Stack(stack, ..) => stack.overflow,
        LayoutNode::Grid(grid, ..) => grid.overflow,
        _ => return,
    };
    if matches!(overflow, Overflow::Scroll(_)) {
        ctx.scrolls.push((ctx.path.clone(), node_id));
    }
}

/// The noted containers with their boxes in the finished scene.
pub(crate) fn resolve(scene: &LayoutNode, noted: &[(Vec<u32>, u64)]) -> Vec<ScrollPlace> {
    let place = |path: &[u32]| {
        path.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &step| {
            (h ^ u64::from(step)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    let resolved = noted.iter().filter_map(|(path, node)| {
        let box_id = crate::interact::path_to_box_id(scene, path)?;
        Some(ScrollPlace { box_id, node: *node, place: place(path) })
    });
    resolved.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(box_id: usize, node: u64, place: u64) -> ScrollPlace {
        ScrollPlace { box_id, node, place }
    }

    #[test]
    fn a_container_is_followed_by_its_place_not_its_number() {
        // The sidebar's pane and the page's are the same component: one node, two places.
        let wide = [at(5, 7, 100), at(40, 7, 200)];
        let narrow = [at(5, 7, 200)];
        assert_eq!(follow(&wide[1], &wide, &narrow), Some(5), "the page, at the sidebar's number");
        assert_eq!(follow(&wide[0], &wide, &narrow), None, "the sidebar left");
        assert_eq!(follow(&narrow[0], &narrow, &wide), Some(40), "and back");
    }

    #[test]
    fn a_container_another_arm_places_is_followed_by_its_node() {
        let (split, single) = ([at(9, 1, 10), at(30, 2, 11)], [at(4, 2, 77)]);
        assert_eq!(follow(&split[1], &split, &single), Some(4));
        assert_eq!(follow(&split[0], &split, &single), None);
    }

    #[test]
    fn test_reject_a_guess_between_two_of_one_node() {
        let (before, now) = ([at(9, 1, 10), at(30, 1, 11)], [at(4, 1, 77)]);
        assert_eq!(follow(&before[0], &before, &now), None, "which of the two is not known");
        let two = [at(4, 1, 77), at(8, 1, 78)];
        assert_eq!(follow(&at(9, 1, 10), &before[..1], &two), None);
    }
}
