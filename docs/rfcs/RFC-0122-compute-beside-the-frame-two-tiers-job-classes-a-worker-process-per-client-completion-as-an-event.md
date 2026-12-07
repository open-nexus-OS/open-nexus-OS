---
schema: 1
id: RFC-0122
title: "Compute beside the frame: two tiers, job classes, a worker process per client, completion as an event"
status: done
owners: ["@runtime"]
created: 2026-12-06
updated: 2026-12-07
subsystem: app-platform
tasks: [TASK-0368, TASK-0369]
depends_on: [RFC-0072, RFC-0111]
links:
  - label: "ADR: untrusted input is parsed in a worker process of its client's own"
    target: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md
  - label: "ADR: the broker (v1)"
    target: docs/adr/0045-pinched-compute-broker-and-backends.md
  - label: "ADR: the workpool"
    target: docs/adr/0046-deterministic-parallel-compute-workpool.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0122: Compute beside the frame: two tiers, job classes, a worker process per client, completion as an event

## Why

The broker of ADR-0045 runs one job at a time, answers by a header its client polls, computes
every client's job in its own address space and has one client (the proof harness). A picture
the user opens is the first real workload: it is untrusted input (a file's bytes run through a
parser), it must not block a frame (24 MP take longer than 16 ms on any hart), several are wanted
at once (the picture on screen, the tiles around it, a folder's thumbnails), and the one on
screen changes while the others are still queued (the user zooms on). None of the four fits v1.

## Scope

- **Owns:** the two compute tiers and which work belongs to which; the broker's wire (v2); job
  classes, the queue's bounds and its order; cancellation; completion as an event; the isolation
  domain of an untrusted job; the worker's contract with the broker; the backend seam.
- **Does not own:** the workpool's mechanism (ADR-0046); what a picture job computes (RFC-0123);
  process lifecycle orders (RFC-0111, ADR-0082); the memory authority's pressure levels.

## Contract (normative)

### 1. Two tiers

| tier | where | waits | for |
| --- | --- | --- | --- |
| **inside the frame** | the caller's own threads (`nexus-workpool`) | the caller, synchronously, within its frame budget | work whose result this frame shows: row bands of a paint |
| **beside the frame** | the broker (`pinched`) and its workers | nobody: the result arrives as an event | work longer than a frame or on untrusted input: a decode, a bake, a thumbnail |

A caller never waits for the second tier inside a frame. The DSL names neither tier: an app
states a picture, the runtime chooses.

### 2. The wire, version 2

Frames carry `['P', 'N', 2, op, session:u32, …]`, integers little-endian. A client is
identified by the kernel's `sender_service_id`; no frame carries an identity, and a sender
without a kernel-attributed name has no session. A session is one PROCESS's: two processes of
one app carry one kernel identity, so every request names its session by the number its process
chose at `OPEN` (never 0; its process id serves). The number selects among the sessions the
sender's identity holds and authorizes nothing — a number of another client's session finds
none (`test_reject_a_session_number_of_another_client`). One identity holds at most four
sessions; one more makes its own longest-idle session give way (told by an event `CLOSE`), and
is refused `STATUS_BUSY` while all four have work. A frame of another version or shape is
refused by an event when it names a session of its sender and dropped (counted) when it does
not: the broker has no reply path but the event endpoint.

Amended 2026-12-07 (TASK-0369, board): the session number. Before, a session was the kernel
identity's, and a second `OPEN` replaced it — the second instance of an app ended the first's
session, its worker and its sources (`two_processes_of_one_app_each_hold_their_session`).

| op | request | moved capability | answer |
| --- | --- | --- | --- |
| `OPEN = 1` | — | SEND to the endpoint the client receives its events on | event `OPEN` (`job` = the session's number, `a` = jobs it may queue, `b` = sources it may register); an `OPEN` of a number that is open replaces that session |
| `SUBMIT = 2` | `job:u32, class:u8, kind:u8, backend:u8, 0, params[..40]` | the job's memory object | event `SUBMIT` with the job's status |
| `CANCEL = 3` | `job:u32` | — | the job's event with `STATUS_CANCELLED`: at once for a waiting job, at most one chunk later for a running one |
| `CLOSE = 4` | — | — | none; the client's waiting jobs are dropped, its worker is ended, its sources closed |
| `SELFTEST_CRASH = 5` | — (the bare head: it names no session) | — | none: the broker exits (the proof harness only; anyone else: `STATUS_DENIED` on each of its sessions) |
| `SOURCE = 6` | `source:u32, len:u32` | an input object | none when it is taken (the jobs that name it answer); event `SOURCE` with the status when it is refused |
| `SOURCE_DROP = 7` | `source:u32` | — | none |
| `STATS = 8` | — | — | event `STATS`: `job` = jobs answered since start, `a` = the broker's heap bytes in use, `b` = worker processes alive, `queue_us` = requests dropped |

An event is a frame `['P', 'N', 2, EVENT | op, job:u32, status:u32, a:u32, b:u32, queue_us:u32,
run_us:u32]` (28 bytes) sent to the endpoint named at `OPEN`, never blocking: while the
client's queue is full (or the client frozen) the event is owed — at most 48 per client, in
order — and sent when the queue has room; a dead endpoint closes the client.

**The job's object** carries the output (and, for the in-place kinds, the input) and begins
with the job header, 32 bytes: `[magic, status, a, b, c, d, progress, cancel]`. The result is
written first and the header last; the event is sent after the header. A client reads the event
and then the object — never the object in a loop. In-place data begins at byte 32; a picture's
pixels at byte 4096 (a page, so the pixels can be mapped apart from the header). `job` is the
client's own number; a second `SUBMIT` of a number still in flight is answered
`STATUS_DUPLICATE` and never ends the live job.

**A source** is an input a client registers once and names in any number of jobs (a file read
once serves its probe, its fitted decode and every tile). It is a plain memory object of at
most 64 MiB; the broker **seals** it on receipt (ADR-0080: the object has no writer for the
rest of its life, whoever holds a capability), so the bytes a parser checked are the bytes it
reads. An object that cannot be sealed — somebody maps it writably, it is lazy, or it is a
read-only alias of an unsealed one — is answered `STATUS_DENIED`. A client holds at most 8
sources; registering a number again replaces it for jobs submitted afterwards.

Status values: `OK 0, MALFORMED 1, OVERSIZED 2, BAD_KIND 3, IO 4, BAD_INPUT 5, DENIED 6, BUSY 7,
CANCELLED 8, WORKER_LOST 9` (`a` = 1 exited, 2 deadline, 3 out of contract)`, BACKEND_UNBUILT 10,
UNAVAILABLE 11, DUPLICATE 12`.

### 3. Classes and the queue

Three classes, served strictly in this order, first in first out within a class:
`VISIBLE = 0` (what the screen shows now), `NEAR = 1` (what the next interaction shows),
`BACKGROUND = 2` (thumbnails, bakes). The queue holds at most `MAX_QUEUED = 64` jobs in all and
at most `MAX_QUEUED_PER_CLIENT = 32` of one client; a submit beyond either is answered
`STATUS_BUSY` at once and nothing is queued. Starvation of a lower class by one client's flood
is bounded by the per-client cap, and across clients by round-robin over the clients within a
class.

Jobs in flight: one per worker process (the worker spreads it over its own threads), and one
trusted job on the broker's own pool. A trusted job runs to its end on the broker's thread —
one per pass of its loop, so requests, answers and deaths are read between two of them. A
`VISIBLE` job does not preempt a running job of a lower class; it is the next to start, and a
client that wants it sooner cancels what it no longer shows.

**Sessions.** At most 16 clients hold a session. A seventeenth takes the place of the session
that has no job waiting or running and was heard of least recently; that client is told
(event `CLOSE`) and opens again when it has work. If every session is busy the open is answered
`STATUS_BUSY`.

### 4. Cancellation

`CANCEL` removes a queued job, or sets the running job's `cancel` word. A job kind is cut into
chunks (rows of one batch); the worker reads the word between chunks and stops. The bound is one
chunk, and a kind states its chunk's worst case. A cancelled job's memory object is released
like a finished one's; its content is unspecified.

### 5. Isolation domains

A job kind is **trusted** (its input is the system's own: the proof transforms, a system asset's
bake) or **untrusted** (its input comes from a file, the network or another app). A trusted job
runs on the broker's pool. An untrusted job runs in a **worker process of its client's own**
(ADR-0074):

- one worker per client (`sender_service_id`), at most `MAX_WORKER_PROCESSES = 8` alive; made at the
  client's first untrusted job from the sealed worker image init hands the broker at its spawn
  and at every respawn (ADR-0080, ADR-0081), killable, named by the broker
  `pinched-worker.<slot>` — the kernel's id of that name is how the broker tells one worker's
  answer from another's;
- its capability table is declared in one place (`nexus-service-topology`,
  `slots::pinched::worker`) and holds what the broker grants and nothing else: the wake fence
  (WAIT), SEND to the broker's done endpoint, a read-only alias of its control object, and for
  the length of one job that job's memory object and its sealed source. No service route, no
  file, no device, no other client's object. What the kernel gives every process at birth —
  its parent's bootstrap endpoint, with it the right to make processes — the worker closes
  before it reads its first input;
- **frozen when idle** (ADR-0082): the broker suspends it once its job is answered and resumes
  it for the next; a frozen worker costs its resident pages and no time;
- ended when its client closes or dies, when another client needs its slot and it is the one
  idle longest, or when it exits, overruns its job's deadline (30 s) or answers out of
  contract — then the job is answered `STATUS_WORKER_LOST` and the next job gets a new worker.

The worker's contract: wait on the fence for the next sequence number; read the job's record
from the control object (`seq`, `kind`, `params`, the source's number and length); map the
source read-only and the job's object writable; compute, reading `cancel` between chunks; write
the result, then the header; unmap and close both; send `DONE(seq, status, a, b, run_us)` on
the done endpoint. A `DONE` whose sender is not that worker, whose `seq` is not the job in
flight, whose status no job function answers or whose header is not written, ends the worker.

The broker's own endpoints — the done endpoint, the endpoint the kernel reports its children's
deaths on, its job clock's — are minted at its start through init's control plane. Its loop
waits on those three and its server endpoint at once and on no clock.

### 6. The backend seam

A job runs on a `Backend`: `Local` (the broker's pool, or a worker process — which, is the
kind's trust) is built; `Remote` (a job travelling to another device) is named and refused:
`Backend::select` answers `Unbuilt` for it and a submit that asks for it is answered
`STATUS_BACKEND_UNBUILT`. Through the seam travel a job's bytes and its parameters; a
capability never does. The determinism contract holds over every backend: one job's result is
the same bytes on one worker thread and on many.

### 7. The job line

One line per window of 64 jobs and at most one per second: `pinched: jobs n= class=v/n/b
queue_us=p50/max run_us=p50/max overhead_us=p50/max cancelled= lost= workers=`. `overhead` is
the time between a frame's receipt and its event that is neither waiting in the queue behind
another job nor inside the job function.

## Invariants

- Every queue, table and buffer has a constant bound; beyond it the answer is `STATUS_BUSY` or
  `STATUS_OVERSIZED`, never a wait and never a truncation — `test_reject_queue_over_bound`,
  `test_reject_job_number_in_flight`.
- A client names only its own jobs: `CANCEL` and events are matched on
  `(sender_service_id, job)` — `test_reject_cancel_of_another_clients_job`.
- No address space holds two clients' untrusted input: `test_reject_cross_client_object`
  (the grant list of a worker names one client's objects), `SELFTEST: pinched isolation ok`.
- A worker reaches nothing but its broker: `test_reject_worker_ipc` (the grant list holds one
  endpoint, the done endpoint) and on the running system the worker's own probe, which tries
  every slot of its table both ways and counts what the kernel does not refuse: zero.
- An input has no writer while it is parsed: a source that cannot be sealed is refused
  (`sessions_and_sources_are_bounded`).
- The broker's memory is steady: what a job allocates is freed when it is answered —
  `SELFTEST: pinched heap steady ok` over 10 000 jobs, every tenth in a worker process: the
  heap in use the broker reports before and after is the same number.
- A remote backend is refused by name until it is built: `test_reject_remote_backend_until_built`.

## Failure model

| condition | answer |
| --- | --- |
| malformed frame, unknown op or kind | `STATUS_MALFORMED` / `STATUS_BAD_KIND` as an event |
| a request before `OPEN` or naming a session that is not the sender's, or the event endpoint dead | the request is dropped with what it moved (counted); a dead endpoint closes the session |
| a session ended to make room (event `CLOSE`) | the client opens again with its next request and registers its sources again |
| a job names a source the client has not registered | `STATUS_BAD_INPUT` |
| a kind the client may not submit (the worker's own proofs, from anyone but the harness) | `STATUS_DENIED` |
| queue or per-client bound reached | `STATUS_BUSY`, nothing queued |
| object smaller than the kind needs | `STATUS_OVERSIZED` |
| the input refused by the job (a malformed picture) | `STATUS_BAD_INPUT` with the kind's reason in `a` |
| worker fault, deadline overrun, out-of-contract answer | worker killed, `STATUS_WORKER_LOST`, the next job gets a new worker |
| no worker can be made (image missing, table full of busy workers) | the job waits in its class; a missing image answers `STATUS_UNAVAILABLE` |
| the broker is restarted | its sessions are gone: a client's waits end with its event endpoint's last sender (or stay unanswered where the endpoint has other senders); a client opens again over a fresh route |
| the client dies | its jobs are dropped, its worker is ended, its objects are closed |

There is no inline fallback for an untrusted job: a client never parses the input itself when
the broker refuses.

## Security

Threat: a crafted file takes over its parser. Then the attacker holds a process with the job's
own bytes, an output buffer and a way to say "done" — it cannot read another client's picture,
open a file, talk to a service or outlive its client. It can burn its job's time (bounded by the
deadline) and fill its own memory (bounded by the worker's limit, charged to it). The broker
never parses a job's bytes; it reads fixed-size headers it bounds first. DON'T: give a worker a
route "just for logging"; reuse one worker for two clients; let a client name a worker.

## Proof

```bash
cargo test -p pinched            # queue order, bounds, cancel, the seam, the grant list
just test-os headless            # SELFTEST: pinched queue ok / cancel ok / isolation ok / heap steady ok
                                 # pinched: worker start (slot= us=) — what making a worker cost
```

Board: the job line's `overhead_us` at most 200; a warm worker start (resume to first chunk) at
most 20 ms.

**Who holds a route.** Every app process: execd clones its SEND to the broker into each child
(`slots::app_child::PINCHED`), like the compositor's route. The broker is not a privilege: a
client gets its own jobs computed, in its own worker, on its own inputs.

## Alternatives considered

- **Parse in the app's own process on a thread.** The app holds its user's files and its
  window; a parser bug there is the app's whole authority. Rejected.
- **One worker process for all clients.** Cheaper, and one client's crafted file reads the
  next client's picture from the heap. Rejected.
- **A worker per job.** Clean, and every picture pays a process start; a frozen worker per
  client costs its pages only.
- **Completion by a fence the client waits on.** A fence cannot be a waitset member; the app's
  loop waits on endpoints. An event on the endpoint it already waits on needs no second wait.
