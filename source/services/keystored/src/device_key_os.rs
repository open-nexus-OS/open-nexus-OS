// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The device identity key of keystored (os-lite): made once with rngd's entropy, kept
//!   in the state store, used for signatures and for the vault's key (moved out of os_stub.rs)
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal)
//! TEST_COVERAGE: Unit tests below (os-lite); end-to-end via the QEMU device-key persist ladder
//!
//! SECURITY INVARIANTS:
//! - Never log entropy bytes or private key material
//! - Bind policy checks to `sender_service_id` (kernel-provided identity)
//! - A key is made only when the store says that it holds none: a second one would orphan every
//!   record sealed under the first
//! - The private key leaves by no op, and the vault's labels are signed for nobody (RFC-0138)
//!
//! ADR: docs/adr/0017-service-architecture.md, docs/adr/0117

use alloc::vec::Vec;

use statefs::StatefsError;
use zeroize::Zeroizing;

use crate::os_stub::{emit_line, rsp, status_from_statefs_error, MAX_SIGN_PAYLOAD};
use crate::protocol::{
    OP_DEVICE_KEYGEN, OP_DEVICE_RELOAD, OP_DEVICE_SIGN, OP_GET_DEVICE_PRIVKEY,
    OP_GET_DEVICE_PUBKEY, STATUS_DENY, STATUS_KEY_EXISTS, STATUS_KEY_NOT_FOUND, STATUS_MALFORMED,
    STATUS_OK, STATUS_PRIVATE_EXPORT_DENIED, STATUS_TOO_LARGE, STATUS_UNSUPPORTED,
};
use crate::store_os::KeyStore;

/// The device's signing key, once it is made or read.
pub(crate) struct DeviceKeyPair {
    signing_key: Option<ed25519_dalek::SigningKey>,
}

impl DeviceKeyPair {
    pub(crate) const fn new() -> Self {
        Self { signing_key: None }
    }

    pub(crate) fn load_from_bytes(&mut self, bytes: [u8; 32]) {
        self.signing_key = Some(ed25519_dalek::SigningKey::from_bytes(&bytes));
    }

    fn is_generated(&self) -> bool {
        self.signing_key.is_some()
    }

    fn public_key(&self) -> Option<[u8; 32]> {
        self.signing_key.as_ref().map(|sk| sk.verifying_key().to_bytes())
    }

    pub(crate) fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
        use ed25519_dalek::Signer;
        self.signing_key.as_ref().map(|sk| sk.sign(message).to_bytes())
    }
}

/// Where the key that is in memory now came from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    /// It was here, or on the disk.
    Held,
    /// There was none: it is new.
    Made,
}

/// Why there is no key.
pub(crate) enum NoKey {
    Entropy,
    Store(StatefsError),
}

/// Reads the key again if it is not in memory: keystored's first look at the store can come
/// before the store's disk does.
pub(crate) fn held(pair: &mut DeviceKeyPair, store: &mut KeyStore) -> Result<bool, StatefsError> {
    if pair.is_generated() {
        return Ok(true);
    }
    match store.reload_device_key() {
        Ok(Some(bytes)) => {
            pair.load_from_bytes(bytes);
            Ok(true)
        }
        // The store refuses this service for good: its memory side takes over.
        Ok(None) | Err(StatefsError::AccessDenied) => Ok(false),
        Err(err) => Err(err),
    }
}

/// The key, made with `entropy` if the store holds none. It is on the disk before it is used.
pub(crate) fn ensure<E>(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    entropy: E,
) -> Result<Key, NoKey>
where
    E: FnOnce(usize) -> Option<Zeroizing<Vec<u8>>>,
{
    if held(pair, store).map_err(NoKey::Store)? {
        return Ok(Key::Held);
    }
    let bytes = entropy(32).ok_or(NoKey::Entropy)?;
    let seed: Zeroizing<[u8; 32]> =
        Zeroizing::new(bytes.as_slice().try_into().map_err(|_| NoKey::Entropy)?);
    store.set_device_key_bytes(*seed).map_err(NoKey::Store)?;
    pair.load_from_bytes(*seed);
    emit_line("keystored: device key generated");
    Ok(Key::Made)
}

/// DEVICE_KEYGEN: makes the device's key. Needs `device.keygen`.
pub(crate) fn handle_device_keygen(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    sender_service_id: u64,
) -> Vec<u8> {
    handle_device_keygen_with(
        pair,
        store,
        sender_service_id,
        |sid| crate::policy_os::policyd_allows(sid, b"device.keygen"),
        request_entropy_from_rngd,
    )
}

fn handle_device_keygen_with<P, E>(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    sender_service_id: u64,
    policy_check: P,
    entropy_source: E,
) -> Vec<u8>
where
    P: FnOnce(u64) -> bool,
    E: FnOnce(usize) -> Option<Zeroizing<Vec<u8>>>,
{
    if !policy_check(sender_service_id) {
        return rsp(OP_DEVICE_KEYGEN, STATUS_DENY, &[]);
    }
    let status = match ensure(pair, store, entropy_source) {
        Ok(Key::Made) => STATUS_OK,
        Ok(Key::Held) => STATUS_KEY_EXISTS,
        Err(NoKey::Entropy) => {
            emit_line("keystored: entropy request failed");
            STATUS_UNSUPPORTED
        }
        Err(NoKey::Store(err)) => status_from_statefs_error(err),
    };
    rsp(OP_DEVICE_KEYGEN, status, &[])
}

/// GET_DEVICE_PUBKEY: the public key (32 bytes), never the private one. Needs
/// `device.pubkey.read`.
pub(crate) fn handle_get_device_pubkey(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    sender_service_id: u64,
) -> Vec<u8> {
    from_memory(pair, store);
    handle_get_device_pubkey_with(pair, sender_service_id, |sid| {
        crate::policy_os::policyd_allows(sid, b"device.pubkey.read")
    })
}

fn handle_get_device_pubkey_with<P>(
    pair: &DeviceKeyPair,
    sender_service_id: u64,
    policy_check: P,
) -> Vec<u8>
where
    P: FnOnce(u64) -> bool,
{
    if !policy_check(sender_service_id) {
        return rsp(OP_GET_DEVICE_PUBKEY, STATUS_DENY, &[]);
    }
    match pair.public_key() {
        Some(pubkey) => rsp(OP_GET_DEVICE_PUBKEY, STATUS_OK, &pubkey),
        None => rsp(OP_GET_DEVICE_PUBKEY, STATUS_KEY_NOT_FOUND, &[]),
    }
}

fn from_memory(pair: &mut DeviceKeyPair, store: &KeyStore) {
    if let (false, Some(bytes)) = (pair.is_generated(), store.device_key_bytes()) {
        pair.load_from_bytes(bytes);
    }
}

/// DEVICE_SIGN: signs a payload with the device's private key. Policy-gated (TASK-0025 rule in
/// `statefs::derive::device_sign_allowed`): the exact envelope-derivation label needs
/// `crypto.derive.statefs` (or `crypto.sign`); any other payload needs full `crypto.sign`. The
/// vault's labels are signed for nobody, whatever the sender may do: their signature is the
/// vault's key material (RFC-0138). Identity is the kernel's IPC sender.
pub(crate) fn handle_device_sign(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    sender_service_id: u64,
    frame: &[u8],
) -> Vec<u8> {
    let payload = match sign_payload(frame) {
        Ok(payload) => payload,
        Err(status) => return rsp(OP_DEVICE_SIGN, status, &[]),
    };
    let allowed = !crate::vault::is_vault_label(payload)
        && statefs::derive::device_sign_allowed(payload, |cap| {
            crate::policy_os::policyd_allows(sender_service_id, cap.as_bytes())
        });
    if !allowed {
        return rsp(OP_DEVICE_SIGN, STATUS_DENY, &[]);
    }
    from_memory(pair, store);
    match pair.sign(payload) {
        Some(signature) => rsp(OP_DEVICE_SIGN, STATUS_OK, &signature),
        None => rsp(OP_DEVICE_SIGN, STATUS_KEY_NOT_FOUND, &[]),
    }
}

/// The payload of `[K, S, ver, op, payload_len:u32le, payload...]`, or the status to answer.
pub(crate) fn sign_payload(frame: &[u8]) -> Result<&[u8], u8> {
    let (head, payload) = frame.split_first_chunk::<8>().ok_or(STATUS_MALFORMED)?;
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > MAX_SIGN_PAYLOAD {
        return Err(STATUS_TOO_LARGE);
    }
    if payload.len() != len {
        return Err(STATUS_MALFORMED);
    }
    Ok(payload)
}

/// GET_DEVICE_PRIVKEY is intentionally unsupported: private-key export is forbidden.
pub(crate) fn handle_get_device_privkey() -> Vec<u8> {
    rsp(OP_GET_DEVICE_PRIVKEY, STATUS_PRIVATE_EXPORT_DENIED, &[])
}

/// DEVICE_RELOAD: reads the key from the store again, the proof that it survives a boot. Needs
/// `device.key.reload`.
pub(crate) fn handle_device_reload(
    pair: &mut DeviceKeyPair,
    store: &mut KeyStore,
    sender_service_id: u64,
) -> Vec<u8> {
    if !crate::policy_os::policyd_allows(sender_service_id, b"device.key.reload") {
        emit_line("keystored: reload denied by policy");
        return rsp(OP_DEVICE_RELOAD, STATUS_DENY, &[]);
    }
    emit_line("keystored: reload policy ok");
    match store.reload_device_key() {
        Ok(Some(bytes)) => {
            pair.load_from_bytes(bytes);
            rsp(OP_DEVICE_RELOAD, STATUS_OK, &[])
        }
        Ok(None) => rsp(OP_DEVICE_RELOAD, STATUS_KEY_NOT_FOUND, &[]),
        Err(_) => rsp(OP_DEVICE_RELOAD, STATUS_UNSUPPORTED, &[]),
    }
}

/// Entropy from rngd, at most 256 bytes. keystored's reply inbox is shared by all its legs and none
/// of them is in flight here: what else lies in it are answers nobody waits for.
pub(crate) fn request_entropy_from_rngd(n: usize) -> Option<Zeroizing<Vec<u8>>> {
    use nexus_service_topology::slots::keystored as topo;
    let mut bytes = Zeroizing::new(Vec::from_iter(core::iter::repeat_n(0u8, n)));
    nexus_ipc::entropy::fill(topo::RNGD.send, topo::REPLY, &mut bytes, |_| {}).then_some(bytes)
}

#[cfg(all(test, nexus_env = "os", feature = "os-lite"))]
mod tests {
    use super::*;

    const HARNESS: &[u8] = b"selftest-client";

    fn status(frame: &[u8]) -> u8 {
        assert!(frame.len() >= 5);
        frame[4]
    }

    fn keygen(
        pair: &mut DeviceKeyPair,
        store: &mut KeyStore,
        allowed: bool,
        seed: Option<u8>,
    ) -> u8 {
        let sender = nexus_abi::service_id_from_name(HARNESS);
        let entropy = |n| seed.map(|byte| Zeroizing::new(vec![byte; n]));
        status(&handle_device_keygen_with(pair, store, sender, |_| allowed, entropy))
    }

    #[test]
    fn test_reject_device_key_private_export() {
        assert_eq!(status(&handle_get_device_privkey()), STATUS_PRIVATE_EXPORT_DENIED);
    }

    #[test]
    fn test_reject_device_sign_of_the_vaults_label() {
        let mut frame = Vec::from(*b"KS\x01\x0c");
        let label = crate::vault::seal::KEY_LABEL;
        frame.extend_from_slice(&(label.len() as u32).to_le_bytes());
        frame.extend_from_slice(label);
        let mut pair = DeviceKeyPair::new();
        pair.load_from_bytes([7; 32]);
        let sender = nexus_abi::service_id_from_name(b"samgrd");
        let out = handle_device_sign(&mut pair, &mut KeyStore::new_memory(), sender, &frame);
        assert_eq!(status(&out), STATUS_DENY);
    }

    #[test]
    fn test_device_keygen_denied_by_policy() {
        let mut pair = DeviceKeyPair::new();
        let got = keygen(&mut pair, &mut KeyStore::new_memory(), false, Some(0));
        assert_eq!(got, STATUS_DENY);
        assert!(!pair.is_generated());
    }

    #[test]
    fn test_device_keygen_entropy_unavailable() {
        let mut pair = DeviceKeyPair::new();
        let got = keygen(&mut pair, &mut KeyStore::new_memory(), true, None);
        assert_eq!(got, STATUS_UNSUPPORTED);
        assert!(!pair.is_generated());
    }

    #[test]
    fn test_device_keygen_once_and_pubkey() {
        let (mut pair, mut store) = (DeviceKeyPair::new(), KeyStore::new_memory());
        assert_eq!(keygen(&mut pair, &mut store, true, Some(0x5a)), STATUS_OK);
        assert_eq!(keygen(&mut pair, &mut store, true, Some(0x22)), STATUS_KEY_EXISTS);
        let out = handle_get_device_pubkey_with(&pair, 1, |_| true);
        assert_eq!(status(&out), STATUS_OK);
        assert_eq!(u16::from_le_bytes([out[5], out[6]]), 32);
    }

    #[test]
    fn test_device_pubkey_denied_or_missing() {
        let pair = DeviceKeyPair::new();
        let denied = handle_get_device_pubkey_with(&pair, 1, |_| false);
        assert_eq!(status(&denied), STATUS_DENY);
        let missing = handle_get_device_pubkey_with(&pair, 1, |_| true);
        assert_eq!(status(&missing), STATUS_KEY_NOT_FOUND);
    }
}
