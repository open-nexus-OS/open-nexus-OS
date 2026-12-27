// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What this chip can do, as the station needs it and as an association request says it. Two
//! streams, up to 80 MHz at 5 GHz and 40 at 2.4, every generation up to 802.11ax. It says nothing
//! about beamforming and nothing about reports in the header: the driver does neither.
//!
//! INVARIANT: the elements and [`Capabilities`] say the same (tested by reading them back).

use alloc::vec::Vec;

use nexus_wlan::rates::Capabilities;
use nexus_wlan::regulatory::Country;
use nexus_wlan::station::Radio;

/// Frames an aggregate may be ahead of a missing one.
const WINDOW: u16 = 64;

const CAPABILITIES: Capabilities = Capabilities {
    legacy: 0xFFF,
    ht: [Some(7); 2],
    vht: [Some(9); 2],
    he: [Some(11); 2],
    forty: true,
    eighty: true,
    short_guard: [true; 3],
    ldpc: true,
    spacing: 0,
};

/// 802.11n: LDPC, 40 MHz, both antennas always on, the short guard interval, one stream received
/// with space-time coding and any sent, the longest parts, aggregates of 64 KiB without a gap.
const HT: [u8; 28] = [
    45, 26, 0xEF, 0x19, 0x03, 0xFF, 0xFF, 0, 0, 1, 0, 0, 0, 0, 0, 0x2C, 0x01, 0x01, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0,
];

/// 802.11ac: frames of 11,454 bytes, LDPC, the short guard interval at 80 MHz, space-time coding,
/// aggregates of 1 MiB; two streams up to index 9, 867 Mbit/s, both ways.
const VHT: [u8; 14] =
    [191, 12, 0xB2, 0x01, 0xC0, 0x03, 0xFA, 0xFF, 0x63, 0x03, 0xFA, 0xFF, 0x63, 0x03];

/// 802.11ax: the station's half of being scheduled by the access point, aggregates up to 4 MiB,
/// LDPC, space-time coding, the longest pause for thinking; two streams up to index 11, both ways.
/// `width` says what is used beside 20 MHz.
const fn he(width: u8) -> [u8; 24] {
    [
        255, 22, 35, 0x01, 0x08, 0x02, 0x10, 0x60, 0x80, width, 0x70, 0x1C, 0x1F, 0, 0, 0x20, 0x06,
        0x91, 0xBD, 0, 0xFA, 0xFF, 0xFA, 0xFF,
    ]
}

/// It knows the four classes of traffic. Without this element an access point sends none of them.
const CLASSES: [u8; 9] = [221, 7, 0x00, 0x50, 0xF2, 0x02, 0x00, 0x01, 0x00];

/// The radio for the station; `country` = the one the chip was made for.
pub fn radio(country: Option<Country>) -> Radio {
    let elements = |parts: &[&[u8]]| -> Vec<u8> { parts.concat() };
    Radio {
        capabilities: CAPABILITIES,
        two: elements(&[&HT, &he(0x02), &CLASSES]),
        five: elements(&[&HT, &VHT, &he(0x04), &CLASSES]),
        window: WINDOW,
        // A scan only listens: the chip's firmware runs it.
        asks: false,
        country,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_wlan::rates::LEGACY;
    use nexus_wlan::regulatory::Band;

    #[test]
    fn the_elements_say_what_the_station_is_told() {
        let radio = radio(None);
        let rates = CAPABILITIES.legacy_rates(Band::Two);
        assert_eq!(rates.len(), LEGACY.len());
        let (first, more) = rates.split_at(8);
        let old = [&[1, first.len() as u8], first, &[50, more.len() as u8], more].concat();
        let five = Capabilities::read(&[&old[..], &radio.five].concat());
        assert_eq!(five, CAPABILITIES);
        let two = Capabilities::read(&[&old[..], &radio.two].concat());
        let without = Capabilities {
            vht: [None; 2],
            eighty: false,
            short_guard: [true, true, false],
            ..CAPABILITIES
        };
        assert_eq!(two, without);
    }
}
