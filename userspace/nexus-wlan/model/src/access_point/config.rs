// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how a model access point is set up.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1, P6)

use alloc::vec;
use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::crypto::{Family, Secret};
use nexus_wlan::sae::Point;

/// How an access point is set up.
#[derive(Clone, Debug)]
pub struct Config {
    pub addr: Addr,
    pub name: Vec<u8>,
    /// The key of WPA2; `None` = it offers none (an open network, or WPA3 alone).
    pub key: Option<Secret<32>>,
    /// The point of WPA3; `None` = it offers none.
    pub point: Option<Point>,
    pub sae: Sae,
    pub family: Family,
    pub protection: Protection,
    pub channel: u8,
    pub signal: i8,
    pub country: Option<[u8; 2]>,
    /// Elements after the ones the model writes itself.
    pub extra: Vec<u8>,
    /// The security element it sends, when it is to be another than the one that fits.
    pub element: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    Off,
    Offered,
    Required,
}

/// How an access point that offers WPA3 behaves in the exchange.
#[derive(Clone, Debug, Default)]
pub struct Sae {
    /// It does not say that it takes hash-to-element (firmware of the first WPA3 years).
    pub without_hash_to_element: bool,
    /// It demands a token back so many times before it answers a commit.
    pub tokens: u8,
    /// It answers every commit with "none of your groups".
    pub refuses_group: bool,
    /// The extension element of its third key message, when another than its beacon's (empty:
    /// none at all).
    pub third_extension: Option<Vec<u8>>,
}

impl Config {
    /// An open network (`passphrase` is `None`) or one with WPA2.
    #[must_use]
    pub fn new(last: u8, name: &str, passphrase: Option<&str>, channel: u8) -> Config {
        let key = passphrase.map(|passphrase| {
            nexus_wlan::secret::derive(passphrase.as_bytes(), name.as_bytes()).unwrap()
        });
        Config {
            addr: Addr([2, 0, 0, 0, 1, last]),
            name: name.as_bytes().to_vec(),
            key,
            point: None,
            sae: Sae::default(),
            family: Family::Sha1,
            protection: Protection::Off,
            channel,
            signal: -50,
            country: Some(*b"DE"),
            extra: Vec::new(),
            element: None,
        }
    }

    /// A network with WPA3 alone: protected management frames are required.
    #[must_use]
    pub fn wpa3(last: u8, name: &str, passphrase: &str, channel: u8) -> Config {
        let point = Some(Point::derive(passphrase.as_bytes(), name.as_bytes()));
        let protection = Protection::Required;
        Config { point, protection, ..Config::new(last, name, None, channel) }
    }

    /// A network with WPA2 and WPA3 side by side: protected management frames are offered.
    #[must_use]
    pub fn mixed(last: u8, name: &str, passphrase: &str, channel: u8) -> Config {
        let point = Some(Point::derive(passphrase.as_bytes(), name.as_bytes()));
        let protection = Protection::Offered;
        Config { point, protection, ..Config::new(last, name, Some(passphrase), channel) }
    }

    /// Frames of this network are encrypted.
    #[must_use]
    pub fn encrypted(&self) -> bool {
        self.key.is_some() || self.point.is_some()
    }

    pub(super) fn security_element(&self) -> Vec<u8> {
        if let Some(element) = &self.element {
            return element.clone();
        }
        if !self.encrypted() {
            return Vec::new();
        }
        let older = if self.family == Family::Sha1 { 2 } else { 6 };
        let kinds = [self.key.as_ref().map(|_| older), self.point.as_ref().map(|_| 8)];
        let bits = match self.protection {
            Protection::Off => 0,
            Protection::Offered => 0x80,
            Protection::Required => 0xc0,
        };
        let mut element = vec![48, 0, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4];
        element.extend_from_slice(&[kinds.iter().flatten().count() as u8, 0]);
        for kind in kinds.into_iter().flatten() {
            element.extend_from_slice(&[0, 0x0f, 0xac, kind]);
        }
        element.extend_from_slice(&[bits, 0]);
        element[1] = element.len() as u8 - 2;
        element
    }

    /// The security extension element of its beacons: "hash-to-element is taken here".
    pub(super) fn extension_element(&self) -> Vec<u8> {
        match self.point.is_some() && !self.sae.without_hash_to_element {
            true => vec![244, 1, 0x20],
            false => Vec::new(),
        }
    }
}
