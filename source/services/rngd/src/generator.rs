// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the generator of rngd's pipeline (ADR-0108 §5: source → health → conditioner →
//! **generator**). ChaCha20 with fast key erasure: every output runs ONE keystream under the
//! current key (zero nonce — the key is never used twice); the keystream's first 32 bytes
//! REPLACE the key before a byte of output is copied out, the rest is the output, the scratch
//! is wiped. Keyed from the conditioner; a reseed is key = SHA-256(old key || fresh
//! conditioned output). Without a key there is no output — an error, never a zero buffer.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (key erasure and reseed against the cipher and the hash
//!   directly), tests/pipeline.rs (through-tests)

use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use sha2::{Digest, Sha256};

use crate::secret::{wipe, Secret32};
use crate::MAX_ENTROPY_BYTES;

/// Why the generator produced nothing (no byte of any key in it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenError {
    /// Not keyed yet (or erased after a latched source failure).
    NotSeeded,
    /// More than `MAX_ENTROPY_BYTES` asked in one output.
    Oversized,
}

/// The fast-key-erasure generator.
#[derive(Debug, Default)]
pub struct Generator {
    key: Option<Secret32>,
}

impl Generator {
    pub const fn new() -> Self {
        Generator { key: None }
    }

    /// `true` once keyed.
    pub const fn seeded(&self) -> bool {
        self.key.is_some()
    }

    /// Key from a conditioner output; when keyed already, reseed:
    /// key = SHA-256(old key || `fresh`).
    pub fn seed(&mut self, fresh: &Secret32) {
        match self.key.as_mut() {
            None => self.key = Some(Secret32::new(*fresh.expose())),
            Some(key) => {
                let mut hash = Sha256::new();
                hash.update(key.expose());
                hash.update(fresh.expose());
                let mut next: [u8; 32] = hash.finalize().into();
                key.replace(&next);
                wipe(&mut next);
            }
        }
    }

    /// Fill `out` (1..=`MAX_ENTROPY_BYTES`). The key is replaced by the keystream's first 32
    /// bytes BEFORE `out` receives a byte.
    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), GenError> {
        if out.len() > MAX_ENTROPY_BYTES {
            return Err(GenError::Oversized);
        }
        let key = self.key.as_mut().ok_or(GenError::NotSeeded)?;
        let mut stream = [0u8; 32 + MAX_ENTROPY_BYTES];
        let used = 32 + out.len();
        let mut cipher = ChaCha20::new(&(*key.expose()).into(), &[0u8; 12].into());
        cipher.apply_keystream(&mut stream[..used]);
        let mut next = [0u8; 32];
        next.copy_from_slice(&stream[..32]);
        key.replace(&next);
        wipe(&mut next);
        out.copy_from_slice(&stream[32..used]);
        wipe(&mut stream);
        Ok(())
    }

    /// Forget the key (a latched source failure): nothing is served until a restart.
    pub fn erase(&mut self) {
        self.key = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(byte: u8) -> Generator {
        let mut g = Generator::new();
        g.seed(&Secret32::new([byte; 32]));
        g
    }

    fn key_of(g: &Generator) -> [u8; 32] {
        match g.key.as_ref() {
            Some(k) => *k.expose(),
            None => panic!("not keyed"),
        }
    }

    /// The cipher itself under `key`: `n` keystream bytes from block 0, zero nonce.
    fn keystream(key: [u8; 32], n: usize) -> Vec<u8> {
        let mut buf = vec![0u8; n];
        ChaCha20::new(&key.into(), &[0u8; 12].into()).apply_keystream(&mut buf);
        buf
    }

    #[test]
    fn generator_erases_its_key_before_output() {
        let mut g = keyed(7);
        let before = key_of(&g);
        let mut a = [0u8; 48];
        assert_eq!(g.fill(&mut a), Ok(()));
        let after = key_of(&g);
        // The new key is the keystream's first 32 bytes, the output the bytes after them —
        // the output never shares a byte position with the key that replaced the old one.
        let ks = keystream(before, 32 + a.len());
        assert_eq!(after.as_slice(), &ks[..32]);
        assert_eq!(a.as_slice(), &ks[32..]);
        assert_ne!(after, before, "the key after an output is not the key before");
        let mut b = [0u8; 48];
        assert_eq!(g.fill(&mut b), Ok(()));
        assert_ne!(a, b, "two outputs differ");
        assert_ne!(key_of(&g), after);
        // The output never contains the key it left behind.
        let next = key_of(&g);
        assert!(!b.windows(32).any(|w| w == next.as_slice()));
    }

    #[test]
    fn reseed_changes_the_key() {
        let mut g = keyed(1);
        let old = key_of(&g);
        let fresh = [9u8; 32];
        g.seed(&Secret32::new(fresh));
        let mut h = Sha256::new();
        h.update(old);
        h.update(fresh);
        let expect: [u8; 32] = h.finalize().into();
        assert_eq!(key_of(&g), expect, "reseed = SHA-256(old key || fresh)");
        assert_ne!(key_of(&g), old);
        assert_ne!(key_of(&g), fresh, "the fresh input alone is not the key");
    }

    #[test]
    fn test_reject_output_before_seed_and_oversized() {
        let mut g = Generator::new();
        let mut out = [0xAAu8; 16];
        assert_eq!(g.fill(&mut out), Err(GenError::NotSeeded));
        assert_eq!(out, [0xAA; 16], "nothing written without a key");
        let mut g = keyed(3);
        let mut big = vec![0u8; MAX_ENTROPY_BYTES + 1];
        assert_eq!(g.fill(&mut big), Err(GenError::Oversized));
        g.erase();
        assert!(!g.seeded());
        assert_eq!(g.fill(&mut out), Err(GenError::NotSeeded));
    }
}
