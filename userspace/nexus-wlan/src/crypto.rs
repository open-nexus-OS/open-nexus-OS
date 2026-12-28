// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the key derivations, the message check of a key frame and the wrapping of its key
//! data. Keys live in [`Secret`]: wiped when dropped, compared in constant time, never printed.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/crypto.rs (published vectors, the recorded handshake's keys)

use core::fmt;

use aes::Aes128;
use cmac::Cmac;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use crate::addr::Addr;

/// The longest key data a key frame may carry here. The largest one an access point sends holds
/// its element, a group key and a management key: under 200 bytes.
pub const KEY_DATA_MAX: usize = 512;

/// Key material: wiped on drop, compared in constant time.
#[derive(Clone)]
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    #[must_use]
    pub fn new(bytes: [u8; N]) -> Self {
        Secret(bytes)
    }

    /// Takes the bytes and wipes where they lay.
    #[must_use]
    pub fn take(bytes: &mut [u8; N]) -> Self {
        let secret = Secret(*bytes);
        bytes.zeroize();
        secret
    }

    /// A key read out of a frame; `None` when the length is not the key's.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        <[u8; N]>::try_from(bytes).ok().map(Secret)
    }

    /// The bytes, for the one place that must hand them on.
    #[must_use]
    pub fn expose(&self) -> &[u8; N] {
        &self.0
    }
}

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<const N: usize> PartialEq for Secret<N> {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl<const N: usize> Eq for Secret<N> {}

impl<const N: usize> fmt::Debug for Secret<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({N} bytes)")
    }
}

/// Which hash family a network's key management names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// SHA-1 for the derivation and the message check (WPA2 passphrase).
    Sha1,
    /// SHA-256 for the derivation, AES-CMAC for the message check.
    Sha256,
}

/// The keys of one association.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairKeys {
    /// Checks and signs key frames.
    pub confirm: Secret<16>,
    /// Unwraps the key data of a key frame.
    pub wrap: Secret<16>,
    /// Encrypts the frames between this station and the access point.
    pub traffic: Secret<16>,
}

/// A keyed hash. The key is at most a hash block long, where padding with zeros and the hash's
/// own handling of a short key are the same thing, so no error can arise.
pub(crate) fn keyed<M: KeyInit>(key: &[u8]) -> M {
    let mut block = hmac::digest::Key::<M>::default();
    for (to, from) in block.iter_mut().zip(key) {
        *to = *from;
    }
    let mac = M::new(&block);
    block.as_mut_slice().zeroize();
    mac
}

/// The standard's pseudo-random function over SHA-1: `out` is filled whole.
pub fn prf_sha1(key: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    for (round, chunk) in out.chunks_mut(20).enumerate() {
        let mut mac: Hmac<Sha1> = keyed(key);
        mac.update(label);
        mac.update(&[0]);
        mac.update(context);
        mac.update(&[round as u8]);
        let mut block = mac.finalize().into_bytes();
        for (to, from) in chunk.iter_mut().zip(block.iter()) {
            *to = *from;
        }
        block.as_mut_slice().zeroize();
    }
}

/// The standard's key derivation function over SHA-256: `out` is filled whole.
pub fn kdf_sha256(key: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    let bits = (out.len() * 8) as u16;
    for (round, chunk) in out.chunks_mut(32).enumerate() {
        let mut mac: Hmac<Sha256> = keyed(key);
        mac.update(&(round as u16 + 1).to_le_bytes());
        mac.update(label);
        mac.update(context);
        mac.update(&bits.to_le_bytes());
        let mut block = mac.finalize().into_bytes();
        for (to, from) in chunk.iter_mut().zip(block.iter()) {
            *to = *from;
        }
        block.as_mut_slice().zeroize();
    }
}

/// The association's keys from the network's key, both addresses and both nonces.
#[must_use]
pub fn pair_keys(
    family: Family,
    network: &Secret<32>,
    access_point: Addr,
    station: Addr,
    their_nonce: &[u8; 32],
    our_nonce: &[u8; 32],
) -> PairKeys {
    const LABEL: &[u8] = b"Pairwise key expansion";
    let mut context = [0u8; 76];
    let (low, high) =
        if access_point < station { (access_point, station) } else { (station, access_point) };
    context[..6].copy_from_slice(&low.0);
    context[6..12].copy_from_slice(&high.0);
    let (low, high) =
        if their_nonce < our_nonce { (their_nonce, our_nonce) } else { (our_nonce, their_nonce) };
    context[12..44].copy_from_slice(low);
    context[44..].copy_from_slice(high);

    let mut keys = [0u8; 48];
    match family {
        Family::Sha1 => prf_sha1(network.expose(), LABEL, &context, &mut keys),
        Family::Sha256 => kdf_sha256(network.expose(), LABEL, &context, &mut keys),
    }
    let mut part = [[0u8; 16]; 3];
    for (to, from) in part.iter_mut().zip(keys.as_chunks::<16>().0) {
        *to = *from;
    }
    keys.zeroize();
    let [confirm, wrap, traffic] = &mut part;
    PairKeys {
        confirm: Secret::take(confirm),
        wrap: Secret::take(wrap),
        traffic: Secret::take(traffic),
    }
}

/// The message check of a key frame whose own check field is zero.
#[must_use]
pub fn message_check(family: Family, confirm: &Secret<16>, frame: &[u8]) -> [u8; 16] {
    let mut check = [0u8; 16];
    match family {
        Family::Sha1 => {
            let mut mac: Hmac<Sha1> = keyed(confirm.expose());
            mac.update(frame);
            copy(&mut check, &mac.finalize().into_bytes());
        }
        Family::Sha256 => {
            let mut mac: Cmac<Aes128> = keyed(confirm.expose());
            mac.update(frame);
            copy(&mut check, &mac.finalize().into_bytes());
        }
    }
    check
}

/// Whether two checks are the same, in constant time.
#[must_use]
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// The key data of a key frame, in the clear. Wiped on drop: it holds the group's keys.
pub struct KeyData {
    bytes: [u8; KEY_DATA_MAX],
    len: usize,
}

impl KeyData {
    /// Unwraps `wrapped`. `None` when it is longer than [`KEY_DATA_MAX`], not whole blocks, or was
    /// not wrapped with this key.
    #[must_use]
    pub fn unwrap(wrap: &Secret<16>, wrapped: &[u8]) -> Option<KeyData> {
        let mut data = KeyData { bytes: [0; KEY_DATA_MAX], len: wrapped.len().checked_sub(8)? };
        if data.len == 0 || data.len > KEY_DATA_MAX {
            return None;
        }
        let cipher = aes_kw::KwAes128::new(wrap.expose().into());
        cipher.unwrap_key(wrapped, &mut data.bytes).ok()?;
        Some(data)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }
}

impl Drop for KeyData {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl fmt::Debug for KeyData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyData({} bytes)", self.len)
    }
}

/// Wraps key data as an access point does (the model access point and the tests use it). `plain`
/// is whole blocks of 8; `out` takes 8 bytes more. `None` when a length does not fit.
#[must_use]
pub fn wrap_key_data<'a>(wrap: &Secret<16>, plain: &[u8], out: &'a mut [u8]) -> Option<&'a [u8]> {
    aes_kw::KwAes128::new(wrap.expose().into()).wrap_key(plain, out).ok()
}

fn copy(to: &mut [u8], from: &[u8]) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = *from;
    }
}
