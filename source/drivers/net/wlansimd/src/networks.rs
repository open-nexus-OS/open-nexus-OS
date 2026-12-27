// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what is in reach of the simulated radio: made-up networks, one of each kind the page
//! shows. The lane looks for these names and this passphrase in the whole log and must find none.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)

use alloc::vec::Vec;

use nexus_wlan_model::access_point::{AccessPoint, Config};
use nexus_wlan_model::net::Net;

/// The network the lane joins, on both bands.
pub const HOME: &str = "Harbour";
/// Its passphrase.
pub const PASSPHRASE: &str = "seagulls";
/// An open network.
pub const OPEN: &str = "Lighthouse";
/// Another one with a passphrase, whose name is not ASCII.
pub const OTHER: &str = "Möwe";
/// A network with WPA3 alone.
pub const NEWER: &str = "Old Pier";

/// The access points, each with a network behind it.
pub fn in_reach() -> Vec<AccessPoint> {
    let sae: &[u8] =
        &[48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 8, 0xc0, 0];
    let home = Config { signal: -48, ..Config::new(1, HOME, Some(PASSPHRASE), 6) };
    // The same network again: its key is not derived twice.
    let home_five = Config {
        signal: -57,
        channel: 36,
        addr: nexus_wlan::addr::Addr([2, 0, 0, 0, 1, 2]),
        ..home.clone()
    };
    let points = [
        home,
        home_five,
        Config { signal: -66, ..Config::new(3, OPEN, None, 1) },
        Config { signal: -74, ..Config::new(4, OTHER, Some("another word"), 44) },
        Config { signal: -81, element: Some(sae.to_vec()), ..Config::new(5, NEWER, None, 11) },
    ];
    let with_network = |config| {
        let mut point = AccessPoint::new(config);
        point.behind = Some(Net::default());
        point
    };
    points.into_iter().map(with_network).collect()
}
