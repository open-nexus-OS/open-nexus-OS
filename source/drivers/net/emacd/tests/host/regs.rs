// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The register words the driver builds reproduce the measured idle words
//! (`emac0-regs-idle-a.txt`, 2026-12-14).

use emacd::regs::*;

#[test]
fn the_run_words_are_the_measured_idle_words() {
    assert_eq!(DMA_CONFIG_RUN, 0x0006_0020);
    assert_eq!(IRQ_ENABLED & 0xd5, 0xd5, "the stock enables are a subset of ours");
    assert_eq!(IRQ_ENABLED & !0xd5, IRQ_RX_UNAVAILABLE, "plus RX unavailable alone");
    assert_eq!(MAC_TX_ENABLE | MAC_TX_AUTO_RETRY, 0x9);
    assert_eq!(MAC_RX_ENABLE | MAC_RX_STORE_FORWARD, 0x9);
    assert_eq!(global_control(0, Speed::Mbit1000, true), 0x6);
}

/// The address words carry byte n+1 above byte n: a test address round-trips into the measured
/// shape (HIGH = bytes 0,1, MED = 2,3, LOW = 4,5).
#[test]
fn the_address_words_put_the_odd_byte_high() {
    assert_eq!(address_words([0x02, 0x11, 0x22, 0x33, 0x44, 0x55]), [0x1102, 0x3322, 0x5544]);
}

/// The link handler writes speed and duplex and keeps every other bit of the word.
#[test]
fn the_link_word_changes_speed_and_duplex_only() {
    let other = 0x0000_0318; // counter resets and wake bits
    assert_eq!(global_control(other | 0x6, Speed::Mbit100, false), other | 0x1);
    assert_eq!(global_control(other, Speed::Mbit10, true), other | 0x4);
}

#[test]
fn the_mdio_command_packs_address_register_direction_and_start() {
    assert_eq!(mdio_command(1, 1, true), 0x1 | (1 << 5) | MDIO_READ | MDIO_START);
    assert_eq!(mdio_command(31, 31, false), 0x1f | (0x1f << 5) | MDIO_START);
    assert_eq!(mdio_command(0xff, 0xff, false) & !MDIO_START, 0x3ff, "fields never spill");
}
