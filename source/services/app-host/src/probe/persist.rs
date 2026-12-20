// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `@persist` round trip of a restorable app (TASK-0333 6e-1, RFC-0100 §6,
//! ADR-0086). The DSL runtime owns the codec (`NXPS` v1, name-keyed, per-entry tolerant); THIS
//! module owns where the bytes live: the app's own record in statefsd (`/state/app/@self/persist`
//! over the `svc.state` route execd provisioned iff the manifest said `restorable = true`; the
//! `@self` token is the sender's kernel identity, resolved by statefsd). The snapshot is written
//! when the compositor says the window is HIDDEN (the lifecycle grace runs; the authority may
//! freeze and memd may kill the process after it) and when the window closes; it is read ONCE at
//! mount, before the initial effects, so service-loaded data still refreshes over the stale copy.
//! Bounded both ways: a snapshot over `MAX_SNAPSHOT_BYTES` is not written (and said), a reply
//! over the buffer is not read. An app without the route sees `None` and nothing else — the
//! route is the capability.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: codec in `nexus_dsl_runtime::persist::tests`; the chain on the usb-visible
//! lane (`apphost: persist saved (…)`, `SELFTEST: app restore ok (…)`)

use super::{raw_marker, DslApp};
use crate::svc_call::{call_at_close, call_blocking, exchange};
use crate::svc_calls::Owe;
use alloc::vec::Vec;
use statefs::protocol as proto;

/// The app's own record (statefsd rewrites `@self` to the sender's identity).
const KEY: &str = "/state/app/@self/persist";
/// The most a snapshot may weigh: durable SMALL state (a few fields), never a document.
const MAX_SNAPSHOT_BYTES: usize = 2048;
/// The reply buffer: the GET header (9 bytes, 17 with a nonce) and the snapshot.
const REPLY_BUF: usize = MAX_SNAPSHOT_BYTES + 64;

/// Why a snapshot is written — the marker names it.
#[derive(Clone, Copy)]
pub(super) enum Reason {
    /// The compositor said the window is hidden (the grace before a freeze).
    Hidden,
    /// The window closed; the process exits right after.
    Close,
    /// The compositor died (RFC-0112): the window waits for the next one.
    Compositor,
}

impl Reason {
    const fn name(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Close => "close",
            Self::Compositor => "compositor",
        }
    }

    /// The owed write of a reason whose app lives on (`None`: the close writes at once).
    const fn owe(self) -> Option<Owe> {
        match self {
            Self::Hidden => Some(Owe::SaveHidden),
            Self::Compositor => Some(Owe::SaveCompositor),
            Self::Close => None,
        }
    }
}

/// The `svc.state` route: its SEND slot and the kernel id of the service behind it, if the
/// launcher provisioned it (`restorable = true`).
fn state_route() -> Option<(u32, u64)> {
    nexus_sdk_routes::route_for_svc("state")
        .map(|r| (r.child_slot, nexus_abi::service_id_from_name(r.route.as_bytes())))
}

/// The stored snapshot, if the app is restorable and has one. Silent when the route is absent
/// (not restorable), the record is missing (first launch) or the reply is malformed.
///
/// Runs ONCE at mount, before the event loop is armed: no effect call can be in flight on the
/// inbox then, so the waiting exchange cannot take another call's reply. Once armed it refuses
/// (said) — a deferred read would mount the app without its record and look like a first launch.
pub(super) fn load() -> Option<Vec<u8>> {
    let (slot, _) = state_route()?;
    if crate::ui_wait::armed() {
        raw_marker("apphost: persist load FAIL (event loop armed)");
        return None;
    }
    let req = proto::encode_key_only_request(proto::OP_GET, KEY).ok()?;
    let mut resp = [0u8; REPLY_BUF];
    let len = call_blocking(slot, &req, &mut resp)?;
    match proto::decode_get_response(&resp[..len]) {
        Ok(bytes) if !bytes.is_empty() && bytes.len() <= MAX_SNAPSHOT_BYTES => Some(bytes),
        Ok(_) => None,
        Err(statefs::StatefsError::NotFound) => None,
        Err(_) => {
            raw_marker("apphost: persist load FAIL (bad reply)");
            None
        }
    }
}

/// Writes the runtime's `@persist` snapshot (nothing when the program has no persisted field
/// or the app is not restorable). The marker says how many fields and bytes went.
///
/// The waiting exchange never shares the inbox with an effect call in flight (`svc_calls.rs`):
/// - hidden / compositor gone — the app lives on: with calls out the write is OWED and the
///   reply that empties the call table writes the newest snapshot (`probe/calls.rs`); no reply
///   is dropped.
/// - close — the process ends right after: nothing can be owed, so the write goes out at once
///   and the close reads the inbox until the state service's own answer, dropping the replies
///   of calls nobody will resume (`svc_call::call_at_close`).
pub(super) fn save(app: &DslApp, reason: Reason) {
    let Some((slot, sid)) = state_route() else { return };
    let Some(bytes) = app.view.runtime.persist_snapshot() else { return };
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        raw_marker(&alloc::format!(
            "apphost: persist FAIL (snapshot {} bytes over {MAX_SNAPSHOT_BYTES})",
            bytes.len()
        ));
        return;
    }
    let fields = entries(&bytes);
    let Ok(req) = proto::encode_put_request(KEY, &bytes) else { return };
    let mut resp = [0u8; 64];
    let calls = &app.host.replay.calls;
    let got = match reason.owe() {
        None => call_at_close(calls, sid, slot, &req, &mut resp),
        Some(owe) => match exchange(slot, &req, &mut resp) {
            Ok(got) => got,
            Err(_deferred) => {
                calls.borrow_mut().owe(owe);
                return;
            }
        },
    };
    let Some(len) = got else {
        raw_marker("apphost: persist FAIL (state route unreachable)");
        return;
    };
    match proto::decode_status_response(proto::OP_PUT, &resp[..len]) {
        Ok(proto::STATUS_OK) => raw_marker(&alloc::format!(
            "apphost: persist saved (fields={fields} bytes={} reason={})",
            bytes.len(),
            reason.name()
        )),
        Ok(status) => {
            raw_marker(&alloc::format!("apphost: persist FAIL (status={status})"));
        }
        Err(_) => raw_marker("apphost: persist FAIL (bad reply)"),
    }
}

/// Writes the snapshot of a mounted app; nothing without one.
pub(super) fn save_app(app: Option<&DslApp>, reason: Reason) {
    if let Some(dsl) = app {
        save(dsl, reason);
    }
}

/// The compositor's sighting of THIS window (`OP_SURFACE_SEEN`, ADR-0086): `true` when `frame`
/// was one. Hidden = the lifecycle grace runs — the `@persist` fields go to the app's own record
/// now, before the authority freezes the process and memd may kill it.
pub(super) fn absorb_seen(frame: &[u8], app: Option<&DslApp>) -> bool {
    use nexus_display_proto::surface_seen::{decode_surface_seen, SEEN_HIDDEN};
    let Some(seen) = decode_surface_seen(frame) else { return false };
    if seen == SEEN_HIDDEN {
        save_app(app, Reason::Hidden);
    }
    true
}

/// The entry count a snapshot header carries (`NXPS`, version, `u16le`).
pub(super) fn entries(snapshot: &[u8]) -> u16 {
    match snapshot.get(5..7) {
        Some(&[lo, hi]) => u16::from_le_bytes([lo, hi]),
        _ => 0,
    }
}
