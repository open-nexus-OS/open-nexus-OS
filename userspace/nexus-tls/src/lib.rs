// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TLS client library (TASK-0193 P1, RFC-0129): chains, names, dates and pins validated
//! against an injected trust store; entropy and time injected; the same code on host and OS
//! OWNERS: @networking
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/bundle.rs (trust and pin bundles, bounds); tests/provider.rs (known
//!   answers per primitive, the kx/entropy/AEAD/RSA refusals); provider/sigverify.rs unit tests;
//!   tests/verify.rs (chains, names, dates, pins, bounds, the label round-trip through rustls)
//!
//! PUBLIC API:
//!   - verify_server(store, pins, policy, now, name, end_entity, intermediates): the decision,
//!     bounds → parse → path with time → name → pins (RFC-0129 §Verification order)
//!   - server_cert_verifier(clock, store, pins, policy): the same decision as a rustls verifier
//!   - reject_from_rustls(err): the label a rustls error stands for
//!   - crypto_provider(entropy): the rustls CryptoProvider (RFC-0129 §Algorithms)
//!   - Entropy, EntropyError, Clock: the seams (RFC-0129 §Seams)
//!   - ClientContext, TlsStream, TlsError: the client over a nexus-net TcpStream
//!   - Reject: one refusal, one stable label
//!   - TrustStore: X.509 anchors from a bounded bundle
//!   - PinSet, PinEntry, Pin, PinPolicy: SPKI-SHA-256 pins per host
//!
//! DEPENDS_ON: rustls (no default features), rustls-webpki, sha2, hmac, aes-gcm, chacha20poly1305,
//!   curve25519-dalek, p256, p384, ed25519-dalek, rsa; nexus-net (the byte stream)
//! INVARIANTS: no nexus_env split; no getrandom/ring/aws-lc; every input bounded before parsing

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bundle;
mod client;
mod pins;
mod provider;
mod reject;
mod seams;
mod stream;
mod trust;
mod verify;

pub use client::ClientContext;
pub use pins::{Pin, PinEntry, PinPolicy, PinSet, MAX_HOST_LEN, MAX_PINS_PER_HOST, MAX_PIN_HOSTS};
pub use provider::crypto_provider;
pub use reject::Reject;
pub use seams::{Clock, Entropy, EntropyError};
pub use stream::{TlsError, TlsStream, MAX_TLS_IN, MAX_TLS_OUT};
pub use trust::{TrustStore, MAX_ROOTS, MAX_ROOT_DER};
pub use verify::{
    reject_from_rustls, server_cert_verifier, verify_server, MAX_CERT_DER, MAX_CHAIN_CERTS,
};
