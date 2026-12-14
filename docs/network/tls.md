---
schema: 1
title: "TLS and fetch (nexus-tls, fetch)"
role: guide
subsystem: networking
sources: [userspace/nexus-tls, userspace/fetch]
contracts: [RFC-0129, RFC-0009, RFC-0105]
verified: 2026-12-14
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# TLS and fetch

TLS is a library that runs inside the process that owns the connection (RFC-0129). There is no TLS
service: the process's own `net.connect` grant is what policy judges, and its plaintext never crosses
IPC. Two crates make up the client side, both `no_std` + alloc with no `nexus_env` split, so the
same code runs in host tests and in OS processes:

- `userspace/nexus-tls`: the TLS 1.3 client, the certificate verifier, the trust store and pins.
- `userspace/fetch`: an HTTPS GET step machine on top of it.

## The pieces

| piece | file | what it does |
|---|---|---|
| seams | `nexus-tls/src/seams.rs` | `Entropy` and `Clock`: the only randomness and the only time. `Clock::unix_now() == None` refuses every handshake before a byte is sent. |
| provider | `nexus-tls/src/provider/` | The crypto under rustls: pure Rust (RustCrypto), TLS 1.3 suites AES-GCM / ChaCha20-Poly1305, X25519 / P-256 key exchange, ECDSA / Ed25519 / RSA-PSS / RSA-PKCS#1 verification, RSA keys 2048..=8192 bits, no SHA-1. `crypto_provider(entropy)` is also the seam for a server (ingressd). |
| trust store | `nexus-tls/src/trust.rs` | Anchors from a bounded bundle (`NXTR`): at most `MAX_ROOTS` roots of at most `MAX_ROOT_DER` bytes each. |
| pins | `nexus-tls/src/pins.rs` | SPKI-SHA-256 pins per host. Under `PinPolicy::Required`, a host without pins is refused; under `WhereDeclared`, the chain alone decides. |
| verifier | `nexus-tls/src/verify/` | `verify_server`: bounds → parse → path at the injected time → name → pins. Each step can only refuse. Pins are matched against the path that was actually validated (leaf, intermediate or anchor), never against the list the server sent. |
| client | `nexus-tls/src/client.rs` | `ClientContext`: one per process. TLS 1.3 only, no resumption, no early data, set explicitly so it holds whatever rustls features are compiled in. |
| stream | `nexus-tls/src/stream.rs` | `TlsStream<S: nexus_net::TcpStream>`: rustls's sans-IO client over bounded buffers (`MAX_TLS_IN`, `MAX_TLS_OUT`). |
| fetch | `fetch/src/client.rs` | `Fetch<S>::step`: handshake → request → response. https only. A redirect is returned and never followed. |
| response | `fetch/src/response.rs` | Bounded HTTP/1.1 response parser: head ≤ 8 KiB, ≤ 64 headers, chunked / length / close-delimited bodies, a body cap. Ambiguous framing is refused. |

## Driving it from a service loop

Nothing in either crate waits, sleeps or reads a clock. The caller's service loop owns the deadline
(TASK-0370) and calls `close()` when it passes.

- `WouldBlock` / `Step::Pending`: wait for the next event on `handle()` (the socket's handle), then
  drive again. Any event counts: a read can be waiting on a flush, and a write on a read.
- `Step::Head(status)` is not a wait. Decrypted bytes may already be held, so call `step` again
  straight away.
- A failure is sticky: every later call returns the same error.

```text
ctx = ClientContext::new(entropy, clock, store, pins, policy)   // once per process
tcp = net.connect(addr)                                          // the process's own grant
fetch = Fetch::new(ctx.connect(host, tcp)?, &Target::parse(url)?, Limits::default())
loop { match fetch.step(&mut sink)? { Pending => wait(fetch.handle()), Head(s) => {..}, Done => break } }
```

## Refusals

Each refusal is one `Reject` with a stable label (`nexus-tls/src/reject.rs`): `bad_chain`,
`name_mismatch`, `expired`, `not_yet_valid`, `unpinned`, `no_trusted_time`, `unsupported_algorithm`,
`weak_key`, `bad_encoding`, `oversize`, `protocol_version`, `peer_alert`, `entropy`, `truncated`,
`malformed`. fetch passes TLS refusals through as `FetchError::Tls(reject)`, so the label survives.
`Unpinned` is the only refusal rustls carries as `ApplicationVerificationFailure`, which is how the
client can tell it apart from the others.

A close-delimited body counts as complete only after the server's close_notify. A connection that
drops without one is `truncated`, not a short body.

## Dependency rules

`ring`, `aws-lc-rs` and `aws-lc-sys` are forbidden in the OS graph (RFC-0009 amendment 2026-12-14).
`just dep-gate` checks both crates against the OS target (`os_bound_libs` in the justfile), and
`just diag` compiles them for it. The host tests use a ring-backed rustls server as an independent
peer. That is a dev-dependency only, so it never enters the OS graph.

## Tests

- `nexus-tls/tests/bundle.rs`: trust and pin bundles.
- `nexus-tls/tests/provider*.rs`: crypto vectors and signature algorithms.
- `nexus-tls/tests/verify.rs`: chain, name, date and pin refusals.
- `nexus-tls/tests/interop.rs`: handshakes against the independent server.
- `fetch/tests/http.rs`: URL, request and parser.
- `fetch/tests/over_tls.rs`: the step machine over TLS.

Fixtures and their generator: `nexus-tls/tests/fixtures/`.
