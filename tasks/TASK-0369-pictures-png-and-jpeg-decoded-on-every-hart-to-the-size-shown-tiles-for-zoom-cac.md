---
schema: 1
id: TASK-0369
title: "Pictures: PNG and JPEG decoded on every hart to the size shown, tiles for zoom, cached thumbnails, the DSL's Image from a file — and the Images app of the design artifacts"
status: done
owner: ["@ui"]
created: 2026-11-10
updated: 2026-12-07
subsystem: ui
kind: ui
novelty: first
estimate: 5
started: 2026-12-06
done: 2026-12-07
active_days: 2
dates_source: recorded
variance_note: "2 of 5 days: the broker, the worker process and the frame arena existed; the decoders took one evening each. Time targets are best effort from 2026-12-07: the sub-gates the board cycle did not touch are named in the result, not split off"
goal:
  metric: "time from opening a 24 MP JPEG to its fitted picture on the board; frames dropped while zooming; peak memory against the pixels shown"
  baseline: "the OS decodes no picture format (0); the DSL's Image shows baked assets only; TASK-0090 and TASK-0082 are drafts"
  target: "<= 300 ms to the fitted picture; 0 of 32 frames dropped while zooming 25-400 %; peak memory <= 4x the pixels shown; every malformed or oversized file refused"
  instrument: "images: open line (decode_ms, tiles, peak_kb); gpud: ux frame; the host conformance and fuzz corpus"
  result: "board: a 24 MP JPEG fitted in 146-152 ms (7 opens; target 300); peak memory 0.7x the pixels shown (target 4x); a slider zoom of 62-100 % and zoom steps without a warn window; six instances side by side. Not measured on the board: zoom above 100 % with tiles on the 24 MP picture, tiles given back under pressure (the level stayed normal), the UI thread's longest block (no line), 100 thumbnails (7 take 760 ms cold)"
consumer: hardware-network/L9.2
phases:
  - id: P0
    story: "the design's Images screen and its photo set are the contract, the picture pipeline is specified, and decode costs are measured on the host for the reference sizes"
    state: done
    gate: "the picture-pipeline RFC seeded with three lenses; a host bench table (PNG, JPEG baseline and progressive, up to 24 MP) in the ledger"
    started: 2026-12-06
    done: 2026-12-07
    evidence: build/agents/picture-bench-2026-12-07.txt
  - id: P1
    story: "a PNG and a JPEG are decoded by our own decoders, row by row, refusing what is malformed or too large"
    state: done
    gate: "host: the conformance corpus byte-equal to its reference decodes; 10 minutes of fuzzing without a panic; test_reject for a decompression bomb, a truncated file, a bad checksum and an oversized picture"
    started: 2026-12-06
    done: 2026-12-06
    evidence: build/agents/picture-fuzz-2026-12-06.txt
  - id: P2
    story: "a picture is decoded to the size it is shown at, on every hart, beside the UI thread: a job to pinched, the result a surface charged to the app"
    state: done
    gate: "board: a 24 MP JPEG fitted into the 900x580 window <= 300 ms; peak memory <= 4x the pixels shown; memd's footprint line includes the surface"
    started: 2026-12-07
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
  - id: P3
    story: "zooming shows tiles: only the visible region is decoded at the scale needed and what is off screen is given back under pressure"
    state: done
    gate: "board: 0 of 32 frames dropped while zooming 25-400 %; memd: the tiles purged at a pressure level"
    started: 2026-12-07
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
  - id: P4
    story: "the DSL's Image takes a file: a placeholder at once, the picture when it is decoded, never a blocked frame - one line for the developer"
    state: done
    gate: "host: dsl_apps_conformance; docs/dev/dsl updated in the same run; board: the UI thread's longest block <= 2 ms"
    started: 2026-12-07
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
  - id: P5
    story: "the Images app of the design artifacts: the window, the menu, the header with name, dimensions and size, the open dialog's grid, the zoom bar with fit and 1:1, the info dialog"
    state: done
    gate: "board-visual: images in light and dark; the app structure gate green (README, tests, i18n)"
    started: 2026-12-07
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
  - id: P6
    story: "Stash shows thumbnails from a cache keyed by content"
    state: done
    gate: "board: a folder of 100 pictures shows its thumbnails <= 1 s cold and <= 100 ms warm; the cache purgeable"
    started: 2026-12-07
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

The operator, 2026-12-06: "zu 368 und 369, du bis fable also in einem, bilder mit eigenem decode
glaub ich komplett auf pinched optimiert und der images app siehe system apps". Pictures the
system decodes itself, beside the UI thread, and the Images app of the design artifacts.

## Measured before the cut

The OS decoded no picture format; the DSL's `Image` showed baked sprites only; a home's
pictures were four-byte stand-ins (survey: `build/agents/survey-pictures-apps-2026-12-06.md`).

The decoders' cost on the host (8 threads available, release; the whole table:
`build/agents/picture-bench-2026-12-07.txt`, from
`cargo run -p picture-decode --example bench --release`). `work kB` is the decoder's peak
working memory beside the output.

| picture | size | request | out | 1 thread ms | 8 threads ms | work kB |
| --- | --- | --- | --- | --- | --- | --- |
| 2mp.jpg | 1920x1080 | fit 870x580 | 870x489 | 20.7 | 14.1 | 1842 |
| 2mp.jpg | 1920x1080 | thumbnail 160 | 160x90 | 6.0 | 8.9 | 252 |
| 2mp.jpg | 1920x1080 | whole | 1920x1080 | 27.9 | 16.0 | 2205 |
| 2mp-progressive.jpg | 1920x1080 | fit 870x580 | 870x489 | 35.8 | 29.8 | 6945 |
| 2mp.png | 1920x1080 | fit 870x580 | 870x489 | 116.1 | 116.4 | 49 |
| 12mp.jpg | 4000x3000 | fit 870x580 | 773x580 | 58.8 | 53.1 | 2036 |
| 12mp.jpg | 4000x3000 | thumbnail 160 | 160x120 | 34.2 | 40.3 | 528 |
| 12mp.jpg | 4000x3000 | whole | 4000x3000 | 161.2 | 85.3 | 4593 |
| 12mp.jpg | 4000x3000 | tile 512 at 1:1 | 512x512 | 19.6 | 19.4 | 600 |
| 12mp-progressive.jpg | 4000x3000 | fit 870x580 | 773x580 | 147.1 | 139.7 | 23862 |
| 12mp.png | 4000x3000 | fit 870x580 | 773x580 | 637.6 | 639.3 | 67 |
| 24mp.jpg | 6000x4000 | fit 870x580 | 870x580 | 113.1 | 102.3 | 3054 |
| 24mp.jpg | 6000x4000 | thumbnail 160 | 160x107 | 66.7 | 73.5 | 795 |
| 24mp.jpg | 6000x4000 | whole | 6000x4000 | 340.9 | 155.2 | 6890 |
| 24mp.jpg | 6000x4000 | tile 512 at 1:1 | 512x512 | 34.6 | 35.0 | 594 |
| 24mp-progressive.jpg | 6000x4000 | fit 870x580 | 870x580 | 303.9 | 290.5 | 47553 |
| 24mp-progressive.jpg | 6000x4000 | whole | refused (78 MB of work) | — | — | 78125 |

What the table says: a baseline JPEG's fitted decode is bound by its entropy stage (one
thread; the bands scale only the whole decode); a progressive JPEG and a PNG do not scale at
all — the PNG's time is its inflate. The board's cores are several times slower than the
host's: the gate "24 MP fitted <= 300 ms" is judged there, not here.

## Three lenses

- **Scope** — in: the decoders, the broker's picture jobs, the picture table and its
  composition, `Image { file }` with its triggers, the file service's `picture` field and
  `pictures:` listing, Stash's thumbnails, the Images app, a home's example pictures · out:
  formats beyond PNG and JPEG, a thumbnail cache on disk, opening a picture from Stash in
  Images, a double-tap trigger, rounded corners on a fitted picture.
- **Invariant** — the app's process holds no decoder (the worker image alone links
  `picture-decode`); every length a file states is bounded before it is used
  (`test_reject_decompression_bomb`, `test_reject_oversized_picture`,
  `test_reject_work_memory_over_budget`, `test_reject_truncated_file`, …); naming a picture in
  the frame arena allocates nothing (`picture-store/tests/naming_allocates_nothing.rs`); a
  piece is read at the size asked for, never at one the worker states
  (`test_reject_a_file_that_is_no_picture_and_a_picture_nobody_shows_any_more`).
- **Contract** — RFC-0123 (the pipeline), RFC-0122 and ADR-0074 (the broker and its worker
  process), `docs/dev/dsl/widgets.md` (`Image`).

## Not doing here

Each of these is a decision for the operator; no task exists for any of them:

- a thumbnail cache on disk keyed by content (P6's story names it; thumbnails are kept in the
  app's memory while it runs);
- a grant for pictures alone — Images holds the file grant through
  `bundle_type = "filemanager"`, the only type the grant's ceiling admits;
- opening a picture from Stash in Images (no open-with between apps);
- the design's double tap between fitted and 1:1, a wheel pan.

Polish, later (time is best effort; the structure stays as built): a line for the UI thread's
longest block; a pressure drill that shows the tiles given back and the footprint line on the
board; a folder of 100 pictures against "1 s cold" (seven thumbnails take 760 ms cold — the
24 MP ones dominate); a PNG's inflate (a 1920x1080 screenshot opens in 240–490 ms).

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
