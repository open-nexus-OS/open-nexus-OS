// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the conditioner of rngd's pipeline (ADR-0108 §4: source → health → **conditioner**
//! → generator). SHA-256 over the raw bytes the health stage admitted, one 32-byte output per
//! `OUTPUT_CLAIMED_BITS` (512) bits of CLAIMED min-entropy: at the TRNG's 4 bits per byte that
//! is 128 raw bytes, at virtio-rng's 8 bits 64. A block is split exactly at the claim: the rest
//! starts the next output. The hash state holds secret input; nothing here is formatted.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/pipeline.rs (`conditioner_takes_512_claimed_bits_per_output`)

use sha2::{Digest, Sha256};

use crate::secret::{wipe, Secret32};

/// Claimed min-entropy bits of raw input per 32-byte (256-bit) output: twice the output.
pub const OUTPUT_CLAIMED_BITS: u32 = 512;

/// SHA-256 over admitted raw input.
pub struct Conditioner {
    hash: Sha256,
    bits_per_byte: u32,
    have_bits: u32,
}

impl core::fmt::Debug for Conditioner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Conditioner").field("have_bits", &self.have_bits).finish_non_exhaustive()
    }
}

impl Conditioner {
    /// A conditioner for a source that claims `bits` (1..=8, clamped) per raw byte.
    pub fn new(bits: u32) -> Self {
        Conditioner { hash: Sha256::new(), bits_per_byte: bits.clamp(1, 8), have_bits: 0 }
    }

    /// Raw bytes per output at this source's claim.
    pub const fn bytes_per_output(&self) -> usize {
        OUTPUT_CLAIMED_BITS.div_ceil(self.bits_per_byte) as usize
    }

    /// Absorb admitted raw bytes up to the next output's claim. Returns the output when the
    /// claim was reached and the bytes of `raw` not yet absorbed (the caller passes them again;
    /// each call absorbs at least one byte of a non-empty `raw`, so a loop over a block ends).
    pub fn absorb<'a>(&mut self, raw: &'a [u8]) -> (Option<Secret32>, &'a [u8]) {
        let missing = OUTPUT_CLAIMED_BITS.saturating_sub(self.have_bits);
        let need = missing.div_ceil(self.bits_per_byte) as usize;
        let take = need.min(raw.len());
        let (now, rest) = raw.split_at(take);
        self.hash.update(now);
        self.have_bits = self.have_bits.saturating_add(take as u32 * self.bits_per_byte);
        if self.have_bits < OUTPUT_CLAIMED_BITS {
            return (None, rest);
        }
        let hash = core::mem::replace(&mut self.hash, Sha256::new());
        let mut out: [u8; 32] = hash.finalize().into();
        let secret = Secret32::new(out);
        wipe(&mut out);
        self.have_bits = 0;
        (Some(secret), rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each output is SHA-256 of exactly the raw bytes that carry its claim, however the
    /// blocks were cut.
    #[test]
    fn an_output_is_the_hash_of_exactly_its_claim() {
        let raw: Vec<u8> = (0..300u32).map(|i| (i * 31 + 7) as u8).collect();
        let mut c = Conditioner::new(4);
        let mut outs = Vec::new();
        for chunk in raw.chunks(13) {
            let mut rest = chunk;
            while !rest.is_empty() {
                let (out, left) = c.absorb(rest);
                rest = left;
                outs.extend(out.map(|s| *s.expose()));
            }
        }
        assert_eq!(outs.len(), 2, "300 bytes at 4 bits: two outputs of 128 bytes");
        let first: [u8; 32] = Sha256::digest(&raw[..128]).into();
        let second: [u8; 32] = Sha256::digest(&raw[128..256]).into();
        assert_eq!(outs, vec![first, second]);
    }
}
