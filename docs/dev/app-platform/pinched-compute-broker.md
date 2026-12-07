<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# pinched — the compute broker

`source/services/pinched/` computes **beside the frame**: work that is longer than a frame
or runs on untrusted input. A client submits a job and goes on; the result arrives as an
event on an endpoint the client already waits on. Contract: RFC-0122; isolation: ADR-0074;
the service's origin and its backends: ADR-0045.

| tier | where | who waits |
| --- | --- | --- |
| inside the frame | the caller's own threads (`nexus-workpool`) | the caller, within its frame budget |
| beside the frame | pinched and its worker processes | nobody — completion is an event |

## What an app developer sees: nothing

The DSL names no broker, no job and no thread. An app states `Image { file: … }`; the runtime
(app-host) is the broker's client. Every app process holds a route (execd clones it into each
child, `slots::app_child::PINCHED`) — the broker is no privilege: a client gets its own jobs
computed, in its own worker process, on its own inputs.

## A session

```text
client                                   pinched                        worker of this client
  OPEN  (+ SEND of my event endpoint) ─▶ session by sender_service_id
  ◀─ event OPEN
  SOURCE n (+ the file's object)      ─▶ seals it, keeps it
  (◀─ event SOURCE only when refused)
  SUBMIT job, class, kind, params     ─▶ queue (class, then turns)   ─▶ fence: run seq
        (+ the job's object)                                            maps source ro, object rw
                                                                        result, then header
                                      ◀───────────────────────────────  DONE(seq)
  ◀─ event SUBMIT(job, status, …)
  read the object
```

- **Identity** is the kernel's `sender_service_id`; no frame carries a name.
- **The object** begins with a 32-byte header `[magic, status, a, b, c, d, progress, cancel]`,
  written last. In-place data begins at byte 32, a picture's pixels at byte 4096.
- **A source** is an input registered once and named by any number of jobs. The broker seals
  it: it has no writer while a parser reads it. Send a plain object you no longer write.
- **A source the broker takes is not answered** — only a refused one is (an event of
  `OP_SOURCE` with the source's number). `SOURCE_DROP` and the cancel of a finished job are
  silent too; `STATS` answers the broker's counters and is the barrier a proof waits on.
- **A request before `OPEN` is dropped** without an answer: a client opens first.
- **A session is your process's.** Every request carries the session's number after its head —
  the number you chose at `OPEN` (your process id serves; never 0). Another instance of your
  app has the same kernel identity and its own session beside yours. An identity holds four
  sessions at most: one more ends its own longest-idle one, which hears an event `CLOSE` and
  opens again — handing its sources again — when it next has work.
- **Events never block the broker.** While your queue is full an event is owed (48 at most)
  and sent when there is room. Never poll the object.

The wire lives in one module, `pinched::protocol` (ops, statuses, `Submit`, `Event`,
`Header`, `PictureDecode`) — clients encode with it and never by hand.

app-host is the first client (`source/services/app-host/src/probe/pictures/`): its event
endpoint is the app's jobs endpoint (`slots::app_child::JOBS`, a member of its wait set — the
file service's load answers arrive there too), its jobs are an `Image { file }`'s probe and
decodes (RFC-0123 §4).

## Classes, bounds, cancel

| | |
| --- | --- |
| classes | `VISIBLE` (the screen shows it now), `NEAR` (the next interaction), `BACKGROUND` — served strictly in this order; clients take turns within a class |
| queue | 64 jobs in all, 32 of one client; beyond: `STATUS_BUSY` at once, nothing queued |
| sessions / sources | 16 clients (the one idle longest makes room), 8 sources each, 64 MiB a source |
| cancel | a waiting job: answered at once; a running one: it reads the `cancel` word between two chunks and stops — one chunk is the bound |
| deadline | 30 s a job; the worker is ended and the job answered `STATUS_WORKER_LOST` |

## Job kinds

| kind | trust | input | output |
| --- | --- | --- | --- |
| `JOB_MAP_MIX_U32` (1) | trusted | u32 elements in place | the same, transformed |
| `JOB_SVG_RASTER` (2) | trusted | UTF-8 SVG in place | BGRA pixels in place |
| `JOB_INET_TREE_SUM` (3) | trusted | a depth | the folded value + dispatch counters |
| `JOB_PICTURE_PROBE` (16) | untrusted | a source | header: width, height, flags |
| `JOB_PICTURE_DECODE` (17) | untrusted | a source + `PictureDecode` | premultiplied BGRA at byte 4096 |
| `JOB_WORKER_PROBE` (31) | the harness only | — | the worker's own proofs |

A **trusted** kind (the system's own input) runs on the broker's pool, one per pass of its
loop. An **untrusted** kind runs in a worker process of its client's own.

## Worker processes

One per client that submits untrusted input, eight at most, made from the sealed image
`pinched-worker` (init hands it to the broker; `source/services/pinched-worker/`). A worker's
whole capability table is declared in `nexus-service-topology` (`slots::pinched::worker`):

| slot | what | for |
| --- | --- | --- |
| `WAKE_FENCE` | a fence (WAIT) | its value is the sequence number of the job to run |
| `DONE_SEND` | SEND | the broker's done endpoint — the one endpoint a worker reaches |
| `CONTROL` | a read-only object | the record of the job to run |
| `JOB`, `SOURCE` | objects, one job long | the output and the sealed input |

It closes the capability the kernel gave it at birth before it reads its first input, is
frozen whenever it has no job, and is the only image that links a decoder. Its death, its
silence past the deadline or an answer out of contract cost its client that one job.

## The job line

`pinched: jobs n= class=v/n/b queue_us=p50/max run_us=p50/max overhead_us=p50/max cancelled=
lost= workers=` — one per window of 64 jobs, at most one a second. `overhead` is what the
broker itself costs a job. The line carries counts and times only.

## Proofs

- host: `cargo test -p pinched` (the deciding half over a recording system: order, bounds,
  cancel, grants, lost workers), `cargo test -p pinched-worker` (the picture jobs over the
  decoder's corpus);
- QEMU: `SELFTEST: pinched queue ok` · `cancel ok` · `isolation ok` · `heap steady ok`
  (10 000 jobs, every tenth in a worker process), `SELFTEST: picture decode ok` · `picture
  reject ok` (two pinned pictures decoded in a worker process to the host's digests; what is
  no picture refused by name — `pinched::proof`), and the trusted kinds' proofs below;
- the line `pinched: worker start (slot= us=)`: what making a worker process cost.

## First workload: banded SVG rasterization (D4)

`nexus-svg` gained a reusable band API for this: `plan_document_at` tessellates
once into an immutable `RasterPlan`; `RasterPlan::rasterize_rows(y0, y1, …)`
renders any row band byte-identically to the full rasterize (rows carry no
cross-row state — proven by `userspace/ui/svg/tests/band_parity.rs`). pinched
parses + plans once per job, shares the plan read-only across workers, and
each worker rasterizes its row band into the shared output buffer.

Proofs (QEMU markers, SMP=1 and SMP=2 profiles):

- `SELFTEST: pinched bounded ok` — an oversized job is refused by its event and its header.
- `SELFTEST: pinched determinism ok` — parallel mix result equals the local
  reference and `workers >= 1`.
- `SELFTEST: pinched svg ok` — the broker's banded parallel raster is
  byte-identical to a local full rasterize with the same library and
  `workers >= 1` (the speedup result-proof: identical pixels + parallel
  dispatch; wall-clock timing is deliberately not gated — QEMU MTTCG timing
  is not stable evidence).

The icon/asset bakes run at build time (`userspace/ui/app-icons/build.rs` et al.); the
first runtime clients are the proof harness and the runtime's pictures.

## Second backend: the interaction-net evaluator (Phase E)

`source/libs/nexus-inet/` is a minimal interaction-combinator net evaluator
(Lafont-style agents ERA/CON/DUP plus a number leaf and a binary-add pair) —
the proof that the broker's job-graph interface really is backend-agnostic.
Nets are stored in a bounded, RECYCLING arena (exhaustion = a refused job,
never OOM); ports are atomics, so workers share the arena in safe Rust; the
next-round redex queue is a locked deque (no lock-free experiments in v1 —
atomic port-linking is a later, separately proven step). Reduction is
round-based on the same workpool: every round partitions the current redex
list with the deterministic chunk math. The calculus is confluent, so
`workers = 1 ≡ workers = N` holds by construction — proven by the host
equality matrix (real threads: identical value AND interaction count) and the
QEMU markers `SELFTEST: inet determinism / bounded / parallel exec ok`.

Honest v1 scope: clients declare workloads (`JOB_INET_TREE_SUM` carries only
the tree depth); a generic net-serialization wire format is a documented
follow-up, as is the first real customer (tree-shaped compiler/type-checker
passes — symbolic, embarrassingly tree-parallel). GPU/distributed backends
remain future scope behind the same job-graph interface.

## Known bounds

- Job size of the trusted kinds: `MAX_JOB_ELEMS` u32 elements, SVG targets up to
  `MAX_SVG_JOB_DIM`² and `MAX_SVG_BYTES` source bytes — refused by the job's status beyond.
- The broker allocates nothing per job (`SELFTEST: pinched heap steady ok`).
- A restarted broker has no sessions: a client opens again over a fresh route. A running app
  is not told of the restart; its next picture waits for its relaunch.
