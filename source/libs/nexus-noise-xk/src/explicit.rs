// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Transport ciphers with an EXPLICIT nonce (Noise spec §11.4, out-of-order transport):
//! the session layer names every packet's nonce (its packet number) instead of counting it here,
//! so packets may be lost, reordered or duplicated (RFC-0128 §3, QUIC-v2 over UDP). Replay and
//! window checks belong to the caller — this layer seals and opens, nothing else; a reused nonce
//! is the caller's to refuse BEFORE `open`, never detected here.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trip, wrong nonce, tampered associated data, short input)

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Tag};
use zeroize::Zeroize;

use super::{NoiseError, TransportKeys, TAGLEN};

/// The 96-bit ChaChaPoly nonce of the Noise spec (§5.1): 32 zero bits, then `n` little-endian.
/// The one nonce encoding, shared with the handshake's counting cipher states.
pub(super) fn make_nonce(n: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[4..12].copy_from_slice(&n.to_le_bytes());
    out
}

/// One direction's key with a caller-named nonce per packet.
pub struct PacketCipher {
    key: [u8; 32],
}

impl Drop for PacketCipher {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl PacketCipher {
    /// The two directions of a finished handshake: (send, receive).
    pub fn pair(keys: TransportKeys) -> (Self, Self) {
        (Self { key: keys.send }, Self { key: keys.recv })
    }

    /// Seals `plaintext` under nonce `n` with associated data `ad` into `out`; returns the
    /// sealed length (`plaintext.len() + TAGLEN`).
    pub fn seal(
        &self,
        n: u64,
        ad: &[u8],
        plaintext: &[u8],
        out: &mut [u8],
    ) -> Result<usize, NoiseError> {
        let len = plaintext.len();
        if len + TAGLEN > out.len() {
            return Err(NoiseError::BadLength);
        }
        out[..len].copy_from_slice(plaintext);
        let aead = ChaCha20Poly1305::new(&Key::from(self.key));
        let tag = aead
            .encrypt_inout_detached(&make_nonce(n).into(), ad, (&mut out[..len]).into())
            .map_err(|_| NoiseError::Crypto)?;
        out[len..len + TAGLEN].copy_from_slice(tag.as_slice());
        Ok(len + TAGLEN)
    }

    /// Opens `sealed` (ciphertext ‖ tag) under nonce `n` and `ad` into `out`; returns the
    /// plaintext length. Nothing is written to `out` that the caller may trust on an error.
    pub fn open(
        &self,
        n: u64,
        ad: &[u8],
        sealed: &[u8],
        out: &mut [u8],
    ) -> Result<usize, NoiseError> {
        if sealed.len() < TAGLEN {
            return Err(NoiseError::BadLength);
        }
        let len = sealed.len() - TAGLEN;
        if len > out.len() {
            return Err(NoiseError::BadLength);
        }
        out[..len].copy_from_slice(&sealed[..len]);
        let mut tag = [0u8; TAGLEN];
        tag.copy_from_slice(&sealed[len..]);
        let aead = ChaCha20Poly1305::new(&Key::from(self.key));
        if aead
            .decrypt_inout_detached(
                &make_nonce(n).into(),
                ad,
                (&mut out[..len]).into(),
                &Tag::from(tag),
            )
            .is_err()
        {
            out[..len].fill(0);
            return Err(NoiseError::Crypto);
        }
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (PacketCipher, PacketCipher) {
        let a = TransportKeys { send: [7u8; 32], recv: [9u8; 32] };
        let b = TransportKeys { send: [9u8; 32], recv: [7u8; 32] };
        (PacketCipher::pair(a).0, PacketCipher::pair(b).1)
    }

    #[test]
    fn a_packet_opens_under_its_own_nonce_in_any_order() {
        let (tx, rx) = pair();
        let mut s1 = [0u8; 64];
        let mut s2 = [0u8; 64];
        let n1 = tx.seal(1, b"hdr1", b"first", &mut s1).unwrap();
        let n2 = tx.seal(2, b"hdr2", b"second", &mut s2).unwrap();
        let mut out = [0u8; 64];
        assert_eq!(rx.open(2, b"hdr2", &s2[..n2], &mut out).unwrap(), 6);
        assert_eq!(&out[..6], b"second");
        assert_eq!(rx.open(1, b"hdr1", &s1[..n1], &mut out).unwrap(), 5);
        assert_eq!(&out[..5], b"first");
    }

    #[test]
    fn test_reject_open_under_another_nonce() {
        let (tx, rx) = pair();
        let mut s = [0u8; 64];
        let n = tx.seal(5, b"h", b"data", &mut s).unwrap();
        let mut out = [0u8; 64];
        assert_eq!(rx.open(6, b"h", &s[..n], &mut out), Err(NoiseError::Crypto));
        assert_eq!(&out[..4], &[0u8; 4]);
    }

    #[test]
    fn test_reject_tampered_associated_data() {
        let (tx, rx) = pair();
        let mut s = [0u8; 64];
        let n = tx.seal(1, b"QD\x02", b"data", &mut s).unwrap();
        let mut out = [0u8; 64];
        assert_eq!(rx.open(1, b"QD\x03", &s[..n], &mut out), Err(NoiseError::Crypto));
    }

    #[test]
    fn test_reject_short_or_oversize_input() {
        let (tx, rx) = pair();
        let mut out = [0u8; 8];
        assert_eq!(rx.open(1, b"", &[0u8; TAGLEN - 1], &mut out), Err(NoiseError::BadLength));
        assert_eq!(tx.seal(1, b"", &[0u8; 8], &mut out), Err(NoiseError::BadLength));
    }
}
