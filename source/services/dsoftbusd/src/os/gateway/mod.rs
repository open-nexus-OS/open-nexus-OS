// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The bus gateway (RFC-0128 §6/§7, ADR-0107): the stream handlers that serve an
//! authenticated, AUTHORIZED remote principal — `samgr`, `bundle`, `pkgfs`, `statefs`,
//! `obs/logs`, `obs/metrics`, `bus/diag`. `services` decides which stream may be served (parity,
//! name, policyd right, obs bucket) before a byte is read; `serve` runs the handler on the
//! complete request (everything before the opener's FIN) and returns the answer bytes.
//! dsoftbusd acts as the principal's deputy on its own declared legs; no capability crosses.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `services`, `diag` host-tested; the protocol guards of `packagefs_ro` and
//!   `statefs_rw` host-tested (`tests/reject_remote_*.rs`); QEMU: the remote ladder
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

pub(crate) mod bundle;
pub(crate) mod diag;
pub(crate) mod obs_logs;
pub(crate) mod obs_metrics;
pub(crate) mod packagefs_ro;
pub(crate) mod samgr;
pub(crate) mod services;
pub(crate) mod statefs_rw;

use alloc::vec::Vec;

use dsoftbus_core::obs::ObsLimiter;
use nexus_metrics::DeterministicIdSource;

use crate::os::observability::{line, logd_append, trace};
use services::Service;

pub(crate) use packagefs_ro::serve::Handles as PkgHandles;

/// What the gateway keeps across sessions.
pub(crate) struct GatewayState {
    /// The per-principal obs bucket (4/s, burst 8; lazy, no deadline).
    pub(crate) obs: ObsLimiter,
    /// Span ids bound to dsoftbusd's service id (metricsd checks the span's sender).
    pub(crate) spans: DeterministicIdSource,
    /// Trace ids: a counter of their own, so `trace % 8 == 0` samples one call in eight.
    pub(crate) traces: DeterministicIdSource,
    served: [bool; services::SERVICES.len()],
}

impl GatewayState {
    pub(crate) fn new() -> Self {
        let sid = nexus_abi::service_id_from_name(b"dsoftbusd");
        Self {
            obs: ObsLimiter::new(),
            spans: DeterministicIdSource::new(sid),
            traces: DeterministicIdSource::new(sid),
            served: [false; services::SERVICES.len()],
        }
    }

    /// The first answered request of a service prints its `served` line (once per boot).
    fn note_served(&mut self, service: Service) {
        let Some(i) = services::SERVICES.iter().position(|s| *s == service) else { return };
        if core::mem::replace(&mut self.served[i], true) {
            return;
        }
        match service {
            Service::Pkgfs => trace("dsoftbusd: remote packagefs served"),
            Service::Statefs => trace("dsoftbusd: remote statefs served"),
            _ => {}
        }
    }
}

/// Serves the complete request of an admitted stream; the answer (empty = the opener reads a
/// FAIL). `bus/diag` is a counted sink and never reaches here.
pub(crate) fn serve(
    gw: &mut GatewayState,
    service: Service,
    pkg: &mut PkgHandles,
    request: &[u8],
) -> Vec<u8> {
    let answer = match service {
        Service::Samgr => samgr::serve(request),
        Service::Bundle => bundle::serve(request),
        Service::Pkgfs => packagefs_ro::serve::serve(pkg, request),
        Service::Statefs => {
            let (answer, audit) = statefs_rw::serve::serve(request);
            if let Some(label) = audit {
                if !logd_append(b"dsoftbusd", label.as_bytes()) {
                    line(label);
                }
            }
            answer
        }
        Service::ObsLogs => obs_logs::serve(request),
        Service::ObsMetrics => obs_metrics::serve(request),
        Service::Diag => Vec::new(),
    };
    if !answer.is_empty() {
        gw.note_served(service);
    }
    answer
}
