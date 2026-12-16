// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Descriptor words and the verdict on every device-written receive descriptor.

use emacd::desc::{self, DescError, Received, RxDrop, FCS_BYTES, MAX_TX_FRAME, OWN};

const FIRST_LAST: u32 = (1 << 30) | (1 << 29);

#[test]
fn a_tx_descriptor_is_one_whole_frame_owned_by_the_device() {
    let w = desc::tx(0x5811_8000, 60, true, false).unwrap();
    assert_eq!(w[0], OWN);
    assert_eq!(w[1], 60 | (1 << 29) | (1 << 30) | (1 << 31));
    assert_eq!((w[2], w[3]), (0x5811_8000, 0));
    let end = desc::tx(0x1000, 1514, false, true).unwrap();
    assert_eq!(end[1] & (1 << 26), 1 << 26, "the ring's last slot");
    assert_eq!(end[1] & (1 << 31), 0, "no completion interrupt asked");
}

#[test]
fn test_reject_tx_frame_over_mac_limit() {
    assert_eq!(desc::tx(0, MAX_TX_FRAME + 1, false, false), Err(DescError::TxTooLong));
    assert_eq!(desc::tx(0, 13, false, false), Err(DescError::TxTooShort));
}

#[test]
fn an_rx_descriptor_is_armed_with_its_buffer_size() {
    let w = desc::rx(0x5900_0000, 1536, true).unwrap();
    assert_eq!(w, [OWN, 1536 | (1 << 26), 0x5900_0000, 0]);
    assert_eq!(desc::rx(0, 4096, false), Err(DescError::RxBufferSize));
}

#[test]
fn a_whole_frame_is_delivered_without_its_fcs() {
    let w = [FIRST_LAST | 64, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Frame { len: 64 - FCS_BYTES });
}

#[test]
fn test_reject_rx_length_beyond_buffer() {
    let w = [FIRST_LAST | 1600, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::BeyondBuffer));
    // The length field's 14 bits never reach past the armed size either.
    let w = [FIRST_LAST | 0x3fff, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::BeyondBuffer));
}

#[test]
fn test_reject_rx_length_below_ethernet_header() {
    let w = [FIRST_LAST | 17, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::TooShort));
    let w = [FIRST_LAST, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::TooShort));
}

#[test]
fn test_reject_rx_frame_spanning_descriptors() {
    for flags in [1 << 30, 1 << 29, 0] {
        let w = [flags | 64, 1536, 0, 0];
        assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::Spanning), "{flags:x}");
    }
}

#[test]
fn test_reject_rx_error_summary_delivers_no_frame() {
    for bit in [14, 15, 20, 21, 22, 23] {
        let w = [FIRST_LAST | (1 << bit) | 64, 1536, 0, 0];
        assert_eq!(desc::received(&w, 1536), Received::Dropped(RxDrop::Error), "bit {bit}");
    }
    // Status bits that are not errors (type frame, multicast, broadcast, filter match) pass.
    let w = [FIRST_LAST | (1 << 16) | (1 << 18) | (1 << 19) | (1 << 24) | 64, 1536, 0, 0];
    assert_eq!(desc::received(&w, 1536), Received::Frame { len: 60 });
}
