// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which device rngd's window is, from the tree (arch decision 6.1): the board's golden
//! tree names the SoC TRNG at 0xf0703800 (its registers 0x800 into the granted page, brought up
//! by path), QEMU's names virtio transports; a window no enabled node lies in is refused.
//! OWNERS: @runtime @security

use rngd::device::{choose, Choice, ChoiceError};

const BOARD: &[u8] = include_bytes!("../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
const VIRT: &[u8] = include_bytes!("../../../libs/nexus-fdt/tests/goldens/virt.dtb");
const TRNG: &[&str] = &["spacemit,hw_crng"];

#[test]
fn the_board_window_is_the_trng_at_its_in_page_offset() {
    // init grants the node's page; the block starts 0x800 into it.
    match choose(BOARD, 0xf070_3000, 0x1000, TRNG) {
        Ok(Choice::Trng { offset, path }) => {
            assert_eq!(offset, 0x800);
            assert!(path.as_str().ends_with("/rng@f0703800"), "path {}", path.as_str());
        }
        other => panic!("board window: {other:?}"),
    }
    // A window granted at the block's own address: offset 0.
    match choose(BOARD, 0xf070_3800, 0x100, TRNG) {
        Ok(Choice::Trng { offset, .. }) => assert_eq!(offset, 0),
        other => panic!("exact window: {other:?}"),
    }
}

#[test]
fn qemu_window_is_a_virtio_transport() {
    assert_eq!(choose(VIRT, 0x1000_8000, 0x1000, TRNG), Ok(Choice::Virtio));
    assert_eq!(choose(VIRT, 0x1000_1000, 0x1000, TRNG), Ok(Choice::Virtio));
}

#[test]
fn test_reject_window_without_a_source_node() {
    // A page the board's tree puts no TRNG or virtio node in.
    assert_eq!(choose(BOARD, 0x8000_0000, 0x1000, TRNG), Err(ChoiceError::NoNode));
    // The board's TRNG page without the TRNG's compatible in the list rngd drives.
    assert_eq!(choose(BOARD, 0xf070_3000, 0x1000, &[]), Err(ChoiceError::NoNode));
    // A window too short to hold the block.
    assert_eq!(choose(BOARD, 0xf070_3000, 0x880, TRNG), Err(ChoiceError::Window));
    // Not a tree at all.
    assert_eq!(choose(&[0u8; 64], 0xf070_3000, 0x1000, TRNG), Err(ChoiceError::Tree));
}
