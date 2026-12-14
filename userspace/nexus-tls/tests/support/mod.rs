// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Helpers shared by the provider suites (tests/provider.rs, tests/provider_sigverify.rs).

use nexus_tls::{crypto_provider, Entropy, EntropyError};
use rustls::crypto::CryptoProvider;

/// Hands out the same bytes on every fill; a request longer than them fails.
pub struct FixedEntropy(pub Vec<u8>);

impl Entropy for FixedEntropy {
    fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError> {
        let src = self.0.get(..out.len()).ok_or(EntropyError)?;
        out.copy_from_slice(src);
        Ok(())
    }
}

pub fn provider_over(entropy: impl Entropy + 'static) -> CryptoProvider {
    crypto_provider(Box::leak(Box::new(entropy)))
}

pub fn provider() -> CryptoProvider {
    provider_over(FixedEntropy((1..=64).collect()))
}

pub fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(s.len() % 2 == 0, "odd hex");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

pub fn flipped(bytes: &[u8], at: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[at] ^= 0x01;
    out
}
