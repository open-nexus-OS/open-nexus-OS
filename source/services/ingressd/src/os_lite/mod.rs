// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: ingressd OS-lite service (RFC-0092 Layer B, TASK-0052 P3) on the ONE service loop
//! (TASK-0370 P0): `ServiceLoop { request; notifies [NET_EVENTS]; on_drained }`. Intents arrive
//! on the server endpoint with the kernel-attributed sender; `dispatch::handle_frame` turns
//! each into a verdict (policyd is asked for the DECLARED subject's `net.expose` — unreachable
//! ⇒ refused) and the reply rides the caller's moved cap. The data plane is a socket contract
//! v2 session (RFC-0105 §2, `nexus_net::client`) opened before the loop starts: the stack's
//! events wake the loop through the `NET_EVENTS` notify source and the drained hook acts on
//! every queued event, then arms the session's ring and re-checks before it parks. No timer,
//! no yield, no retry: an accept, a backend dial and a relay step each follow their event.
//! Markers: `ingressd: ready` once the session is open (or `ingressd: FAIL session …` and every
//! intent is refused), `ingressd: port open (port=…, proto=…)` after the NIC-facing listener is
//! bound AND the intent registered, `ingressd: deny (reason=…)` for every refusal.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU markers (scripts/qemu-test.sh), the pure core's unit tests, the client
//!   library's host tests (`nexus_net::client`)
//! RFC: docs/rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md,
//!   docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md

pub(crate) mod gateway;
pub(crate) mod print;

use nexus_ipc::policyd::{check_cap_on, CapDecision};
use nexus_ipc::service_loop::{AfterDrain, NotifySource, Request, Responder, ServiceLoop};
use nexus_net::client::Session;
use nexus_service_topology::slots::ingressd as topo;

use crate::dispatch::{handle_frame, Event};
use crate::intent::{HostError, IntentHost, Registry, MAX_OPEN_EXPOSURES};
use crate::table::generated::EXPOSE_ENTRIES;
use crate::wire::{decode_request, encode_expose_reply, Reason, STATUS_DENY, STATUS_REPLY_LEN};

use gateway::Gateway;
use print::Line;

/// The session number ingressd chooses (one session per process).
const SESSION_NUMBER: u32 = 1;

/// Why the service could not come up — nothing: the declared slots are pinned before resume
/// and the loop never returns; kept as the entry's error type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {}

/// policyd over the declared slots: `OP_CHECK_CAP_DELEGATED(subject, "net.expose")`.
struct OsIntentHost;

impl IntentHost for OsIntentHost {
    fn expose_capability(&mut self, subject: u64) -> Result<bool, HostError> {
        match check_cap_on(
            topo::POLICYD.send,
            topo::REPLY.send,
            topo::REPLY.recv,
            subject,
            b"net.expose",
        ) {
            CapDecision::Allow => Ok(true),
            CapDecision::Deny => Ok(false),
            CapDecision::Unreachable => Err(HostError),
        }
    }
}

/// Everything the loop owns (one thread, no lock).
struct Ingress {
    reg: Registry<'static, MAX_OPEN_EXPOSURES>,
    host: OsIntentHost,
    gw: Gateway,
    /// `None`: the session could not be opened — every intent is refused (fail closed).
    net: Option<Session>,
}

fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

/// One intent frame → one verdict (and the data plane's part of it).
fn on_request(s: &mut Ingress, request: &Request<'_>, responder: &mut Responder<'_>) {
    let sid = request.sender_service_id;
    let frame = request.frame;
    let mut out = [0u8; STATUS_REPLY_LEN];
    let outcome = handle_frame(&mut s.reg, &mut s.host, sid, frame, &mut out);
    let mut reply_len = outcome.reply_len;
    match outcome.event {
        Event::Opened { idx, port, proto } => {
            let Some(entry) = s.reg.table().get(idx).copied() else { return };
            let opened = s.net.as_mut().is_some_and(|net| s.gw.open(net, idx, &entry).is_ok());
            if opened {
                Line::prefixed("port open (port=")
                    .push_dec(u64::from(port))
                    .push(b", proto=")
                    .push_str(proto.label())
                    .push(b")")
                    .emit();
            } else {
                // The stack refused or is not there: the intent is NOT registered.
                Line::prefixed("port open FAIL (port=")
                    .push_dec(u64::from(port))
                    .push(b", proto=")
                    .push_str(proto.label())
                    .push(b")")
                    .emit_raw();
                let _ = s.reg.close(entry.subject_id, port, proto);
                if let Ok(req) = decode_request(frame) {
                    reply_len = encode_expose_reply(
                        req.op,
                        req.nonce,
                        STATUS_DENY,
                        Reason::Limit,
                        &mut out,
                    )
                    .unwrap_or(0);
                }
            }
        }
        Event::Closed { idx, .. } => {
            if let Some(net) = s.net.as_mut() {
                s.gw.close(net, idx);
            }
        }
        Event::Denied { reason } => s.gw.deny(sid, reason, now_ns()),
        Event::Status | Event::Malformed | Event::Unsupported => {}
    }
    if reply_len > 0 {
        let _ = responder.reply(&out[..reply_len]);
    }
}

/// A wake frame of the event endpoint: the work is the drained hook's.
fn on_net_wake(_s: &mut Ingress, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// Once per wake: every queued event, then park only on an armed, empty ring.
fn drained(s: &mut Ingress, now: u64) -> AfterDrain {
    let Some(net) = s.net.as_mut() else { return AfterDrain::Park };
    net.disarm();
    s.gw.on_events(net, &mut s.reg, now);
    match net.arm_park() {
        Ok(true) => AfterDrain::Park,
        Ok(false) => AfterDrain::Again,
        Err(_) => {
            // The stack broke the session's ring: no data plane from here on.
            Line::prefixed("FAIL session (event ring)").emit_raw();
            s.net = None;
            AfterDrain::Park
        }
    }
}

/// The gateway; never returns.
pub fn service_main_loop() -> Result<(), GatewayError> {
    // Verdict folding (RFC-0068): routine markers fold in interactive boots.
    nexus_abi::service_verdict_arm();
    let net =
        match Session::open(topo::NETSTACKD.send, topo::REPLY, topo::NET_EVENTS, SESSION_NUMBER) {
            Ok(net) => Some(net),
            Err(_) => {
                Line::prefixed("FAIL session (netstackd OPEN refused)").emit_raw();
                None
            }
        };
    let mut state =
        Ingress { reg: Registry::new(EXPOSE_ENTRIES), host: OsIntentHost, gw: Gateway::new(), net };
    let _ = nexus_service_entry::ready("ingressd: ready");
    nexus_abi::service_verdict_flush("ingressd");
    ServiceLoop::new("ingressd", topo::SERVER, on_request)
        .with_notifies([NotifySource { recv_slot: topo::NET_EVENTS.recv, on_frame: on_net_wake }])
        .on_drained(drained)
        .run(&mut state)
}
