# Open Nexus OS — Agent Guide (SSOT)

Single source of truth for AI agents working in this repo. Other entry points
(`AGENTS.md`) point here. Keep this file lean: rules and commands live here,
narratives live in `docs/`, execution state lives in `tasks/`.

## What this is

An independent capability-microkernel OS in Rust for RISC-V (`qemu-system-riscv64 virt`
and a real RISC-V board),
following capability-microkernel principles: minimal kernel (sched/vm/ipc/caps), userspace
services, capability-based security, deny-by-default policy. Host-first
development, QEMU-last proof.

## Repo map

- `source/kernel/neuron/` — microkernel (no_std, RISC-V)
- `source/services/` — userspace daemons (windowd, gpud, samgrd, policyd, …)
- `source/drivers/` — userspace drivers (hardware-facing, contract-sensitive)
- `source/libs/` — shared libraries (nexus-abi, nexus-ipc, nexus-gfx, …)
- `userspace/` — host-compatible libraries and domain logic
- `tools/nx/` — DSL compiler/CLI + integration chain tests
- `tasks/` — planning as data (RFC-0115): `milestones/` (the order), `sprints/` (the week),
  `TASK-*` ledgers (execution truth), `SUBSYSTEMS.md` · `docs/rfcs/` — design contracts
- `docs/adr/` — architecture decisions · `docs/<subsystem>/` — how the code fits together
  (one folder per subsystem; map in `docs/README.md`)

## Build & verify

```bash
just check        # fast pre-commit gate: fmt + clippy + deny + arch (~3-5 min)
just test-host    # host test suite (workspace, kernel excluded)
just test-all     # full gate: check + tests + miri + kernel + QEMU SMP
just test-os      # QEMU selftest ladder (default profile=headless)
just start        # build + launch interactive OS (visible virgl window)
just dep-gate     # RFC-0009: forbidden-crate scan of the OS graph
just brief        # RFC-0115: active milestone, this week's sprint, open work (also at session start)
just help         # full task catalog
```

- QEMU/build logs land in `build/logs/<profile>--<timestamp>/`
  (`uart.log`, `hypothesis.json`; decode via `docs/testing/run-logs.md`;
  `build/logs/latest` symlink; prune with `just logs-gc`).
- **One toolchain, pinned.** `rust-toolchain.toml` pins
  `nightly-2026-11-07` and EVERYTHING uses it — lint, fmt, host tests, the OS
  cross-build, `just start`, CI. Never introduce a floating `+stable` in a
  recipe: a stable/nightly split silently diverges (a lint on newer stable
  accepts APIs like `is_multiple_of` that the pinned build rejects; floating
  rustfmt reorders imports local≠CI). If clippy suggests an API newer than the
  pinned toolchain, keep the old form with `#[allow(unknown_lints, clippy::…)]`
  (the `unknown_lints` guard is required so the allow doesn't error on the
  pinned clippy). `just test-all` builds with this same toolchain, so a green
  `test-all` predicts a green `make build` / `just start` / CI.
- **When the pin moves** (operator 2026-12-09, TASK-0374): only at a milestone-step boundary, never
  inside a step — when the web engine's pin is above ours, a security fix needs a newer compiler, or
  about six months (two engine bumps) have passed. Date: the last nightly of the version that became
  the newest beta at or above the engine's pin (probe `static.rust-lang.org/dist/<date>/channel-rust-nightly.toml`).
  A move is its own commit: measure the candidate first, then `check`, `diag`, `lint-kernel`,
  `dep-gate`, the touched tests, `build-os-workspace`, a QEMU lane and a board cycle; from W1 on it
  rebases the `std` patch set too.
- Formatting: **never plain `cargo fmt`** — config lives in
  `config/rustfmt.toml`. Approved command:
  ```bash
  cargo +nightly-2026-11-07 fmt --all -- --config-path config/rustfmt.toml
  ```
- **Warnings are a hard gate**, not telemetry: `just diag` (in `test-all`)
  denies any warning under host + os + kernel cfgs, and the real OS build
  (`scripts/build.sh` under `NEXUS_WARN_GATE=1`) fails on per-service warnings.
  Fix warnings or cfg-gate the code — do not add `#[allow(dead_code)]`; if an
  item is only used under one cfg, `#[cfg(nexus_env="os")]`-gate it so the
  other cfg never compiles it. (`NEXUS_ALLOW_WARN=1` is a local-only escape.)
- OS builds: services use `--no-default-features --features os-lite`;
  host/OS split via `nexus_env = "host" | "os"` cfg — never invent new cfgs.

## Hard rules

Canonical rule = inside the tag; prose = the "why". Tag vocabulary is tiny on
purpose (`protection_zones`, `critical`, `forbidden`, `verification_gate`) so
`critical` stays scarce.

<rules>

<protection_zones> <!-- read freely; access="approval" ⇒ modifying needs explicit user approval; enforced by .claude/hooks/protect-zones.py (PreToolUse → prompts for approval) -->
<zone path="source/kernel/**" access="approval" reason="microkernel"/>
<zone path="source/libs/**" access="approval" reason="ABI stability"/>
<zone path="Cargo.toml" access="approval" scope="root"/>
<zone path="Makefile" access="approval"/>
<zone path="scripts/**" access="approval"/>
<zone path="config/**" access="approval"/>
<zone path="recipes/meta/**" access="approval"/>
<zone path="tasks/**" access="approval" reason="execution truth" note="frontmatter (status, title, phases, goal, steps) ONLY via `nx ledger` — no prompt; a body edit by hand prompts; never sed/python into tasks/"/>
<zone path="source/services/**" access="iteration" note="iteration ground; windowd/samgr/policyd/dsoftbus (ABI/security/windowing) need extra care + tests"/>
</protection_zones>

<critical id="no-fake-green"> <!-- gate: scripts/check-chain-markers.sh -->
UART markers = proof of behavior. `*: ready` / `SELFTEST: * ok` ONLY after real
behavior. Stubs → `stub`/`placeholder`, never `ok`. Marker = stable contract:
change one → update `scripts/qemu-test.sh` + `tools/nx/chains/markers.txt` + docs
together.
</critical>

<critical id="no-auto-commit">
NO commit without explicit user approval this session. Propose a scoped message
instead. Small commits, one intent. Feature branches, never `main`.
</critical>

<critical id="security-invariants" ref="docs/standards/SECURITY_STANDARDS.md">
Never log secrets/keys. Never commit, log or write into docs, tests, goldens, measurements
or agent notes what identifies a person or a device: passwords, tokens, keys, MAC addresses,
serial numbers, EEPROM/fuse contents, Wi-Fi names and their keys, public IP addresses —
measurements record the source and the format ("TLV 0x24, 6 bytes"), never the value; tests
use synthetic values; a stock-system dump is redacted before it lands. A value of the project's
own developer board already in the history needs no history rewrite or force push (operator
2026-12-16); new commits still carry none. Identity = `sender_service_id` from kernel IPC, never
payload strings. Bound input sizes before parsing. Sensitive ops → `policyd`
(deny-by-default). MMIO = USER|RW only, never exec. No `unwrap`/`expect` on
untrusted input. Security changes need `test_reject_*` tests + hardening markers.
</critical>

<critical id="agent-budget" enforced-by=".claude/hooks/agent-budget.py">
Tokens are the sprint's scarcest resource (W45 lost two days to parallel agents). The main
session works; an agent gets a brief, never the conversation — never `fork`, never `Workflow`.
Legwork: `model: sonnet` (searches, log digests: `haiku`), `effort: low|medium`; two read-only
searches may run side by side, everything that edits or builds runs alone. Fable runs only as
`architect` (decides, read-only; default fable high) and `critical-writer` (one delicate bounded
change; default fable medium), each from the brief form its definition names (`.claude/agents/`);
the call picks the cheapest setting that gets the result right — fable medium for a clear
invariant, fable high for the hardest one (a lock order, the scheduler), opus high/xhigh for a
wide change whose invariant is simple, opus max only when the brief says why. A brief is self-contained (the files,
the steps, the result file) — the agent writes its result to that file, a resumed session reads
the file and never re-spawns for a result that exists, and a follow-up continues the living
agent. Hook caps per 5 h: 12 legwork (3 per 10 min), 3 architect and 3 critical-writer on fable
(one fable agent per 10 min); once those are used (or fable's account limit is hit), 3 more
architects on opus max and 4 more critical-writers on opus high/xhigh; any other
strong-model agent asks the user. Through 2027-01-04 (operator 2026-12-27, double use; the hook
goes back by itself): two writing agents at once, three on 2026-12-27, each in its own checkout
(`git worktree add --detach`, no branch) with files no other writer has, plus three reading ones,
and twice the caps; lanes, images and the merge stay with the main session, one at a time.
Architecture, security and hard
bugs go to the architect, never to sonnet; protection-zone code is written by the main session
or the critical-writer. Model use follows the Model protocol.
</critical>

<forbidden>
<item>Blanket `#[allow(dead_code)]` — cfg-gate under `nexus_env="os"` instead</item>
<item>`unwrap`/`expect` on untrusted input · logging secrets/keys</item>
<item>`parking_lot`, `parking_lot_core`, `getrandom` in the OS graph (RFC-0009)</item>
<item>Agents forked, on a strong model outside `architect`/`critical-writer`, or without a result file · the conversation as a brief · `Workflow`</item>
<item>Floating `+stable` in any recipe (one pinned nightly) · new cfgs beyond `nexus_env="host"|"os"`</item>
</forbidden>

<verification_gate name="warnings" enforced-by="just diag ; scripts/build.sh NEXUS_WARN_GATE=1">
Zero warnings under host+os+kernel cfgs is a HARD FAILURE. Fix or cfg-gate — never blanket-allow.
</verification_gate>

<verification_gate name="dependency-hygiene" enforced-by="just dep-gate ; config/deny.toml">
Forbidden crates (see &lt;forbidden&gt;) must not enter the OS graph. Licenses: Apache-2.0/MIT/BSD only.
</verification_gate>

<verification_gate name="structure" enforced-by="just structure-gate (in just check)">
Module-size ratchet: no .rs file > ~600 LOC unless grandfathered in config/loc-baseline.txt
(may shrink, never grow). New OS services ship src/ + tests/ (config/service-layout.allow).
</verification_gate>

<verification_gate name="architecture-boundaries" enforced-by="just arch-check ; arch-gate ; ADR required">
Crossing kernel↔userspace ABI, service↔service IPC, host↔OS gates, or policy authority
needs an ADR. Keep drivers/policy out of the kernel. No Linux/Wayland — the UI path is
windowd (compositor SERVICE) + app-host widgets; window UI belongs in widgets, not windowd.
</verification_gate>

</rules>

**Conventions** (style, not damage-on-lapse invariants): CONTEXT headers per
`docs/standards/DOCUMENTATION_STANDARDS.md` stay in sync; `#![forbid(unsafe_code)]`
in userspace crates; only core libraries carry the `nexus-` prefix; comments in
English; prefer modular files (~600 LOC) over monoliths.

## Workflow

1. Orient with `just brief` / `nx ledger show <ID>` (compact; read a ledger body only for the
   decisions you need) and the linked RFC/ADR contracts; stay inside the task's touched paths.
   **Planning state is written only through `nx ledger`** (phase, set, step, goal, plan) — never
   by editing frontmatter or prose progress by hand; `just ledger-gate` (in `just check`)
   enforces the format. Before a task starts: the `plan-package` skill (goal with a number,
   named consumer, estimate from history, phases as user stories with measurable gates).
   A task `in_progress` belongs to the building session; drafts, milestones and sprints may
   change in parallel from the planning conversation (Section 9).
2. New syscall/service API/wire format/protocol → RFC seed first
   (`docs/rfcs/RFC-TEMPLATE.md`, next free number; the index is derived: `nx ledger list --kind rfc`).
3. Host-first: prove logic with host tests, then confirm in QEMU. Pick the
   smallest honest proof set; state target behavior → proof → regression
   signal.
4. Bounded debugging: form hypotheses, check `docs/testing/run-logs.md` (hypothesis IDs)
   first, no endless retry chains.
5. Docs sweep before "done": phases and status via `nx ledger`, RFC status, CHANGELOG, and
   `nx ledger stale` — every doc whose `sources` you changed: fix it, then
   `nx ledger set docs/<path> verified <today>`; a moved doc: `nx ledger relink <old> <new>`.
   Docs carry no task status. Progress reports use `nx ledger table` (counted, never estimated).

## Model protocol — who thinks, who types

The main session stays on opus (`claude --model opus`, effort high or xhigh — the user's choice) through a whole package;
the user switches no model. Fable is called as an agent from a written brief — facts with their
sources, the files to read, the hypothesis marked as a guess, the question — and answers into a
result file with the decision and what would refute it.

1. **ARCH**: the main session orients (ledger, RFC/ADR, plan-package) and briefs the `architect`
   with every decision of the package up front — design, cuts, gates, the delicate changes. Its
   result becomes the WORK ORDER: the ledger's phases/steps plus a handoff note in the memory dir
   (`work-order-<task>-<date>.md`: state, files, steps in order with commands and gates,
   done-marks, open questions, return point). The architect reads only, so it may decide the next
   phase while the current one's lane runs.
2. **BUILD**: the main session executes the work order step by step and ticks the done-marks.
   Legwork goes to sonnet/haiku agents. A larger problem — a gate red twice for a cause not
   understood, a question the work order does not answer — goes to the architect with the
   measurements and the legwork agents' result files (a follow-up continues the same one). A
   delicate bounded change (the scheduler, a lock, a trap path, a capability check, an ABI
   boundary) goes to the `critical-writer` with its invariant, files and gates; the main session
   reads its diff before any lane runs.
3. **REVIEW**: the main session judges the gates, the board cycle, the docs sweep, the ledger and
   the commit proposal.

A package that is delicate as a whole (the kernel off its lock, a new ABI) runs with the main
session on fable instead: the session stops before it starts and prints `MODEL → fable` with the
reason and the return point.

A resumed session (after a budget cut or compaction) first reads the work order's done-marks
and the agents' result files, then continues at the first open step.

## Read more

- `docs/README.md` — the docs entry point: one folder per subsystem, every page with its role
  (read a page's 5-line header first; open the body only if it answers your question)
- `.claude/skills/` — plan-package (RFC-0115 planning ritual) + code-quality + architecture-review
  (design gate) + boot-proof + verify workflows
- `.claude/skills/driver-bringup/` — driver / board / SoC-block bring-up playbook: measure on the
  stock system → hypotheses with a decision criterion → gate → code → gate → sharpen (recipes,
  gate library, traps, ledger template)
