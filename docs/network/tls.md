---
schema: 1
title: "TLS and fetch (nexus-tls, fetch)"
role: guide
subsystem: networking
sources: [userspace/nexus-tls, userspace/fetch, userspace/nexus-tls-os, source/services/fetchd, tools/nx/src/trust_tls.rs, tools/nx/src/lab_tls.rs]
contracts: [RFC-0129, RFC-0009, RFC-0105, ADR-0112]
verified: 2026-12-18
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

## On the device

Each seam has one OS implementation; a process links them with its own slots:

| seam | where | what it does |
|---|---|---|
| stream | `nexus-net/src/client/io.rs` (`Session::io(tcp)`) | The stack's TCP socket. A dead socket is an error, never `WouldBlock`; `Ok(0)` only after the peer's FIN. |
| entropy | `nexus-tls-os/src/entropy.rs` | rngd, at most 256 bytes per request. A failure zeroes the buffer: no partial fill, no retry, no generator. |
| time | `nexus-tls-os/src/clock.rs` | One `OP_GET_WALLTIME` per read; unset is no trusted time. |
| trust | `nexus-tls-os/src/trust.rs` | `pkg:/trust/tls/roots.bin` and `pins.bin`, bounded before the parse. |

### fetchd

`fetchd` (ADR-0112) performs one HTTPS GET for a holder of `net.fetch` and answers in one IPC
frame: status, HTTP status, three timings and the body (above `INLINE_BODY_MAX` bytes:
`REFUSED body_over_cap`). The wire is RFC-0129 "fetchd wire v1" (`fetchd/src/wire.rs`).

The gates run in this order, and a refusal at any of them causes no stack operation: frame bounds
→ `net.fetch` of the kernel's sender → the URL → the trust set → the host's pin entry → trusted
time → the queue (one fetch runs, four wait, the next is `BUSY`). An accepted request gets exactly
one answer within 20 s, and its socket is retired first. `fetchd/src/job.rs` is that machine.

`via` in a request is an address to connect to instead of resolving the host; the name is still
validated by TLS and pin. fetchd's lines (`fetchd: get ok (…)`, `fetchd: get refused
(reason=<label>)`) name no host, address or URL.

### The trust set and the lab

The repository holds no root and no private key. An image carries what `build/trust/tls/` held at
its build, or two empty bundles: then fetchd refuses every host as `unpinned`.

```bash
nx trust tls bundle --root ca.der --pin host.example=spki.der --out build/trust/tls
nx trust tls check build/trust/tls        # the device's parser
nx trust tls lab-init --dir build/trust/tls-lab --out build/trust/tls
nx lab tls --listen 127.0.0.1:8443 --dir build/trust/tls-lab --summary lab-tls.json
```

`lab-init` makes a root and seven hosts under `*.lab.test`: `ec`, `ed`, `rsa` verify (one per leaf
key type); `rogue` (another root), `name` (another name's certificate), `expired` and `pin` (keys
that are not the host's pin) must be refused. Keys stay under `build/`, mode 0600. `nx lab tls`
serves them with an independent TLS implementation and counts handshakes and requests.

A QEMU lane runs both before its image build. For a board, run `nx lab tls --listen 0.0.0.0:8443`
on the desk host and build the image with `NEXUS_LAB_TLS_ADDR=<host address>:8443`; without it the
board says `tls fetch skipped`.

## Dependency rules

`ring`, `aws-lc-rs` and `aws-lc-sys` are forbidden in the OS graph (RFC-0009 amendment 2026-12-14).
fetchd is in `config/os-services.txt`, so `just dep-gate` scans the libraries through its graph and
`just diag` compiles them for the OS target. The host tests and `nx` use a ring-backed rustls
server as an independent peer: a dev-dependency or a host tool, never an edge of the OS graph.

## Tests

- `nexus-tls/tests/bundle.rs`: trust and pin bundles.
- `nexus-tls/tests/provider*.rs`: crypto vectors and signature algorithms.
- `nexus-tls/tests/verify.rs`: chain, name, date and pin refusals.
- `nexus-tls/tests/interop.rs`: handshakes against the independent server.
- `fetch/tests/http.rs`: URL, request and parser.
- `fetch/tests/over_tls.rs`: the step machine over TLS.
- `nexus-net/src/client/io.rs` (unit), `nexus-tls-os/tests/adapters.rs`: the device's seams.
- `fetchd/tests/`: the codec, the gates' order, one answer per request, a GET over TLS 1.3.
- `tools/nx/tests/trust_tls.rs`: the lab PKI, and the device's client against `nx lab tls`.
- QEMU `just ci-os-dhcp`, and the board: `SELFTEST: tls fetch ecdsa|ed25519|rsa ok`,
  `SELFTEST: tls reject bad_chain|name_mismatch|expired|unpinned ok`, three requests at the server.

Fixtures and their generator: `nexus-tls/tests/fixtures/`.
