// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: HTTPS fetch client (TASK-0193 P1, RFC-0129 §Fetch): a GET over nexus-tls, https only,
//! redirects returned not followed, every input bounded before parsing, no clock inside
//! OWNERS: @networking
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/http.rs (target, request, response parser and its rejects),
//!   tests/over_tls.rs (the step machine against a TLS 1.3 server)
//!
//! PUBLIC API:
//!   - Fetch, Limits, Step: the GET step machine over a nexus-tls TlsStream
//!   - Target: a parsed https URL and its request bytes
//!   - ResponseParser, Status, Push: the bounded response parser
//!   - FetchError: one refusal each; the bounds as consts
//!
//! INVARIANTS: no nexus_env split; bounds refuse before the parse that would cross them

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod client;
mod response;
mod target;

pub use client::{Fetch, Limits, Step};
pub use nexus_net::NetError;
pub use nexus_tls::Reject;
pub use response::{Push, ResponseParser, Status};
pub use target::Target;

/// The longest URL accepted.
pub const MAX_URL_LEN: usize = 2048;
/// The longest host name.
pub const MAX_HOST_LEN: usize = 253;
/// The response head (status line + headers + blank line), and separately a trailer section.
pub const MAX_HEAD_BYTES: usize = 8 * 1024;
/// Headers in one head.
pub const MAX_HEADERS: usize = 64;
/// One chunk-size line, extensions included.
pub const MAX_CHUNK_LINE: usize = 80;
/// The hard ceiling of any caller's body cap.
pub const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    PlaintextScheme,
    HostSyntax,
    PathSyntax,
    UrlTooLong,
    HeaderBlockOversize,
    TooManyHeaders,
    BadChunkSize,
    BodyOverCap,
    Truncated,
    Malformed,
    /// The TLS layer refused or broke; its own stable label.
    Tls(Reject),
    /// The socket failed.
    Net(NetError),
}

impl FetchError {
    /// The stable label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::PlaintextScheme => "plaintext_scheme",
            Self::HostSyntax => "host_syntax",
            Self::PathSyntax => "path_syntax",
            Self::UrlTooLong => "url_too_long",
            Self::HeaderBlockOversize => "header_block_oversize",
            Self::TooManyHeaders => "too_many_headers",
            Self::BadChunkSize => "bad_chunk_size",
            Self::BodyOverCap => "body_over_cap",
            Self::Truncated => "truncated",
            Self::Malformed => "malformed",
            Self::Tls(r) => r.label(),
            Self::Net(_) => "net",
        }
    }
}
