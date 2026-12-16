// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RNG daemon — single entropy authority service
//! OWNERS: @runtime @security
//! STATUS: Functional (OS-lite backend)
//! API_STABILITY: Stable (v1.0)
//! TEST_COVERAGE: tests/{health,pipeline,device}.rs + unit tests (generator key erasure,
//!   host wire helpers) + QEMU selftest markers (selftest-client)
//!
//! PUBLIC API: service_main_loop(), ReadyNotifier; the pipeline modules (pure)
//! DEPENDS_ON: nexus_ipc, nexus_abi, rng-virtio, trng-mmio, nexus-fdt, sha2, chacha20
//! ADR: docs/adr/0006-device-identity-architecture.md,
//!   docs/adr/0108-entropy-is-a-pipeline-sources-health-conditioner-generator-ready-means-seeded.md
//!
//! SECURITY INVARIANTS:
//!   - No byte leaves rngd that did not pass source → health → conditioner → generator
//!   - The generator's key is replaced before an output is returned
//!   - Nothing is served before the startup test passed and the generator is seeded
//!     (`STATUS_UNAVAILABLE`, never a zero buffer); `rngd: ready` means seeded
//!   - Entropy, key and seed bytes MUST NOT be logged or carried in an error value
//!   - All requests MUST be policy-gated via sender_service_id
//!   - Requests are bounded to MAX_ENTROPY_BYTES

#![forbid(unsafe_code)]
#![cfg_attr(
    all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"),
    no_std
)]

extern crate alloc;

// The entropy pipeline (ADR-0108): source → health → conditioner → generator, pure — host and
// OS alike. The OS half only steps it on its `Device` deadline and serves from it.
/// The conditioner: SHA-256, >= 512 claimed bits per 32-byte output.
pub mod conditioner;
/// Which device the granted window is, from the tree.
pub mod device;
/// The generator: ChaCha20 with fast key erasure.
pub mod generator;
/// The health stage (SP 800-90B §4.4 continuous tests, the startup rule).
pub mod health;
/// The pipeline over one source.
pub mod pipeline;
/// The one holder of secret 32-byte values.
pub mod secret;
/// The wire, served from the pipeline.
pub mod serve;
/// The source stage (`Source`, the TRNG behind it).
pub mod source;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os_lite;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
pub use os_lite::*;

#[cfg(feature = "std")]
mod std_impl;

#[cfg(feature = "std")]
pub use std_impl::*;

/// Maximum entropy bytes per request (matching rng-virtio).
pub const MAX_ENTROPY_BYTES: usize = 256;

/// Wire protocol constants.
pub mod protocol {
    pub const MAGIC0: u8 = b'R';
    pub const MAGIC1: u8 = b'G';
    pub const VERSION: u8 = 1;

    // Operations
    pub const OP_GET_ENTROPY: u8 = 1;
    /// TASK-0333 6f-2 (ADR-0088): seed the kernel's swap key — from the pager (memd's kernel
    /// identity) alone, when it first needs to swap. The key goes from this service straight
    /// into the kernel (syscall 70); the reply carries a status, never a byte of it.
    /// Request: MAGIC0 + MAGIC1 + VERSION + OP + nonce:u32le; reply: header + status + nonce.
    pub const OP_SEED_SWAP_KEY: u8 = 2;

    // Response flag
    pub const OP_RESPONSE: u8 = 0x80;

    // Status codes
    pub const STATUS_OK: u8 = 0;
    pub const STATUS_OVERSIZED: u8 = 1;
    pub const STATUS_DENIED: u8 = 2;
    pub const STATUS_UNAVAILABLE: u8 = 3;
    pub const STATUS_MALFORMED: u8 = 4;

    /// Minimum frame length: MAGIC0 + MAGIC1 + VERSION + OP
    pub const MIN_FRAME_LEN: usize = 4;

    /// Request header length for GET_ENTROPY:
    /// MAGIC0 + MAGIC1 + VERSION + OP + nonce:u32le + n:u16le
    pub const GET_ENTROPY_REQ_LEN: usize = 10;

    /// Request length for SEED_SWAP_KEY: MAGIC0 + MAGIC1 + VERSION + OP + nonce:u32le.
    pub const SEED_SWAP_KEY_REQ_LEN: usize = 8;

    /// Capability required for entropy requests.
    pub const CAP_RNG_ENTROPY: &[u8] = b"rng.entropy";
}
