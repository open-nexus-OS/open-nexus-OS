---
schema: 1
title: "ABI argument filters (RFC-0091 profiles)"
role: reference
subsystem: security
sources: [userspace/policy/src/schema.rs, source/libs/nexus-abi/src/abi_filter, source/services/policyd/src/abi_eval.rs, source/services/policyd/src/abi_learn.rs, source/services/statefsd/src/abi_seam_os.rs, source/services/netstackd/src/os/authz.rs]
contracts: [RFC-0091]
verified: 2026-12-11
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ABI argument filters (RFC-0091 profiles)

> **Purpose** — the per-subject argument profile grammar, its precedence, wire, seams, learn pipeline and markers.
> **Owns** — `userspace/policy/src/schema.rs`, `source/libs/nexus-abi/src/abi_filter/`, `source/services/policyd/src/abi_*.rs`
> **Contracts** — [RFC-0091](../rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md) (schema v2, wire, matchers, learn/enforce)
> **Invariants** — one grammar, one parser (host and policyd's build share it). Most specific rule wins, deny beats allow on ties. Unknown keys, classes or bytes fail closed.
> **Read next** — [policyd.md](policyd.md), [network-policy.md](network-policy.md), [sandboxing.md](sandboxing.md)

## Scope and boundary

ABI syscall filters are a **userspace guardrail** for compliant binaries,
evaluated by the service that owns the governed operation (statefsd for
`statefs.put`, netstackd for `net.bind` / `net.connect`). They are **not** a
hard sandbox against malicious code issuing raw `ecall` instructions.

- The kernel is not involved.
- Raw-ecall enforcement is kernel scope (`tasks/TASK-0188-kernel-sysfilter-v1-task-profiles-rate-buckets.md`).
- Contract: `docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md`.

## Profile schema v2 (`policies/*.toml`)

One grammar, one parser: `userspace/policy/src/schema.rs` is compiled by the
host `policy` crate and included by path in policyd's `build.rs`, so the OS
table and the host tooling can never accept different rules. The shared
fixture corpus lives in `policies/tests/` (`ok_*` / `reject_*`, run by
`userspace/policy/tests/schema_corpus.rs`).

```toml
[abi_profile."selftest-client"]
epoch = 1                      # monotone per subject; bump on every behavioural change

[abi_profile."selftest-client".limits]
deadline_ms = 2000             # optional request-deadline ceiling
max_payload = 4096             # optional statefs.put payload ceiling (default 4096)

[[abi_profile."selftest-client".statefs]]
action = "allow"               # allow | deny
prefix = "/state/app/selftest/" # bounded literal (≤ 64 bytes, absolute, canonical)
max_payload = 2048             # optional per-rule ceiling (≤ limits.max_payload)

[[abi_profile."selftest-client".net.bind]]
action = "allow"
ports = ["1024-65535"]         # ≤ 4 ranges, "n" or "a-b", 1..=65535
address = "loopback"           # loopback (default) | any

[[abi_profile."selftest-client".net.connect]]
action = "allow"
cidr = "10.0.2.0/24"           # IPv4, canonical network bits
ports = ["53", "80", "443"]    # in net.connect also "echo": PING's ICMP echo (port 0)
```

- `"echo"` (amendment 2026-12-10) is accepted only in `net.connect` and
  compiles to port 0; numeric `"0"` and every range stay `BadPort`, so no
  numeric rule admits a ping (`ok_connect_echo`, `reject_echo_in_bind`,
  `reject_port_zero`). learn-gen writes a learned ping as `ports = ["echo"]`.
- `address = "any"` is accepted only for the NIC-facing fronts
  (`NIC_FACING_SUBJECTS`: `ingressd`, `dsoftbusd`; ADR-0061 as amended).

- Legacy v1 keys (`statefs_put_allow_prefix`, `net_bind_min_port`) still
  parse and transcode to `statefs allow` + loopback-only `net.bind allow`
  with `epoch = 0`. Mixing v1 keys and v2 sections is a parse error.
- Prefixes are literals: any pattern byte (`* ? [ ] ( ) { } | ^ $ + \`),
  control byte, `..`/`.`/empty segment or relative path is rejected at parse
  time (`test_reject_regex_dos`); the matcher never sees a pattern.
- Unknown keys or sections are a parse error (fail closed), never ignored.
- Bounds: 24 rules per subject, 4 port ranges per rule, 1024 wire bytes.

## Precedence (RFC-0091 §2)

For one (subject, class, argument tuple): collect every accepting rule, pick
the most specific (`statefs` — longest prefix; `net.bind` — narrowest port
range, then `loopback` over `any`; `net.connect` — longest CIDR, then
narrowest range), **deny beats allow** on equal specificity, no accepting rule
is `Deny`. An `Allow` is then checked against `limits` (`max_payload`,
`deadline_ms`). This replaced v1's first-match-wins: a broad `allow` can no
longer shadow a narrower `deny` regardless of rule order
(`test_reject_first_match_shadowing`). Matching is O(rules × bytes) and
argument-canonical: a `statefs` path with `..`, `.`, empty segments, NUL or
over 128 bytes is denied before any rule is consulted
(`test_reject_argument_injection`).

## Wire v2

`source/libs/nexus-abi/src/abi_filter/wire.rs`: 20-byte header (`'A','F'`,
version 2, rule count, subject, epoch, flags), optional 8-byte limits record,
16-byte rule records + port ranges + prefix bytes. Unknown class, action,
address class, flag or reserved byte, trailing bytes and oversize all reject
(`test_reject_unknown_class_fails_closed`, `test_reject_oversized_profile_v2`).
v1 frames keep decoding (epoch 0). policyd serves v2 on `OP_ABI_PROFILE_GET`
(`source/services/policyd/src/abi_profile.rs`); an un-profiled subject gets
the empty deny-all profile.

## Security invariants

- Profile distribution is accepted only from the authenticated policy
  authority identity (`sender_service_id` must match `policyd`).
- Profile subject binding is kernel-derived (`service_id`), never payload text.
- Decode/matching is bounded (profile bytes, rule count, prefix/path sizes,
  port ranges, matcher cost); decisions are deny-by-default and deterministic.
- Epoch is monotone per subject: a consumer holding epoch N treats a profile
  with epoch < N as stale and keeps its cached one
  (`test_reject_stale_profile_epoch`).

## Evaluation and learn pipeline (RFC-0091 §5–§7)

- **Where**: policyd evaluates. A seam (statefsd `put`, netstackd
  bind/connect) sends `OP_ABI_EVAL` with the subject it serves (a privileged,
  init-wired proxy; any other sender may only evaluate itself,
  `test_reject_eval_subject_spoof`) and the argument tuple; policyd applies
  the profile, the `limits` and the mode in one place
  (`source/services/policyd/src/abi_eval.rs`).
- **Learn mode** (`source/services/policyd/src/abi_learn.rs`): decisions are
  unchanged; a refused evaluation additionally emits ONE record to logd scope
  `policyd.learn`: `abi.learn epoch=<u32> subject=<sid hex16>
  class=<statefs|net.bind|net.connect> arg=<prefix|port/loopback|port/any|a.b.c.d:port>
  would=<deny|limit>` (≤ 160 bytes; the statefs argument is the path's
  directory prefix, ≤ 64 bytes). Bounds: dedup ring of 64 (subject, class,
  arg) keys, token bucket 8/s burst 32, `abi.learn.dropped` counter; a
  failed delivery is counted, never raised to the seam.
- **One format**: `userspace/policy/src/learn_record.rs` is compiled by the
  host `policy` crate and included by path in policyd, so the writer and
  the reader cannot drift (it also holds `service_id_from_name`, the one
  FNV every policy tool uses).
- **Generator**: `nx policy learn-gen <learn-log> --subject <name> --out <toml>
  [--allow-any]` turns a logd/UART dump into a review-first
  `[abi_profile.<name>]` skeleton (`# generated — review before enabling`):
  dedup, sorted, capped at 24 rules (the cap is reported, never silent),
  `epoch` = observed + 1, `allow` rules for every refused argument; an
  any-interface bind is emitted commented-out unless `--allow-any`, a
  connect rule is always the observed /32. The output compiles through the
  shared schema (`test_learn_roundtrip`: learn → generate → parse → the
  matcher allows exactly the observed arguments).

## Seams (who asks policyd)

- **statefsd `put`** (`source/services/statefsd/src/abi_seam_os.rs`): after the
  capability check, `OP_ABI_EVAL` over the init-wired policyd slots with the
  same canonical subject; `STATUS_DENY` ⇒ `STATUS_ACCESS_DENIED` to the caller
  and the audit line `statefsd: abi deny path=<p> subject=0x<sid>`;
  `STATUS_UNSUPPORTED` ⇒ the subject has no authored profile (not governed
  yet, capability-only); unreachable/malformed ⇒ refused (fail closed). A
  seam holds `policy.delegate`, which is what lets it name the subject it
  serves.
- **Governed = authored** — except at the network seam, where every client
  is governed. Only subjects with an `[abi_profile]` are
  argument-filtered; an un-profiled subject is capability-only. A
  governed subject's profile must name EVERY prefix it legitimately writes
  (the selftest's lists its own trees plus `/state/boot/`, `/state/crash/`,
  `/state/statefsd/`, `/state/shared/selftest/`).
- **netstackd** at the control plane (`source/services/netstackd/src/os/authz.rs`,
  RFC-0105 §2) for the kernel-attributed sender: `net.connect` at
  `TCP_CONNECT` (addr, port) and at `PING` (addr, `echo` = port 0 — no
  transport op may name port 0: `TCP_CONNECT` to it is `MALFORMED` before
  policy, a record to it is dropped); `net.bind` at `TCP_LISTEN` and at a
  `UDP_BIND` to a fixed port, with the address class (`loopback` = 127/8,
  `any` otherwise). A `UDP_BIND` to port 0 is a **client socket**: the stack
  picks an ephemeral port (`49152..=65535`), asks no `net.bind`, and delivers
  only datagrams from remotes the socket was admitted to reach (others are
  dropped and counted, `unsolicited=` in `netstackd: stats`). Every UDP
  record's destination meets `net.connect` at its first use (each socket
  remembers its last 8 admitted remotes, the oldest replaced). Admitted
  tuples are cached per boot (bounded ring; refusals never); refusal ⇒ wire
  `STATUS_DENY` + `!cap-deny: enforcer=netstackd …` (`dst=<ip>:0` = the
  echo); unattributed (`sid == 0`), un-profiled (`STATUS_UNSUPPORTED`) or
  policyd unreachable ⇒ refused (`nexus_ipc::policyd::seam_admits`,
  `test_reject_unattributed_connect`,
  `test_reject_unprofiled_subject_at_the_network_seam`).
- **policyd audit** (the ONE deny taxonomy, `nexus_ipc::audit::DenyReason`):
  refusals carry `reason=abi-rule:statefs` / `ingress-denied` (`net.bind`) /
  `egress-denied` (`net.connect`); allowed evaluations (the hot path) are not
  audited; every applied mode switch is audited with `reason=abi-mode` and
  printed as `policyd: abi mode subject=<sid hex16> mode=<learn|enforce>
  epoch=<e>`. statefsd's quota refusal carries `reason=quota-exceeded`.
  Counters `egress_denies_total` / `ingress_denies_total` (policyd) and
  `quota_denies_total` (statefsd), per subject, flushed to metricsd at most
  once per second with a 15-subject cardinality cap.

## Lifecycle

- Profiles are static per boot: fetched/applied at startup, never hot-reloaded.
- The ONE runtime transition is `OP_SET_ABI_MODE` (Enforce ↔ Learn; RFC-0091
  §6): authenticated by the kernel-attributed sender holding `policy.abi_mode`
  (granted in `policies/base.toml`; a privileged proxy does not bypass it),
  epoch-guarded (`STATUS_STALE` unless the request names the subject's current
  profile epoch), audited, never persisted — every boot starts in Enforce.
  Handler: `source/services/policyd/src/abi_mode.rs`.

## Marker contract

- `abi-profile: ready (server=policyd|abi-filterd)`
- `abi-filter: deny (subject=<svc> syscall=<op>)`
- `SELFTEST: abi filter deny ok`
- `SELFTEST: abi filter allow ok`
- `SELFTEST: abi netbind deny ok`
- `SELFTEST: abi stale epoch reject ok` — a switch against the previous epoch
  answered `STATUS_STALE`.
- `policyd: abi mode subject=<sid> mode=learn epoch=<e>` /
  `… mode=enforce …` — the audited transitions.
- `SELFTEST: abi enforce allow ok` — statefsd `put` under the allowed prefix
  passed the policyd evaluation.
- `statefsd: abi deny path=/state/app/selftest/secrets/probe subject=0x<sid>` /
  `SELFTEST: abi enforce deny ok` — the narrower deny prefix was refused at
  the seam (same decision in Learn mode).
- `SELFTEST: abi learn collected ok` — policyd's learn collector admitted one
  record for the Learn-mode refusal and none for the identical Enforce-mode
  refusal (`OP_ABI_LEARN_STATS`, authority-gated counters).
- `policyd: abi learn emitted (class=statefs)` / `SELFTEST: abi learn
  delivered ok|dropped` — delivery to logd (best-effort by contract): logd
  acknowledged the append or the query finds the record; a counted drop is
  the honest answer when logd is saturated (the icount `smp1` profile —
  see the `policyd: audit emit deferred` baseline). Not ladder-gated.
- `SELFTEST: abi mode switch auth ok` — both authenticated switches applied
  (the unauthenticated denial is host-proven: one authority sender per boot).
- `init: netstackd route->policyd ok` / `net-egress: enforced (netstackd
  policy seam on)` — init pinned policyd's request endpoint + netstackd's
  `@reply` inbox into the slots `nexus-service-topology` declares for them
  (TASK-0324 P4f-4) and netstackd armed the connect/listen/bind seam
  (TASK-0043 P2); `!cap-deny: enforcer=netstackd class=net.connect dst=<ip>:<port>
  subject=0x<sid>` (or `class=net.bind port=… addr=…`) marks a refusal.
- `SELFTEST: egress deny ok` / `egress allow ok` / `egress learn collected ok`
  — connects through the socket contract against the subject's `net.connect` profile:
  CIDR/port refusals, an admitted target, a refusal collected under Learn
  (TASK-0043 P3; host twins in `tests/security_v2_host/`).
- `SELFTEST: ingress deny ok` — a bind to the NIC-facing address by a
  subject outside the NIC-facing fronts (`NIC_FACING_SUBJECTS`: `ingressd`,
  `dsoftbusd`) refused at the seam (RFC-0092 Layer A, TASK-0052 P1;
  grammar rule `AnyBindNeedsGateway`, host twin
  `test_reject_nonloopback_bind_without_intent`).

## Required negative host proofs

```bash
cargo test -p nexus-abi -- v2_reject --nocapture   # RFC-0091 suite
cargo test -p nexus-abi --test abi_filter_reject   # v1 suite (still green on v2 precedence)
cargo test -p policy --test schema_corpus          # shared grammar corpus
cargo test -p policyd                              # served profile = authored semantics
```

- v1 (TASK-0019): `test_reject_unbounded_profile`,
  `test_reject_unauthenticated_profile_distribution`,
  `test_reject_subject_spoofed_profile_identity`,
  `test_reject_profile_rule_count_overflow`,
  `test_reject_first_match_precedence_conflict_is_deterministic`,
  `test_reject_trailing_profile_bytes_as_malformed`,
  `test_reject_statefs_put_oversized_payload_fail_closed`,
  `test_reject_typed_distribution_subject_mismatch`.
- v2 (TASK-0028 P1): `test_reject_first_match_shadowing`,
  `test_reject_argument_injection`, `test_reject_regex_dos` (matcher and
  parser), `test_reject_stale_profile_epoch`,
  `test_reject_unknown_class_fails_closed`, `test_reject_oversized_profile_v2`.
- policyd frame handling: `test_abi_profile_get_v2_malformed_frame_is_fail_closed`,
  `test_abi_profile_get_v2_allows_privileged_proxy_subject_mismatch`,
  `selftest_profile_is_v2_with_authored_semantics`.
- learn pipeline (TASK-0028 P2): `test_learn_roundtrip` (policyd),
  `test_reject_eval_subject_spoof`, `learn_emission_is_rate_limited_and_counts_drops`,
  `cargo test -p nx --test policy_cli` (process boundary), `cargo test -p policy`
  (record format, generator).
- mode switch + seam (TASK-0028 P3): `test_reject_unauthenticated_mode_switch`,
  `test_reject_stale_mode_switch_epoch`, `authenticated_switch_applies_and_reverts`,
  `ungoverned_subject_is_unsupported_not_denied` (policyd),
  `decode_status_v2_binds_op_and_nonce` (nexus-ipc).
- network seam (TASK-0375 P3, amendment 2026-12-10):
  `test_reject_unprofiled_subject_at_the_network_seam` (nexus-ipc and
  netstackd), `test_reject_connect_to_port_zero_never_asks_policy`,
  `test_reject_client_udp_socket_hears_only_admitted_remotes`,
  `test_reject_udp_record_to_unadmitted_destination` (netstackd),
  `test_reject_unsolicited_datagram_on_a_client_socket`,
  `a_ninth_remote_replaces_the_oldest` (nexus-net-os),
  `test_reject_echo_needs_an_explicit_rule`,
  `test_reject_dsoftbusd_outside_its_ports_and_ranges`,
  `test_reject_nonloopback_bind_without_intent` (security_v2_host, every
  shipped profile), corpus `reject_echo_in_bind` / `reject_port_zero`.

## Anti-fake-green note

- Selftest marker emission is behavior-coupled: ABI `ok` markers are emitted
  only after profile subject binding matches the local kernel-derived
  `selftest-client` service identity and policy decisions are verified.
