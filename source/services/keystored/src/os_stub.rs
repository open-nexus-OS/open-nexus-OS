// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Keystored (os-lite) — the service loop and the dispatch of its wire: the key-value ops
//!   (`shim_os`), the device key (`device_key_os`), the vault (`vault_os`), verify and sign
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (os-lite); the QEMU ladder's `keystored` markers
//! ADR: docs/adr/0017-service-architecture.md, docs/adr/0117 (the vault)
//!
//! SECURITY INVARIANTS:
//! - Never log entropy bytes or private key material
//! - Bind policy checks to `sender_service_id` (kernel-provided identity)
//! - Deny-by-default via policyd for sensitive operations

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

use core::fmt;
use core::marker::PhantomData;

use nexus_ipc::service_loop::{NotifySource, Request, Responder, ServiceLoop};
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_service_topology::slots::keystored as topo;
use statefs::StatefsError;
use zeroize::Zeroizing;

use crate::device_key_os::{self as device_key, DeviceKeyPair};
use crate::protocol::*;
use crate::shim_os;
use crate::store_os::KeyStore;
use crate::vault_os::{self, VaultService};

/// Result type surfaced by the lite keystored shim.
pub type LiteResult<T> = Result<T, ServerError>;

/// Placeholder transport trait retained for API compatibility.
pub trait Transport {
    /// Associated error type for the transport.
    type Error;
}

/// Stub transport wrapper; no runtime transport support in os-lite yet.
pub struct IpcTransport<T> {
    _marker: PhantomData<T>,
}

impl<T> IpcTransport<T> {
    /// Constructs the transport wrapper.
    pub fn new(_server: T) -> Self {
        Self { _marker: PhantomData }
    }
}

/// Notifies init once the service reports readiness.
pub struct ReadyNotifier(Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    /// Creates a notifier from the provided closure.
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(Box::new(func))
    }

    /// Signals readiness to the caller.
    pub fn notify(self) {
        (self.0)();
    }
}

/// Transport level errors surfaced by the shim implementation.
#[derive(Debug)]
pub enum TransportError {
    /// Transport support is not yet implemented in the os-lite runtime.
    Unsupported,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "transport unsupported"),
        }
    }
}

/// Server level errors.
#[derive(Debug)]
pub enum ServerError {
    /// Functionality not yet implemented in the os-lite path.
    Unsupported(&'static str),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg) => write!(f, "{msg} unsupported"),
        }
    }
}

impl From<TransportError> for ServerError {
    fn from(_err: TransportError) -> Self {
        Self::Unsupported("transport")
    }
}

/// Runs the keystored daemon with the provided transport (stubbed).
pub fn run_with_transport<T: Transport>(_transport: &mut T) -> LiteResult<()> {
    Err(ServerError::Unsupported("keystored run_with_transport"))
}

/// Runs the keystored daemon using the default transport (stubbed).
pub fn run_default() -> LiteResult<()> {
    Err(ServerError::Unsupported("keystored run_default"))
}

/// Runs the keystored daemon using the default transport and anchor set (stubbed).
pub fn run_with_transport_default_anchors<T: Transport>(_transport: &mut T) -> LiteResult<()> {
    Err(ServerError::Unsupported("keystored run_with_transport_default_anchors"))
}

/// Main service loop (`nexus_ipc::service_loop`); notifies readiness first.
pub fn service_main_loop(notifier: ReadyNotifier) -> LiteResult<()> {
    // Signal readiness to init as early as possible; init sequences service spawns based on this.
    notifier.notify();
    // Emit readiness marker early to keep `scripts/qemu-test.sh` marker ordering stable.
    // The service may still need to wait for late-bound slots before handling some operations.
    let _ = nexus_service_entry::ready("keystored: ready");
    // Boot init is done — flush keystored's folded markers as one `keystored N/N OK <ms>` grid line
    // (interactive boots only; no-op in proof). After this, later runtime markers print raw.
    nexus_abi::service_verdict_flush("keystored");
    let server = route_keystored_blocking().ok_or(ServerError::Unsupported("ipc route failed"))?;
    // Identity-binding hardening (bring-up semantics):
    //
    // This keystore implementation is a bring-up shim. To avoid cross-service key collisions and
    // "ambient" overwrites, we scope keys to the kernel-derived sender service identity.
    //
    // NOTE: this is not a full policy model; it is a safety floor until policyd-mediated access
    // control is wired for the keystore protocol.
    let store = KeyStore::new();
    // Device identity keypair (OS-lite bring-up).
    let mut device_keypair = DeviceKeyPair::new();
    if let Some(bytes) = store.device_key_bytes() {
        device_keypair.load_from_bytes(bytes);
    }
    let mut state = State {
        server,
        store,
        device_keypair,
        vault: VaultService::new(),
        logged_capmove: false,
        logged_capmove_req: false,
    };
    vault_os::watch_session();
    // The loop's ONE request buffer is the transport cap (`MAX_REQUEST_FRAME` is that cap):
    // no request is cut. A request can hold a secret (the vault's put): none stays behind.
    ServiceLoop::new("keystored", topo::SERVER, on_request)
        .with_notifies([NotifySource {
            recv_slot: topo::SESSION_WATCH.recv,
            on_frame: |state: &mut State, _hdr, frame| state.vault.on_session(frame),
        }])
        .wiping_frames()
        .run(&mut state)
}

/// What the loop's request handler works on.
struct State {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
    store: KeyStore,
    device_keypair: DeviceKeyPair,
    vault: VaultService,
    logged_capmove: bool,
    logged_capmove_req: bool,
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let frame = request.frame;
    if responder.has_cap() && !state.logged_capmove {
        emit_line("keystored: capmove seen");
        state.logged_capmove = true;
    }
    if !state.logged_capmove_req && shim_os::is_capmove_miss_get(frame) {
        emit_line("keystored: capmove req");
        state.logged_capmove_req = true;
    }
    let rsp = handle_frame(state, request.sender_service_id, frame);
    // The answer leaves at once (never parked), as before the loop.
    if let Some(reply) = responder.take_cap() {
        let _ = reply.reply_and_close(&rsp);
    } else {
        let _ = state.server.send(&rsp, Wait::Blocking);
    }
}

fn route_keystored_blocking() -> Option<KernelServer> {
    // The declared server pair is pinned before keystored runs (TASK-0324 P4): present, or
    // init is broken — one look, never a wait against a clock (TASK-0370 P0).
    const RECV_SLOT: u32 = topo::SERVER.recv;
    const SEND_SLOT: u32 = topo::SERVER.send;
    // `KernelServer::new_with_slots` does not validate capability presence; probe via cap_clone.
    let recv_ok = nexus_abi::cap_clone(RECV_SLOT).map(nexus_abi::cap_close).is_ok();
    let send_ok = nexus_abi::cap_clone(SEND_SLOT).map(nexus_abi::cap_close).is_ok();
    if !(recv_ok && send_ok) {
        return None;
    }
    KernelServer::new_with_slots(RECV_SLOT, SEND_SLOT).ok()
}

// The inline verify payload bound must be a limit keystored can actually
// RECEIVE, not an aspiration: the shared allocating recv path truncates at
// 512 bytes, so the old 1 MiB claim was unreachable by a factor of 2000 and
// turned every larger request into a bogus "malformed". The service now
// receives into its own buffer sized to exactly this contract.
/// Largest request frame keystored accepts. Pinned to the KERNEL's own
/// per-message bound (`ipc::endpoint` MAX_FRAME_BYTES = 8 KiB): a service
/// buffer larger than the transport can carry is not "generous", it makes
/// the receive call itself fail.
const MAX_REQUEST_FRAME: usize = nexus_abi::IPC_PAYLOAD_MAX;
/// Verify payload = frame minus the fixed header/key/signature prefix.
const MAX_VERIFY_PAYLOAD: usize = MAX_REQUEST_FRAME - (4 + 4 + 32 + 64);
pub(crate) const MAX_SIGN_PAYLOAD: usize = 1 * 1024 * 1024;

fn handle_frame(state: &mut State, sender: u64, frame: &[u8]) -> Zeroizing<Vec<u8>> {
    let State { store, device_keypair: pair, vault, .. } = state;
    // Request: [K, S, ver, op, ...]
    if frame.len() < 4 || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return rsp(OP_GET, STATUS_MALFORMED, &[]).into();
    }
    let op = frame[3];
    if frame[2] != VERSION {
        return rsp(op, STATUS_UNSUPPORTED, &[]).into();
    }
    let answer = match op {
        nexus_wire::vault::OP_ITEM_PUT..=nexus_wire::vault::OP_LOGIN_CHECK => {
            return vault.handle(pair, store, sender, op, frame);
        }
        OP_VERIFY => handle_verify(frame),
        OP_SIGN => handle_sign(sender, frame),
        OP_DEVICE_KEYGEN => device_key::handle_device_keygen(pair, store, sender),
        OP_GET_DEVICE_PUBKEY => device_key::handle_get_device_pubkey(pair, store, sender),
        OP_DEVICE_SIGN => device_key::handle_device_sign(pair, store, sender, frame),
        OP_GET_DEVICE_PRIVKEY => device_key::handle_get_device_privkey(),
        OP_DEVICE_RELOAD => {
            emit_line("keystored: rx reload");
            device_key::handle_device_reload(pair, store, sender)
        }
        _ => shim_os::handle(store, sender, op, frame),
    };
    answer.into()
}

fn handle_verify(frame: &[u8]) -> Vec<u8> {
    // VERIFY request:
    // [K, S, ver, OP_VERIFY, payload_len:u32le, pubkey(32), sig(64), payload...]
    const HEADER_LEN: usize = 4 + 4 + 32 + 64;
    if frame.len() < HEADER_LEN {
        return rsp(OP_VERIFY, STATUS_MALFORMED, &[]);
    }
    let payload_len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
    if payload_len > MAX_VERIFY_PAYLOAD {
        return rsp(OP_VERIFY, STATUS_TOO_LARGE, &[]);
    }
    let expected = HEADER_LEN.saturating_add(payload_len);
    if frame.len() != expected {
        return rsp(OP_VERIFY, STATUS_MALFORMED, &[]);
    }
    let key_start = 8;
    let key_end = key_start + 32;
    let sig_start = key_end;
    let sig_end = sig_start + 64;
    let payload_start = sig_end;
    let payload_end = payload_start + payload_len;

    let mut pubkey = [0u8; 32];
    pubkey.copy_from_slice(&frame[key_start..key_end]);
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&frame[sig_start..sig_end]);
    let payload = &frame[payload_start..payload_end];

    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let key = match VerifyingKey::from_bytes(&pubkey) {
        Ok(key) => key,
        Err(_) => return rsp(OP_VERIFY, STATUS_MALFORMED, &[]),
    };
    let sig = Signature::from_bytes(&signature);
    let ok = key.verify(payload, &sig).is_ok();
    rsp(OP_VERIFY, STATUS_OK, &[if ok { 1 } else { 0 }])
}

fn handle_sign(sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    // SIGN request: [K, S, ver, OP_SIGN, payload_len:u32le, payload...]
    if let Err(status) = device_key::sign_payload(frame) {
        return rsp(OP_SIGN, status, &[]);
    }
    if !crate::policy_os::policyd_allows(sender_service_id, b"crypto.sign") {
        return rsp(OP_SIGN, STATUS_DENY, &[]);
    }

    // NOTE: Device-identity signing is handled via OP_DEVICE_SIGN.
    rsp(OP_SIGN, STATUS_UNSUPPORTED, &[])
}

/// keystored's answer: [K, S, ver, op|0x80, status, val_len:u16le, val...]
pub(crate) fn rsp(op: u8, status: u8, value: &[u8]) -> Vec<u8> {
    encode_response(op, status, value)
}

pub(crate) fn status_from_statefs_error(err: StatefsError) -> u8 {
    match err {
        StatefsError::NotFound => STATUS_NOT_FOUND,
        StatefsError::AccessDenied => STATUS_DENY,
        StatefsError::ValueTooLarge | StatefsError::KeyTooLong => STATUS_TOO_LARGE,
        StatefsError::InvalidKey | StatefsError::Corrupted => STATUS_MALFORMED,
        StatefsError::IoError | StatefsError::ReplayLimitExceeded => STATUS_UNSUPPORTED,
        // TASK-0025 envelope refusals (integrity/anti-rollback) => deny.
        StatefsError::IntegrityViolation | StatefsError::RollbackDetected => STATUS_DENY,
        // RFC-0072 EDQUOTA: the store is full for this subject — a size-class refusal.
        StatefsError::QuotaExceeded => STATUS_TOO_LARGE,
        // Transient quiesce that outlived the client's retry budget.
        StatefsError::Busy => STATUS_UNSUPPORTED,
    }
}

/// Touches schema types to keep host parity; no-op in the stub.
pub fn touch_schemas() {}

pub(crate) fn emit_line(message: &str) {
    // Verdict folding: tally this marker into keystored's `keystored N/N` verdict. In an interactive
    // boot a routine marker is suppressed (folded); a failure — or any marker in a proof boot —
    // prints live & raw (so `verify-uart` is unaffected). Alloc-free counters in nexus-abi.
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}

#[cfg(all(test, nexus_env = "os", feature = "os-lite"))]
mod tests {
    use super::*;

    fn sign(sender: &[u8], len: u32, payload: &[u8]) -> u8 {
        let mut frame = Vec::from([MAGIC0, MAGIC1, VERSION, OP_SIGN]);
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(payload);
        handle_sign(nexus_abi::service_id_from_name(sender), &frame)[4]
    }

    #[test]
    fn test_reject_sign_without_policy() {
        assert_eq!(sign(b"demo.testsvc", 8, &[0; 8]), STATUS_DENY);
    }

    #[test]
    fn test_reject_sign_oversized_payload() {
        assert_eq!(sign(b"samgrd", MAX_SIGN_PAYLOAD as u32 + 1, &[]), STATUS_TOO_LARGE);
    }
}
