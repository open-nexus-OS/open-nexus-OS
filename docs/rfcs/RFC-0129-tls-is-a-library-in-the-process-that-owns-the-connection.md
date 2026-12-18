---
schema: 1
id: RFC-0129
title: "TLS is a library in the process that owns the connection: one client for host and OS, entropy and time injected, a trust bundle with pins"
status: in_progress
owners: ["@networking"]
created: 2026-12-14
updated: 2026-12-18
subsystem: networking
tasks: [TASK-0193, TASK-0194]
depends_on: [RFC-0105, RFC-0092, RFC-0009]
links:
  - label: "Socket contract v2 (the byte stream TLS sits on)"
    target: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md
  - label: "Ingress gateway (the TLS slot this RFC supplies the provider for)"
    target: docs/rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md
  - label: "Dependency hygiene"
    target: docs/rfcs/RFC-0009-no-std-dependency-hygiene-v1.md
  - label: "Stock measurement: the TRNG and the clocks the seams are fed from"
    target: docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0129: TLS is a library in the process that owns the connection

## Why

The device has no TLS. The only TLS in the tree is the host half of the device bus (QUIC over a
C/assembly crypto crate that pulls an OS randomness crate, both forbidden in the OS graph by
RFC-0009). The NET lane needs a TLS client on the board (TASK-0194: a fetch over Ethernet,
ingressd's TLS slot), and the web lane after it. Without a contract, each consumer would choose
its own crypto, its own randomness and its own trust data, and a host-only first version would be
replaced on the device by a second one.

## Scope

- **Owns:** the crates `nexus-tls` (verifier, trust store, pins, crypto provider, `TlsStream`) and
  `fetch` (an HTTPS GET client); the three seams (`Entropy`, `Clock`, `nexus_net::TcpStream`) and
  the rule that neither crate has a host/OS split; the v1 algorithm set and what is absent on
  purpose; the verification order and the `Reject` labels; the trust bundle and pin formats with
  their bounds and the two trust locations; pin semantics and `PinPolicy`; the fetch client's
  limits and its https-only, no-redirect rule; the capability `net.trust.manage`.
- **Does not own:** outbound connect policy (RFC-0091/RFC-0105, `net.connect`); termination at the
  gateway (RFC-0092 §4: this RFC supplies `crypto_provider`, TASK-0194 the server half and the
  keystore-backed signing key, which needs an ADR there); the entropy source (TASK-0194 P1, rngd);
  time (TASK-0299, timed); the public root set (an operator decision before the web lane); the
  resolver (TASK-0138); fetchd's URL policy (TASK-0177).

## Contract (normative)

**Hosting.** TLS runs in the process that owns the TCP connection, never in a TLS service. The
connecting process's own `net.connect` profile is what netstackd judges (RFC-0105 §2); a TLS
service would make every connection look like its own and carry the real subject as payload.

**Seams.** Everything that differs between host and OS is injected:

```rust
pub trait Entropy: Send + Sync { fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError>; }
pub trait Clock:   Send + Sync { fn unix_now(&self) -> Option<u64>; } // None = no trusted time
```

The byte stream is `nexus_net::TcpStream` (RFC-0105 §3); there is no second stream trait.
`TlsStream<S>` keeps its `WouldBlock` semantics and does not implement `TcpStream` itself, so a
refusal is never flattened into a network error.

**Algorithms, v1.** TLS 1.3 only. Suites `TLS13_CHACHA20_POLY1305_SHA256` (first: the reference
SoC has no AES instructions), `TLS13_AES_128_GCM_SHA256`, `TLS13_AES_256_GCM_SHA384`. Groups X25519
and secp256r1. Signature verification only: ECDSA P-256/P-384 with SHA-256/384, Ed25519, RSA
PKCS#1 v1.5 and PSS with SHA-256/384/512 and a modulus of 2048..=8192 bits. Absent on purpose:
TLS 1.2 (a 1.2-only server is `ProtocolVersion`), resumption and 0-RTT, client certificates,
revocation, SHA-1 and MD5. The set is explicit in code, never a feature flag. The provider is pure
Rust; the key-exchange groups hold the injected entropy (the TLS engine starts a group without an
RNG argument, so only groups we construct can carry it).

**Verification order.** Bounds → parse → path with time → name → pins. Every step can only refuse;
there is no early accept. Pins are checked on the validated path, not on the presented list.

**Refusals.** `Reject` with one stable label each: `bad_chain`, `name_mismatch`, `expired`,
`not_yet_valid`, `unpinned`, `no_trusted_time`, `unsupported_algorithm`, `weak_key`,
`bad_encoding`, `oversize`, `protocol_version`, `peer_alert`, `entropy`, `truncated`,
`malformed`.

**Trust bundle, file format v1** (little endian; any deviation, trailing bytes included, refuses):
`"NXTR" | version u8 = 1 | kind u8 (1 roots, 2 pins) | count u16`, then roots
`count × { len u16, DER[len] }`, pins `count × { flags u8 (bit 0 = include subdomains),
host_len u8, host (lowercase ASCII, A-labels), n u8, n × [u8; 32] }`. Bounds: 256 roots, 4096
bytes per root, 64 pinned hosts, 8 pins per host. TLS anchors and the code-signing roots of
TASK-0160 are two domains and never one set.

**Locations.** System set: `pkg://trust/tls/roots.bin`, `pkg://trust/tls/pins.bin` (part of the
signed image; a change is an update). Installed set: `state:/trust/installed/tls/`, written only
by the trust authority of TASK-0160 for a subject holding `net.trust.manage`.

**Pins.** SHA-256 over the full SubjectPublicKeyInfo DER. A host's pin set matches if any
certificate of the validated path matches (leaf, intermediate or anchor). Pins narrow chain
validation and never replace it. `PinPolicy::Required` (default for system services): a host
without an entry is `unpinned`. `PinPolicy::WhereDeclared` exists for web content.

**Fetch.** https only; a redirect is returned (status + `Location`), never followed: a new host is
a new connect and a new resolve, the caller's policy. `Fetch::step` has no clock: the caller's
service loop owns the deadline (TASK-0370).

**Versioning.** The bundle carries its version byte; a new algorithm or TLS 1.2 is an amendment of
this RFC with its own gate.

## Invariants

- No application byte leaves and no response byte is delivered before chain, name, dates and pin
  are accepted against the injected time and trust store: `test_reject_*_sends_no_request`.
- Every secret and every random field comes from `Entropy::fill`; a failed fill aborts the
  handshake, with no fallback and no retry with weaker data: `test_reject_entropy_unavailable`.
- No trusted time, no handshake: `test_reject_no_trusted_time`. There is no clockless mode.
- Every input is bounded before it is parsed: a presented chain of at most 8 certificates of at
  most 8 KiB each; the incoming handshake buffer grows from one record to at most 64 KiB plus
  overhead; HTTP header block at most 8 KiB and 64 headers; chunk-size line at most 80 bytes; URL
  at most 2 KiB; host at most 253 bytes; body at most the caller's cap, at most 16 MiB
  (`test_reject_chain_too_long`, `test_reject_cert_oversize`, `test_reject_handshake_oversize`,
  `test_reject_header_block_oversize`, `test_reject_too_many_headers`). These are starting values,
  not measurements.
- Neither crate contains `nexus_env`, `getrandom`, `ring` or `aws-lc`; both build for the OS target.

## Failure model

Every refusal ends the connection with its label; there is no downgrade and no retry inside the
library. A body above the cap delivers the prefix up to the cap and ends with `BodyOverCap`
(degraded and labelled, not silent). TCP closed without `close_notify` is `truncated`, unless the
body was complete by its length. A server that offers only TLS 1.2 is `protocol_version`, not a
hang.

## Security

- **Threats:** a forged or mis-issued certificate; a downgrade; predictable randomness; a wrong
  clock; hostile input from the peer; a confused deputy holding many clients' plaintext.
- **Mitigations:** WebPKI path validation with pins on the validated path; TLS 1.3 only; injected
  entropy from the single entropy authority (rngd), no fallback; fail closed without trusted time;
  bounds before parsing; the library is in-process, so a process that skips verification harms
  only its own channel.
- **Don't:** ignore certificate dates "until the clock works"; follow redirects inside the library;
  validate a server with a code-signing root; log keys, secrets or plaintext.
- **Open risks:** SNTP is unauthenticated, so timed's verdict on "trusted time" (and a floor at the
  image's build date) is TASK-0299's to define; handshake time with software RSA/P-384 on the
  board is unmeasured until TASK-0194.

## Hosting on the device (amendment 2026-12-18, TASK-0194 P2, ADR-0112)

- **The seams on the device.** The stream is `nexus_net::client::io::Io` — the stack client's TCP
  socket behind `nexus_net::TcpStream`, made by `Session::io`; a dead socket never reads as
  `WouldBlock`. Entropy and time are `userspace/nexus-tls-os`: `RngdEntropy` (one rngd request per
  chunk of at most 256 bytes; never a partial fill, no retry, no generator of its own) and
  `TimedClock` (one `OP_GET_WALLTIME` per read; unset, unreachable or an answer of another shape is
  no trusted time). `nexus-tls` and `fetch` keep no host/OS split.
- **Locations.** The system set is `pkg:/trust/tls/roots.bin` and `pkg:/trust/tls/pins.bin` (this
  RFC's `pkg://` is spelled `pkg:/` in the tree): exactly what `build/trust/tls/` holds at image
  build, or two empty bundles — an image built without a set trusts nothing. **The repository
  carries no root and no private key.** `nx trust tls bundle|check` writes and checks a set;
  `nx trust tls lab-init` creates a lab PKI per build tree (keys under `build/`, mode 0600, never
  packed or printed). The public root set stays the operator's decision; nothing reads or assumes it.
- **The lab.** A lab endpoint is reached by a synthetic DNS name (`*.lab.test`) with the address
  beside it, never by an address in the URL: a pin names a host, so an address has no entry.
  `nx lab tls` serves the lab's hosts on an independent TLS implementation.
- **fetchd wire v1** (magic `F`,`E`, version 1; the service's contract is ADR-0112). Request
  `OP_GET = 1`: `[F, E, 1, 1, nonce:u32, via_ip:[u8;4], via_port:u16, url_len:u16, url…]`,
  `url_len ≤ 512`. `via` all zero: the name is resolved through the stack; otherwise the connection
  goes there and the name is still validated by TLS and pin. Reply
  `[F, E, 1, 0x81, status:u8, nonce:u32, reason:u8, http_status:u16, connect_ms:u16,
  handshake_ms:u16, total_ms:u16, body_len:u32, inline_len:u16, inline…]`; the inline body is at
  most what one IPC frame carries beyond the head, a longer body is `REFUSED body_over_cap`.
  Status: `OK 0` (a complete response of any HTTP status; a redirect is returned, never followed),
  `DENIED 1`, `MALFORMED 2`, `REFUSED 3` (`reason` = this RFC's `Reject` and `FetchError` labels,
  one byte each), `UNREACHABLE 4`, `TIMEOUT 5`, `BUSY 6`, `UNAVAILABLE 7`.
- **Order, the device's invariant.** Frame bounds → `net.fetch` on the kernel's sender → the host
  has a pin entry → timed says the clock is valid → connect; no request byte before chain, name,
  dates and pin pass; every accepted request gets exactly one answer, at the latest 20 s after it
  was accepted. No line carries a URL, a name, an address or a time value.
- **Not here.** Termination at the gateway (RFC-0092 §4) is built with the first exposure that
  needs it; its design is recorded in TASK-0323.

## Proof

```bash
cargo test -p nexus-tls -p fetch
env -u RUSTFLAGS cargo +nightly-2026-11-07 check -p nexus-tls -p fetch --target riscv64gc-unknown-none-elf --no-default-features
just dep-gate
```

On the device (TASK-0194 P2): `cargo test -p nexus-net -p nexus-tls-os -p fetchd -p nx`; the DHCP
lane with `nx lab tls` — `SELFTEST: tls fetch ecdsa|ed25519|rsa ok`,
`SELFTEST: tls reject bad_chain|name_mismatch|expired|unpinned ok`, the lab's summary showing
exactly three requests; the same markers over Ethernet on the board.

## Alternatives considered

- **A TLS service** — launders the connecting identity, concentrates every client's plaintext,
  adds a copy and an IPC hop to a zero-copy path.
- **A C/assembly crypto crate on the OS** — not pure Rust, has its own randomness path, pulls a
  crate RFC-0009 forbids.
- **An OS randomness crate with a custom backend** — forbidden by RFC-0009 in any version; needs a
  new cfg and unsafe code.
- **A ready-made pure-Rust provider crate** — its key exchange owns its RNG; injection does not reach it.
- **Another TLS stack** — no path building of the same standing, and a second TLS in a workspace
  that already carries one.
- **TLS 1.2 in v1** — more surface without a named consumer; additive when one appears.
- **A clockless mode for development** — insecure, and unnecessary: real time (TASK-0299) lands
  before device TLS (TASK-0194 P2).
