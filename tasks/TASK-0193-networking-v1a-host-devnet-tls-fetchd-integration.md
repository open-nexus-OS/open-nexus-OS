---
schema: 1
id: TASK-0193
title: "TLS on the host first: chain validation, pinning, the trust store and a small fetch client library"
status: done
owner: ["@networking"]
created: 2025-12-27
updated: 2026-12-18
subsystem: networking
kind: protocol
novelty: first
estimate: 2
started: 2026-12-14
done: 2026-12-18
active_days: 1
dates_source: recorded
variance_note: "1 active day against 2: a pure-Rust provider existed; the work was the trust store, pinning and the named rejects"
goal:
  metric: "TLS certificate validation in our own library"
  baseline: "no TLS client library of our own"
  target: "chains, names, dates and pins validated against a trust store; a small fetch client; every reject named"
  instrument: "host suites + dep-gate"
  result: "chains, names, dates and pins validated against a trust store: 106 tests, 15 named rejects, 12 handshakes against an independent TLS 1.3 server; fetch client 23 tests; dep-gate green"
consumer: TASK-0194
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "WebView Net v1 fetch path (fetchd/httpstubd)"
    target: tasks/TASK-0177-webview-net-v1b-os-httpstubd-fetchd-downloadd-policy-selftests.md
  - label: "Trust store unification (keys/roots)"
    target: tasks/TASK-0160-identity-keystore-v1_1-os-attestd-trust-unification-selftests.md
  - label: "Network basics offline daemons (hosts/DNS direction)"
    target: tasks/TASK-0138-network-basics-v1a-offline-controlplane-daemons.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
phases:
  - id: P1
    story: "a fetch client library validates chains, names and dates against a trust store, with pinning, host-tested"
    state: done
    gate: "host: test_reject_bad_chain, test_reject_name_mismatch, test_reject_expired, test_reject_unpinned; just dep-gate (licenses, no forbidden crates)"
    started: 2026-12-14
    done: 2026-12-14
    evidence: "host: nexus-tls 106 tests (verify.rs test_reject_bad_chain/name_mismatch/expired/unpinned + 11 more rejects; interop.rs 12 handshakes vs an independent ring-backed TLS 1.3 server), fetch 23 tests (over_tls.rs 7); just dep-gate PASS (ring/aws-lc forbidden, os-bound libs), just check PASS, just diag PASS (both libs on riscv64gc-unknown-none-elf)"
---

## Context

The device has no TLS; the only TLS in the tree is the host half of the device bus, on a crypto
crate RFC-0009 forbids in the OS graph. The NET lane needs a TLS client on the board (TASK-0194 P2:
a fetch over Ethernet, ingressd's TLS slot). The contract is **RFC-0129**: TLS is a library in the
process that owns the connection, the same code on host and OS, entropy and time injected.

Rewritten 2026-12-14 from the architect's decision (`build/agents/arch-tls-0193-2026-12-14.md`).
The old cut (a devnet flag, resolverd/tlsd/netd/tlstestd daemons, a clockless dev mode) is deleted
from the plan, not deferred.

## Goal

One TLS client library and one fetch client that the OS services link unchanged in TASK-0194 P2:
chains, names, dates and pins validated against a trust store; time and entropy injected; every
refusal labelled; proven on the host and compiled for the OS target.

- `userspace/nexus-tls`: `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, no `nexus_env`.
  rustls without default features + rustls-webpki, an own pure-Rust provider over RustCrypto
  (TLS 1.3, ChaCha20-Poly1305 / AES-GCM, X25519 + P-256, verification of ECDSA P-256/P-384,
  Ed25519, RSA 2048..=8192), the `Entropy` and `Clock` seams, the trust bundle and pin codec,
  `verify_server`, `ClientContext`, `TlsStream<S: nexus_net::TcpStream>`.
- `userspace/fetch`: an HTTPS GET step machine without a clock, bounded response parsing,
  redirects returned and never followed.

## Non-Goals

A TLS or devnet daemon; any devnet flag; a clockless mode; TLS 1.2, resumption, 0-RTT; client
certificates; the server side and QUIC (TASK-0194 P2 and a follow-up); revocation; plain http;
the resolver; the public CA set (an operator decision before the web lane); the rngd and timed
adapters, policy calls and markers (TASK-0194 P2).

## Constraints / invariants

- No application byte leaves before chain, name, dates and pin are accepted; every refusal has one
  stable label (RFC-0129).
- Every secret from the injected entropy; a failed fill aborts; no trusted time, no handshake.
- Every input bounded before parsing (RFC-0129 §Invariants).
- No `getrandom`, `ring`, `aws-lc` in the OS-target graph; no `unwrap`/`expect` on peer input.
- Host tests deterministic: fixed fixtures, a fixed clock, seeded entropy; no wall clock.

## Stop conditions (Definition of Done)

- Host: the four named rejects plus the verifier, bounds, provider known-answer, interop (a
  ring-backed rustls server as dev-dependency peer) and fetch suites of the architect's gates
  G1–G5, in `cargo test -p nexus-tls -p fetch`.
- OS target: `cargo check -p nexus-tls -p fetch --target riscv64gc-unknown-none-elf
  --no-default-features` without warnings; its `cargo tree` free of forbidden crates;
  `grep nexus_env` in both crates empty.
- `just dep-gate` covers the two libraries (an `os_bound_libs` pass until a service links them;
  `ring aws-lc-rs aws-lc-sys` added to the forbidden crates); `just check`, `just diag`.
- No QEMU or board cycle: no image content changes in this phase.

## Touched paths (allowlist)

- `userspace/nexus-tls/**`, `userspace/fetch/**`, `Cargo.lock`
- `justfile` (dep-gate, diag lists)
- `docs/rfcs/RFC-0129-*.md`, `docs/rfcs/RFC-0009-*.md` (one line), `docs/network/` (a page for the library), `CHANGELOG.md`
- this ledger

## Plan

0. Dependency probe (done 2026-12-14): the RSA crate resolves without OS randomness, P-384 sits on
   the same curve line, rustls builds for the OS target, `cargo deny` green.
1. RFC-0129 seed and this body.
2. Test fixtures (a generator script and DER outputs; test vectors, not secrets).
3. Seams, refusals, trust bundle, pins + bounds suites.
4. Provider + known-answer suites.
5. Verifier + the named rejects.
6. Client and stream + interop suites.
7. Fetch + its suites.
8. Gates in the justfile, RFC-0009 line, check/diag/dep-gate/test-host.
9. Docs, CHANGELOG, ledger, commit proposal.
