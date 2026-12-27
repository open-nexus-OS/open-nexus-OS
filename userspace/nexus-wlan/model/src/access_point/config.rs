// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how a model access point is set up.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use alloc::vec;
use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::crypto::{Family, Secret};

/// How an access point is set up.
#[derive(Clone, Debug)]
pub struct Config {
    pub addr: Addr,
    pub name: Vec<u8>,
    /// `None` = an open network.
    pub key: Option<Secret<32>>,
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

impl Config {
    #[must_use]
    pub fn new(last: u8, name: &str, passphrase: Option<&str>, channel: u8) -> Config {
        let key = passphrase.map(|passphrase| {
            nexus_wlan::secret::derive(passphrase.as_bytes(), name.as_bytes()).unwrap()
        });
        Config {
            addr: Addr([2, 0, 0, 0, 1, last]),
            name: name.as_bytes().to_vec(),
            key,
            family: Family::Sha1,
            protection: Protection::Off,
            channel,
            signal: -50,
            country: Some(*b"DE"),
            extra: Vec::new(),
            element: None,
        }
    }

    pub(super) fn security_element(&self) -> Vec<u8> {
        if let Some(element) = &self.element {
            return element.clone();
        }
        if self.key.is_none() {
            return Vec::new();
        }
        let kind = if self.family == Family::Sha1 { 2 } else { 6 };
        let bits = match self.protection {
            Protection::Off => 0,
            Protection::Offered => 0x80,
            Protection::Required => 0xc0,
        };
        let mut element = vec![48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4];
        element.extend_from_slice(&[1, 0, 0, 0x0f, 0xac, kind, bits, 0]);
        element
    }
}
