// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a passphrase becomes a network's key. This is the only part of the crate settingsd
//! links: it takes the passphrase, keeps the key and wipes the passphrase; a WiFi driver is given
//! the key and never sees what it was made from (ADR-0115).
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/crypto.rs (the standard's passphrase vectors), unit tests below

use hmac::Hmac;
use sha1::Sha1;
use zeroize::Zeroizing;

use crate::crypto::Secret;

/// The key of a network: what both sides of the key handshake prove they hold.
pub type NetworkKey = Secret<32>;

/// Rounds of the derivation (the standard fixes them).
const ROUNDS: u32 = 4096;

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
            if passphrase.iter().any(|byte| !(0x20..=0x7e).contains(byte)) {
                return Err(BadPassphrase::Character);
            }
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
}
