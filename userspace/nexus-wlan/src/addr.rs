// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: station addresses and network names. Both identify people and devices, so neither
//! prints itself: `Debug` says the kind and the length, never the value (RFC-0136, "Lines").
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: unit tests below

use core::fmt;

/// The longest network name the standard allows.
pub const NAME_MAX: usize = 32;

/// A 48-bit address.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Addr(pub [u8; 6]);

impl Addr {
    pub const BROADCAST: Addr = Addr([0xff; 6]);

    /// Broadcast or any other group address.
    #[must_use]
    pub fn is_group(self) -> bool {
        self.0[0] & 1 != 0
    }

    /// The address at `at` in `bytes`.
    #[must_use]
    pub fn read(bytes: &[u8], at: usize) -> Option<Addr> {
        let raw = bytes.get(at..at.checked_add(6)?)?;
        let mut addr = [0u8; 6];
        addr.copy_from_slice(raw);
        Some(Addr(addr))
    }
}

impl fmt::Debug for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_group() { "Addr(group)" } else { "Addr(..)" })
    }
}

/// A network's name: up to 32 bytes of anything.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    bytes: [u8; NAME_MAX],
    len: u8,
}

impl Name {
    /// `None` when `bytes` is longer than a name may be.
    #[must_use]
    pub fn new(bytes: &[u8]) -> Option<Name> {
        let mut name = Name { bytes: [0; NAME_MAX], len: 0 };
        name.bytes.get_mut(..bytes.len())?.copy_from_slice(bytes);
        name.len = bytes.len() as u8;
        Some(name)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }

    /// A network that hides its name sends none, or as many zero bytes as the name is long.
    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.as_bytes().iter().all(|&byte| byte == 0)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Name(len={})", self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_network_name_beyond_32_bytes() {
        assert!(Name::new(&[b'a'; 32]).is_some());
        assert!(Name::new(&[b'a'; 33]).is_none());
    }

    #[test]
    fn neither_an_address_nor_a_name_prints_its_value() {
        let addr = Addr([0x02, 0, 0, 0, 0, 0x51]);
        let name = Name::new(b"test-net").unwrap();
        assert_eq!(std::format!("{addr:?} {name:?}"), "Addr(..) Name(len=8)");
    }

    #[test]
    fn a_name_of_zero_bytes_is_hidden() {
        assert!(Name::new(b"").unwrap().is_hidden());
        assert!(Name::new(&[0; 8]).unwrap().is_hidden());
        assert!(!Name::new(b"a").unwrap().is_hidden());
    }
}
