// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the two pictures the running system's picture proof decodes (RFC-0123 §8) — a
//! PNG with alpha and a baseline JPEG from the decoder's corpus, with the digest of their
//! pixels as the worker writes them (premultiplied BGRA, at their own size). The digests are
//! pinned on the host by the worker's own test (`pinched-worker/tests/jobs.rs`), which
//! decodes these very bytes with the decoder the worker image links: the proof on the
//! device cannot drift from the library.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: pinched-worker `the_proof_pictures_decode_to_their_pinned_digests`;
//!   QEMU `SELFTEST: picture decode ok`

/// A 9 x 2 PNG, 8-bit RGBA.
pub const PNG: &[u8] = include_bytes!("proof/proof.png");
pub const PNG_SIZE: (u32, u32) = (9, 2);
pub const PNG_DIGEST: u64 = 0x2479_a5e9_cb5c_1d9e;

/// An 8 x 8 baseline JPEG, three components, 4:2:0.
pub const JPEG: &[u8] = include_bytes!("proof/proof.jpg");
pub const JPEG_SIZE: (u32, u32) = (8, 8);
pub const JPEG_DIGEST: u64 = 0x3859_4464_4038_a919;
/// The JPEG's right half (`(4, 0, 4, 8)` of the picture at its own size): a tile.
pub const JPEG_TILE: (u32, u32, u32, u32) = (4, 0, 4, 8);
pub const JPEG_TILE_DIGEST: u64 = 0xaccd_0d6e_ee07_94f9;
