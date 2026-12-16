<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0108: Entropy is a pipeline: sources, health tests, conditioner, generator; ready means seeded

- Status: Proposed (TASK-0194 P1, 2026-12-14)
- Date: 2026-12-14
- Links:
  - Tasks: `tasks/TASK-0194-networking-v1b-os-devnet-gated-real-connect.md` (P1)
  - Decision source: `build/agents/arch-mac-trng-pkg2-2026-12-14.md` §6 and F8
  - Measurement: `docs/board/measurements/2026-12-14-ethernet-entropy-clock/` (TRNG at 0xf0703800,
    alone in its page, 59 kB/s on the stock system)
  - Related: RFC-0106 (the class `soc.glue.rng`), RFC-0129 (TLS takes its entropy through a seam)

## Context

rngd is the system's entropy authority. On QEMU it reads virtio-rng; on the board it has had no
source at all: the device key and statefs encryption ran on an allow-list entry
(`config/fail-marker-allow-board.txt`). The SoC carries a true random number generator, and TLS
on the device (RFC-0129) needs entropy that deserves the name. What the system calls "entropy" has
never been defined: today it means "bytes rngd returned".

## Decision

1. **One pipeline for every source:** `source → health → conditioner → generator`. No byte leaves
   rngd that has not passed all four. A source is an in-process library of rngd (`trng-mmio`,
   `rng_virtio`), never a process: a hop would carry secret bytes and the same page grant.
2. **Source.** Non-blocking `request()` / `poll()`, one 32-bit word per read on the TRNG, and a
   claimed min-entropy per byte (TRNG: 4 bits until a raw-sample measurement says otherwise;
   virtio: 8). A word found latched at start is discarded; only requested words count. A seed
   written to the block (a clock value in the reference sequence) is not entropy and counts as none.
3. **Health on raw words** (SP 800-90B §4.4): repetition count and adaptive proportion, cutoffs
   computed from the claimed entropy at alpha 2^-20 in code (a const fn proven by a host test),
   not typed from a table. Startup: 1024 bytes through both tests before anything is used. A failure
   discards the block and restarts the startup test once; two in a row latch the source failed until
   reboot, named in one line without a byte of output.
4. **Conditioner:** SHA-256 over raw input holding at least 512 bits of claimed entropy per 256-bit
   output.
5. **Generator:** ChaCha20 with fast key erasure, keyed from the conditioner, reseeded by hashing the
   old key with fresh conditioned input whenever the next block has been gathered. The key is
   replaced before an output is returned. Crates already in the OS graph only.
6. **Ready means seeded.** `rngd: ready` is announced only after the startup test passed and the
   generator is seeded (no-fake-green). Requests never wait on the device; the device is stepped by a
   declared `Device` deadline until seeded, then only to gather a reseed block.
7. **No entropy byte in any log, error value or marker.**

## Consequences

- The board's three allow-list lines for the device key go away in the same change that proves
  `SELFTEST: rng entropy ok` and `device key persist ok` on the board.
- The virtio source joins the same pipeline; its own bounded read is not rewritten here.
- A 90B entropy estimate of the TRNG's raw output needs a raw-sample capture: its own measurement,
  later. Until then the claim stays at 4 bits per byte.

## Rejected

- A TRNG driver process: an extra hop with secret bytes, the same page.
- Passing raw TRNG words through (or "whitening" by XOR): no health test, no conditioner, no
  statement of what the output is worth.
- Announcing ready at start and blocking requests until seeded: ready must mean "can answer".
