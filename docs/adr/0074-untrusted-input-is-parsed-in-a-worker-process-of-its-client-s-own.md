<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0074: Untrusted input is parsed in a worker process of its client's own

- Status: Proposed (2026-12-06, TASK-0368)
- Date: 2026-12-06
- Links:
  - Tasks: `tasks/TASK-0368-pinched-v2-a-queue-with-classes-and-cancellation-a-worker-process-per-client-for.md`, `tasks/TASK-0369-pictures-png-and-jpeg-decoded-on-every-hart-to-the-size-shown-tiles-for-zoom-cac.md`
  - RFCs: `docs/rfcs/RFC-0122-compute-beside-the-frame-two-tiers-job-classes-a-worker-process-per-client-completion-as-an-event.md` (§5), `docs/rfcs/RFC-0123-pictures-own-decoders-decoded-to-the-size-shown-beside-the-ui-thread.md`
  - Related ADRs: `docs/adr/0045-pinched-compute-broker-and-backends.md` (amended: the runtime is a client), `docs/adr/0080-a-process-runs-from-a-sealed-image-text-mapped-from-its-frames-data-copied-no-other-exec-path.md`, `docs/adr/0082-a-process-is-its-address-space-the-parent-orders-it-whole-freeze-thaw-kill-and-a-frozen-receiver-refuses-the-park.md`

## Context

The first parser of foreign bytes arrives with the picture decoders: a file a user was sent is
run through an inflater, a Huffman decoder and an inverse transform. The code is ours, written
without `unsafe`, bounded and fuzzed — and a decoder is still where a system is entered. Three
places could run it: the app's process (it holds the user's files and a window), the broker's
process (it would hold every client's input at once), or a process that holds nothing.

## Decision

- An untrusted job runs in a **worker process the broker makes for that one client**, from the
  sealed worker image. The worker's capability table is declared in one place
  (`slots::pinched::worker`) and holds the wake fence, SEND to the broker's done endpoint, a
  read-only alias of its control object, and — for the length of a job — that job's memory
  object and its input. Nothing else is ever granted to it, and the one thing the kernel gives
  every process at birth (its parent's bootstrap endpoint, with it the right to make
  processes) the worker closes before it reads its first input.
- An input is **sealed** by the broker before any worker sees it: the object has no writer for
  the rest of its life, so a parser cannot be raced by the process that sent the bytes.
- The broker is the worker's parent: it grants, resumes, suspends and kills. A worker is frozen
  whenever it has no job and ended with its client.
- The runtime (app-host) is a client of the broker; this amends ADR-0045's "no app-facing
  route". The DSL still names no broker: an app states `Image { file: … }`.
- Out of scope: a worker for trusted kinds (they stay on the broker's pool), a remote backend
  (named and refused, RFC-0122 §6).

## Consequences

- **Positive**: a parser bug is worth one client's own picture and nothing more; the app never
  links a decoder; a crashed decode is a refused job, not a crashed app.
- **Negative**: a client's first picture pays a process start; a worker per client costs its
  resident pages while frozen; at most eight workers live, and a ninth client takes the slot
  of the one idle longest.
- **Churn**: init hands the broker an image (the hand-off list names a receiver), execd grants
  every app-host a route to the broker.

## Alternatives

See RFC-0122, "Alternatives considered".
