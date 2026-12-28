// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a passphrase becomes what a driver joins a network with: the key of WPA2, the point
//! of WPA3, or both ([`Use`]: the `use` part of the network's item in the vault, RFC-0136). This
//! is the only part of the crate settingsd links: it takes the passphrase, keeps what was made of
//! it and wipes the passphrase; a WiFi driver is given that and never sees what it was made from
//! (ADR-0115).
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1, P6)
//! TEST_COVERAGE: tests/crypto.rs (the standard's passphrase vectors), unit tests below

use hmac::Hmac;
use sha1::Sha1;
use zeroize::Zeroizing;

use crate::crypto::Secret;
pub use crate::sae::Point;
use crate::scan::Security;

/// The key of a network: what both sides of the key handshake prove they hold.
pub type NetworkKey = Secret<32>;

/// Rounds of the derivation (the standard fixes them).
const ROUNDS: u32 = 4096;
const KEY: usize = 32;
const POINT: usize = crate::sae::group::ELEMENT;
/// The longest `use` part: the key, then the point.
pub const USE_MAX: usize = KEY + POINT;

/// What a driver is given of a network. Its bytes are the parts present, the key first, and their
/// length says which: 32 the key, 64 the point, 96 both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// What WPA2 proves.
    pub key: Option<NetworkKey>,
    /// What WPA3 proves the password with.
    pub point: Option<Point>,
}

impl Use {
    /// What a network of kind `security` named `name` is joined with, from its passphrase. A
    /// WPA2 network takes 8..=63 printable characters (key and point) or the key itself as 64
    /// hexadecimal digits (no point: there is no password to make one from); a WPA3 network takes
    /// the characters alone. The caller wipes the passphrase, on refusal too.
    pub fn derive(
        passphrase: &[u8],
        name: &[u8],
        security: Security,
    ) -> Result<Use, BadPassphrase> {
        let typed = passphrase.len() != 2 * KEY;
        match security {
            Security::Passphrase => {
                let key = Some(derive(passphrase, name)?);
                Ok(Use { key, point: typed.then(|| Point::derive(passphrase, name)) })
            }
            Security::Sae if typed => {
                // The same shape the key's derivation asks for.
                shape(passphrase)?;
                Ok(Use { key: None, point: Some(Point::derive(passphrase, name)) })
            }
            _ => Err(BadPassphrase::Length),
        }
    }

    /// Reads a `use` part. `None`: a length that is none of the three, or a point that is not on
    /// the curve.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Use> {
        let (key, point) = match bytes.len() {
            KEY => (Some(bytes), None),
            POINT => (None, Some(bytes)),
            USE_MAX => bytes.split_at_checked(KEY).map(|(key, point)| (Some(key), Some(point)))?,
            _ => return None,
        };
        let point = match point {
            Some(point) => Some(Point::read(point.try_into().ok()?)?),
            None => None,
        };
        Some(Use { key: key.and_then(Secret::read), point })
    }

    /// Writes the `use` part; its length. The caller wipes `out`.
    pub fn write(&self, out: &mut [u8; USE_MAX]) -> usize {
        let mut len = 0;
        let mut put = |part: &[u8]| {
            if let Some(to) = out.get_mut(len..len + part.len()) {
                to.copy_from_slice(part);
                len += part.len();
            }
        };
        if let Some(key) = &self.key {
            put(key.expose());
        }
        if let Some(point) = &self.point {
            let mut bytes = Zeroizing::new([0u8; POINT]);
            point.write(&mut bytes);
            put(&*bytes);
        }
        len
    }
}

/// Why a passphrase was refused. It says nothing about the passphrase but its shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadPassphrase {
    /// Not 8..=63 characters and not 64 hexadecimal digits.
    Length,
    /// A byte outside the printable ASCII range.
    Character,
}

/// The key of the network `name` for `passphrase`: 8..=63 printable ASCII characters, or the key
/// itself as 64 hexadecimal digits. The caller wipes the passphrase, on refusal too.
pub fn derive(passphrase: &[u8], name: &[u8]) -> Result<NetworkKey, BadPassphrase> {
    // Wiped on the ways out that refuse, too: 64 digits may turn bad at the last one.
    let mut key = Zeroizing::new([0u8; 32]);
    match passphrase.len() {
        8..=63 => {
            shape(passphrase)?;
            // The only error is an output length out of range, which 32 is not.
            if pbkdf2::pbkdf2::<Hmac<Sha1>>(passphrase, name, ROUNDS, &mut *key).is_err() {
                return Err(BadPassphrase::Length);
            }
        }
        64 => {
            for (out, pair) in key.iter_mut().zip(passphrase.as_chunks::<2>().0) {
                let (Some(high), Some(low)) = (digit(pair[0]), digit(pair[1])) else {
                    return Err(BadPassphrase::Character);
                };
                *out = high << 4 | low;
            }
        }
        _ => return Err(BadPassphrase::Length),
    }
    Ok(Secret::take(&mut key))
}

/// A passphrase somebody types: 8..=63 printable ASCII characters.
fn shape(passphrase: &[u8]) -> Result<(), BadPassphrase> {
    if !(8..=63).contains(&passphrase.len()) {
        return Err(BadPassphrase::Length);
    }
    if passphrase.iter().any(|byte| !(0x20..=0x7e).contains(byte)) {
        return Err(BadPassphrase::Character);
    }
    Ok(())
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_passphrase_of_the_wrong_length_or_alphabet() {
        assert_eq!(derive(b"1234567", b"n").err(), Some(BadPassphrase::Length));
        assert_eq!(derive(&[b'a'; 65], b"n").err(), Some(BadPassphrase::Length));
        assert_eq!(derive(b"1234567\n", b"n").err(), Some(BadPassphrase::Character));
        assert_eq!(derive(&[b'g'; 64], b"n").err(), Some(BadPassphrase::Character));
        assert!(derive(b"12345678", b"n").is_ok());
        assert!(derive(&[b'a'; 63], b"n").is_ok());
    }

    #[test]
    fn sixty_four_digits_are_the_key_itself() {
        let key = derive(&[b'A'; 64], b"any").unwrap();
        assert!(key == Secret::new([0xaa; 32]));
    }

    const PHRASE: &[u8] = b"made-up phrase 01";

    fn written(part: &Use) -> Vec<u8> {
        let mut out = [0u8; USE_MAX];
        let len = part.write(&mut out);
        out[..len].to_vec()
    }

    #[test]
    fn the_use_part_says_by_its_length_what_it_holds() {
        let both = Use::derive(PHRASE, b"made-up", Security::Passphrase).unwrap();
        let key = Use::derive(&[b'A'; 64], b"made-up", Security::Passphrase).unwrap();
        let point = Use::derive(PHRASE, b"made-up", Security::Sae).unwrap();
        assert!(both.key.is_some() && both.point.is_some());
        assert!(key.key.is_some() && key.point.is_none());
        assert!(point.key.is_none() && point.point == both.point);
        assert_eq!(both.key, Some(derive(PHRASE, b"made-up").unwrap()));
        for (part, len) in [(&both, 96), (&key, 32), (&point, 64)] {
            let bytes = written(part);
            assert_eq!(bytes.len(), len);
            assert_eq!(Use::read(&bytes).as_ref(), Some(part));
        }
        // The key lies first: a driver that knew the key alone reads the same 32 bytes.
        assert_eq!(written(&both)[..32], written(&Use { point: None, ..both.clone() })[..]);
        assert_eq!(written(&both)[32..], written(&point)[..]);
        // Another name is another point.
        let other = Use::derive(PHRASE, b"made-up-2", Security::Sae).unwrap();
        assert!(other.point != point.point);
    }

    #[test]
    fn test_reject_use_part_of_an_unknown_length() {
        let both = written(&Use::derive(PHRASE, b"made-up", Security::Passphrase).unwrap());
        for len in (0..=128).filter(|len| ![32, 64, 96].contains(len)) {
            let mut bytes = both.clone();
            bytes.resize(len, 0x11);
            assert!(Use::read(&bytes).is_none(), "{len} bytes");
        }
        assert_eq!(written(&Use { key: None, point: None }), [0u8; 0]);
    }

    #[test]
    fn test_reject_point_off_the_curve_in_the_use_part() {
        let both = written(&Use::derive(PHRASE, b"made-up", Security::Passphrase).unwrap());
        for (from, bit) in [(32, 0), (32, 255), (32, 256), (32, 511)] {
            let mut bad = both.clone();
            bad[from + bit / 8] ^= 1 << (bit % 8);
            // With the key in front, and alone: no key at all is read, not the key without it.
            assert!(Use::read(&bad).is_none() && Use::read(&bad[32..]).is_none(), "bit {bit}");
        }
        assert!(Use::read(&[0; 64]).is_none() && Use::read(&[0xff; 96]).is_none());
        assert!(Use::read(&both).is_some());
    }

    #[test]
    fn test_reject_hex_key_for_a_wpa3_network() {
        let hex = [b'A'; 64];
        assert_eq!(Use::derive(&hex, b"n", Security::Sae).err(), Some(BadPassphrase::Length));
        assert!(Use::derive(&hex, b"n", Security::Passphrase).is_ok());
        // The shape of a passphrase is asked of a WPA3 network as of a WPA2 one.
        for (bad, why) in [
            (&b"1234567"[..], BadPassphrase::Length),
            (&[b'a'; 65], BadPassphrase::Length),
            (b"1234567\n", BadPassphrase::Character),
            (b"", BadPassphrase::Length),
        ] {
            assert_eq!(Use::derive(bad, b"n", Security::Sae).err(), Some(why));
            assert_eq!(Use::derive(bad, b"n", Security::Passphrase).err(), Some(why));
        }
        // A kind that has no passphrase has no use part.
        for kind in [Security::Open, Security::Unsupported] {
            assert_eq!(Use::derive(PHRASE, b"n", kind).err(), Some(BadPassphrase::Length));
        }
    }

    #[test]
    fn a_use_part_prints_no_key_and_no_point() {
        let both = Use::derive(PHRASE, b"made-up", Security::Passphrase).unwrap();
        let printed = std::format!("{both:?}");
        assert_eq!(printed, "Use { key: Some(Secret(32 bytes)), point: Some(Point(64 bytes)) }");
    }
}
