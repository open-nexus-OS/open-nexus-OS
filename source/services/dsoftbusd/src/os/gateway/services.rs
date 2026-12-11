// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The bus's service table (RFC-0128 §6/§7, ADR-0107, D2.23): which mux stream names
//! the gateway serves, the remote right each needs at policyd, which are rate-limited, and the
//! ORDER of the admission of one accepted stream — opener parity, known service, the
//! principal's right, the principal's bucket — before a single request byte is read. Pure —
//! host-tested through `#[path]`.
//!
//! A stream name is `<service>#<n>` (n: the opener's counter, hex), so names stay unique per
//! session. The session's initiator opens odd stream ids, the responder even ones.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/gateway_admission.rs` (host, via #[path])
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use alloc::format;
use alloc::string::String;

use dsoftbus_core::mux_v2::rst_reason;

/// A service the gateway serves on a mux stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Service {
    Samgr,
    Bundle,
    Pkgfs,
    Statefs,
    ObsLogs,
    ObsMetrics,
    Diag,
}

/// Every service, for the table walks.
pub(crate) const SERVICES: [Service; 7] = [
    Service::Samgr,
    Service::Bundle,
    Service::Pkgfs,
    Service::Statefs,
    Service::ObsLogs,
    Service::ObsMetrics,
    Service::Diag,
];

/// A request (everything before the opener's FIN) is at most this long; diag is a counted sink.
pub(crate) const MAX_REQUEST: usize = 1024;

impl Service {
    /// The stream-name prefix.
    pub(crate) const fn prefix(self) -> &'static str {
        match self {
            Self::Samgr => "samgr",
            Self::Bundle => "bundle",
            Self::Pkgfs => "pkgfs",
            Self::Statefs => "statefs",
            Self::ObsLogs => "obs/logs",
            Self::ObsMetrics => "obs/metrics",
            Self::Diag => "bus/diag",
        }
    }

    /// The right the remote principal needs at policyd (the closed remote vocabulary).
    pub(crate) const fn right(self) -> &'static [u8] {
        match self {
            Self::Samgr => b"remote.samgr.resolve",
            Self::Bundle => b"remote.bundle.list",
            Self::Pkgfs => b"remote.pkgfs.read",
            Self::Statefs => b"remote.statefs.shared",
            Self::ObsLogs => b"obs.logs.read",
            Self::ObsMetrics => b"obs.metrics.read",
            Self::Diag => b"remote.bus.diag",
        }
    }

    /// An obs stream: requests take a token of the principal's obs bucket (4/s, burst 8) and
    /// refusals print the `obs: scrape rejected` lines.
    pub(crate) const fn rate_limited(self) -> bool {
        matches!(self, Self::ObsLogs | Self::ObsMetrics)
    }
}

/// The name of the opener's `n`-th stream to `service`.
pub(crate) fn stream_name(service: Service, n: u32) -> String {
    format!("{}#{:x}", service.prefix(), n)
}

/// The service a stream name addresses: `<prefix>#<1..=8 hex>`; anything else is `None`.
pub(crate) fn parse_stream_name(name: &str) -> Option<Service> {
    let (prefix, counter) = name.split_once('#')?;
    let counter_ok = !counter.is_empty()
        && counter.len() <= 8
        && counter.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    if !counter_ok {
        return None;
    }
    SERVICES.into_iter().find(|s| s.prefix() == prefix)
}

/// The stream ids an opener uses: the session's initiator odd, the responder even.
pub(crate) const fn opener_parity_ok(stream_id: u32, opener_is_initiator: bool) -> bool {
    (stream_id % 2 == 1) == opener_is_initiator
}

/// Admission of one accepted stream, in this order, each refusal an `rst_reason`:
/// 1. the opener's parity (`PROTOCOL`) and a known service name (`UNKNOWN_SERVICE`) — no
///    policy question is asked for either;
/// 2. the principal's right at policyd (`ACL`);
/// 3. for obs streams, the principal's bucket (`RATE_LIMIT`).
pub(crate) fn admit_stream(
    stream_id: u32,
    opener_is_initiator: bool,
    name: &str,
    right_allowed: impl FnOnce(&[u8]) -> bool,
    bucket_ok: impl FnOnce() -> bool,
) -> Result<Service, (Option<Service>, u8)> {
    if !opener_parity_ok(stream_id, opener_is_initiator) {
        return Err((None, rst_reason::PROTOCOL));
    }
    let Some(service) = parse_stream_name(name) else {
        return Err((None, rst_reason::UNKNOWN_SERVICE));
    };
    if !right_allowed(service.right()) {
        return Err((Some(service), rst_reason::ACL));
    }
    if service.rate_limited() && !bucket_ok() {
        return Err((Some(service), rst_reason::RATE_LIMIT));
    }
    Ok(service)
}
