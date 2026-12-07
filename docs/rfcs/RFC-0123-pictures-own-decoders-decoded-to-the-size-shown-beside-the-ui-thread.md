---
schema: 1
id: RFC-0123
title: "Pictures: own decoders, decoded to the size shown beside the UI thread, tiles for zoom, the DSL's Image from a file"
status: done
owners: ["@ui"]
created: 2026-12-06
updated: 2026-12-07
subsystem: ui
tasks: [TASK-0369, TASK-0368]
depends_on: [RFC-0122, RFC-0072, RFC-0114]
links:
  - label: "Compute beside the frame"
    target: docs/rfcs/RFC-0122-compute-beside-the-frame-two-tiers-job-classes-a-worker-process-per-client-completion-as-an-event.md
  - label: "ADR: the worker process"
    target: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0123: Pictures: own decoders, decoded to the size shown beside the UI thread, tiles for zoom, the DSL's Image from a file

## Why

The OS decodes no picture format: the DSL's `Image` shows sprites baked at build time, the
wallpaper is decoded by the build host. A photo is 24 megapixels in a 5 MB file; the window that
shows it holds half a megapixel. Decoding all of it (96 MB of pixels) to show a fiftieth is the
mistake this contract excludes, together with the other two: decoding on the thread that paints,
and parsing a stranger's file in a process that holds the user's files.

## Scope

- **Owns:** the decoder library's contract (formats, limits, the output, what is refused); the
  picture job kinds of the broker; how the runtime shows a picture (placeholder, fitted picture,
  tiles) and what it keeps; the DSL's `Image { file }`; the thumbnail cache's key.
- **Does not own:** the broker (RFC-0122); surfaces and their accounting (RFC-0114); the file
  service (RFC-0072); colour management (out: pictures are shown as sRGB; an embedded profile
  is ignored and said so in `docs/dev/dsl/widgets.md`).

## Contract (normative)

### 1. The decoder library (`picture-decode`)

`no_std`, no `unsafe`, no dependency beside `alloc`. Formats: PNG (every colour type and bit
depth of the standard, interlaced or not, `tRNS`) and JPEG (baseline and progressive Huffman,
8-bit, one component or three, the usual samplings, restart intervals; EXIF orientation is
read and applied). Not decoded and refused by name: arithmetic-coded, lossless and 12-bit
JPEG, four components, a sampling factor of 3 or beyond 4, more than 128 scans, animated PNG
beyond its first frame.

A decode is stated once and run in steps:

- `probe(bytes, limits) -> Info` reads the headers only: format, width and height as shown,
  alpha, orientation, whether the file decodes in several passes.
- `Decode::new(bytes, want, limits)` — `want` names the **size the whole picture is brought
  to** and the **window** of that scaled picture to write: `Want::fit(w, h)` (the largest size
  inside the box that keeps the picture's shape), `Want::exact(w, h)`, `Want::tile(w, h,
  window)`. Windows of one size are cut from one scaled picture, so tiles meet without a seam.
  The decoder picks the coarsest native scale that still covers the size (JPEG: the inverse
  transform at 1/8, 1/4, 1/2 or 1/1 of the block; PNG: 1/1) and resamples to it exactly (area
  average). A picture is never enlarged: a size beyond the picture's own is the picture's own.
- `step(out, stride, bands)` decodes one **chunk** into the caller's buffer and returns how
  far it is. A caller stops between steps to cancel. A chunk is 16 rows of JPEG blocks (one
  pass of a progressive file: 64 rows of its scan) or 64 PNG rows. `bands` spreads a chunk's
  rows over the caller's threads; the result does not depend on the cut.
- The output is `BGRA8888`, alpha premultiplied, rows top down in display orientation — the
  surface format, so the runtime copies nothing but rows.

Limits are the caller's and are checked before anything is allocated: `max_dim` (default 32 768
a side), `max_pixels` (default 128 MP) and `max_work_bytes` (the decoder's own memory, default
64 MiB). A picture beyond a limit is `TooLarge`; nothing is decoded partly. A PNG's inflated
stream may not exceed what its header's dimensions need: the first byte too many refuses the
file, so no ratio is configured.

Fidelity: a JPEG decode at full size and at each native scale (1/2, 1/4, 1/8) is byte-equal to
the reference decoder's integer transform (the conformance corpus pins every one; a reduced
sample is the mean of the full transform's samples, and a component stored at half rate is
transformed at twice the size instead of upsampled, as the reference does); a PNG decode is
byte-equal by definition; a resampled size is the area average of the native scale's pixels
within one level. A file of several scans must end with its end marker — one cut between two
scans is refused, not shown half refined.

### 2. Memory

The decoder's working set is its tables, one batch of coefficients and the rows its resampler
holds — independent of the picture's height. Exceptions are stated by their cost: a progressive
JPEG keeps the coefficients its scale needs for the whole picture (1/64 of them at 1/8, all at
1/1), an interlaced PNG keeps the picture. Both count against `max_work_bytes` and are refused
beyond it — the caller then asks for a coarser scale or shows that the picture cannot be opened.
Measured: a 24 MP baseline photo fitted into 870 × 580 holds 3 MB, decoded whole 7 MB; the same
photo stored progressive needs 77 MB at 1/1 and is refused there under the default limit (the
runtime shows its half-scale decode magnified).

### 3. The broker's picture jobs (untrusted, RFC-0122 §5)

The file's bytes are a **source** the client registers once (RFC-0122 §2: sealed by the
broker, mapped read-only by the worker); a job names it. The job's own object carries the
32-byte header and, from byte 4096, the pixels.

| kind | params | answer |
| --- | --- | --- |
| `PICTURE_PROBE` | `source` | header: `a, b` = width, height as shown; `c` = flags (format, alpha, progressive, orientation) |
| `PICTURE_DECODE` | `source, width, height, flags (exact, window), window x y w h` | pixels at byte 4096, `stride = 4·w`; header: `a, b` = the output's width, height; `c` = the picture's own width and height; `d` = the decoder's peak memory in KiB |

A refused picture is `STATUS_BAD_INPUT` with the reason in `a`: not a picture, malformed, too
large, unsupported, a request the picture cannot serve, an object too small for the pixels.
The decoder's own words stay in the worker.

The worker runs the decoder's steps: the entropy stage on the calling thread, the inverse
transform, upsampling, colour conversion and resampling of each batch in row bands on every
hart of the worker's set (the workpool, tier one inside the worker). It reads the job's
`cancel` word between two steps. A decode's result is the same bytes on one thread and on
eight. (Cutting the entropy stage at restart intervals to run it in parallel is not built:
it helps only files that carry them.)

### 4. How the runtime shows a picture

A picture node has a file and a box. The DSL's builder only NAMES the file to the app's picture
table (`picture-store`): a number for the path, in a table of fixed places (1024 pictures, paths
of at most 255 bytes) that allocates nothing — the builder runs inside the frame arena
(ADR-0065), so a table that grew there would be overwritten two frames later
(`picture-store/tests/naming_allocates_nothing.rs`). The box carries that number, its fit and
its zoom; the painter composes whatever pieces the table holds for it and the box's ground where
it holds none.

The runtime (app-host, `probe/pictures`) looks at the laid-out boxes at the start of a frame it
presents anyway, and only at those on the screen or within one screen of it. For each picture
(`picture_flow`, host-tested):

1. **Load.** The file service reads the file into a memory object and answers on the app's jobs
   endpoint (`OP_LOAD`: tag, status, length, the object moved — at most 64 MiB; the app's own
   file grant, an app without it is refused). At most two loads are out at a time.
2. **Source.** The object moves on to the broker as the picture's source (RFC-0122 §2: sealed by
   the broker, mapped read-only by the worker); the app keeps nothing of the file. At most eight
   sources are held; the source of a picture no layout shows is dropped, and under that bound
   the smallest picture already complete gives its source back first.
3. **Probe.** Always first: its answer is the picture's own size and whether it has alpha — the
   table's facts, and the page's `Load`.
4. **Decode.** `PICTURE_DECODE` to the size the box shows, exact: the whole picture while that
   is at most 3 megapixels, class `VISIBLE` (`NEAR` one screen away, `BACKGROUND` for a `cover`
   box — a thumbnail); beyond it a base of the whole picture plus **tiles** of 512 × 512 device
   pixels over the box's window, and the ring of tiles around it at `NEAR`. Each ask is its own
   job and its own object, created by the app (page-rounded, the pixels from byte 4096) and
   mapped by the app when the event arrives. At most eight jobs are out.
5. **Change.** A box whose size keeps changing (a window being resized, a zoom slider) shows the
   pieces it has, scaled, and is decoded anew once it has rested for 120 ms; the job a newer ask
   replaced is cancelled. A pan (a drag on a picture larger than its box that no handler takes)
   asks for its window at once and cancels the tiles it left.
6. **Give back.** Pieces are the app's memory, counted in its footprint: 96 MiB per app, the
   longest-unseen pictures first (`Table::trim` — a picture a layout still names loses its pieces
   and is decoded again when shown, older ones leave the table). At a memory level above normal
   the tiles go and everything not shown is given back (`images: purge (level= freed_kb=)`).

Nothing the worker says is believed beyond its status: a piece has the size that was asked for
(the header's width and height must equal it) and is read inside the object the app made.

The broker's events and the file service's answers arrive on one endpoint of the app's own
(`app_child::JOBS`), a member of its wait set: the UI thread never waits for a picture and never
parses one. Its work per picture is the composition of the visible rows.

Every instance of an app has its own session (numbered by its process id, RFC-0122 §2) and
with it its own worker process and its own sources. A session the broker ended to make room
(event `CLOSE`) leaves what is shown on the screen; the next piece asked for opens a session
again and hands the picture's file again (`Flow::gave_way`).

**Bound today.** A session is opened once per app process; a request sent before `OPEN` is
dropped by the broker without an answer, so an app that was running when the broker was
restarted hears nothing for its later pictures until it is started again (the broker's restart
is `init`'s, RFC-0122 §7 — no signal reaches the app, which keeps its own send right).

### 5. The DSL

```nx
Image { file: $state.path }                       // a picture from a file, fitted into its box
Image { file: $state.path, fit: "cover" }         // or cropped to fill it (a thumbnail)
Image { file: $state.path, zoom: $state.zoom }    // percent of the fitted size: 100 = fitted
Image { source: f.icon, file: f.picture, fit: "cover", size: 48 }   // a file row's icon
Image { source: "mime:image", size: 28 }          // unchanged: a baked sprite
```

`file` wins over `source`; an empty `file` beside a `source` shows the baked one (a file row
shows a picture's thumbnail and every other file's type icon with one node). `zoom` is an `Int`
in percent of the fitted size (0 or 100 fitted, at most 6400); the zoom at which one pixel of the
picture is one of the screen is `device.pictureActual`. The modifiers size the box (`size` pins
a square); `.bg` is the placeholder's ground, `.rounded` cuts the picture.

The host fires three triggers BY NAME on the image's node: `Load` (the picture's size is
known), `Change` (its 1:1 zoom moved — the box changed size) and `Error` (the file is refused).
A reducer bound to them reads `device.pictureWidth`, `device.pictureHeight` and
`device.pictureActual` at dispatch time. Nothing else about decoding is visible to an app
(`docs/dev/dsl/widgets.md`, `Image`).

The file service's listing gives each entry a `picture` field — the entry's path when its name
is a PNG or JPEG, `""` otherwise — and the aggregate `svc.files.list("pictures:")` (the home's
pictures: its root, its folders and the folders inside those, at most 16 folders and 64
pictures, the bin left out).

### 6. Thumbnails

A thumbnail is an `Image { file, fit: "cover" }` at its box's size: the same pipeline at class
`BACKGROUND`, so a folder's thumbnails never delay a picture the user opened. They are kept in
the app's picture table while a layout names them and trimmed with it — warm while the app
runs. A cache on disk keyed by the file's content is not built: nothing measured asks for it
yet (a thumbnail of a 24 MP JPEG decodes at 1/8 scale).

Stash's rows and tiles and the Images app's picker show them.

### 7. The Images app, the home's pictures, the lines

`userspace/apps/images/` is the design artifacts' Images window on the window kit: the picture
fitted or zoomed (25–400 % by slider and steps, fit, 1:1 following the window), its facts in
the properties pane, the open dialog over `svc.files.list("pictures:")`. It links no decoder and
holds the file grant only (`bundle_type = "filemanager"`, the ceiling `FILES` is gated to).

A home holds four example pictures (`nxfsd/src/seed/`, drawn by `tools/make-home-pictures.py`:
three landscapes up to 24 MP and a PNG with a transparent ground); a home made before them
receives them once (`/.home-layout`), and pictures a user removed are not brought back.

app-host's lines carry counts, times and sizes — never a name or a path:

- `images: open (ms= decode_ms= queue_ms= tiles=0 peak_kb= shown=WxH of=WxH cold=)` — a whole
  picture of at least 256 × 256 px arrived: from the ask to the mapped pixels, the worker's part,
  the time in the broker's queue, the decoder's peak memory, the size shown and the picture's
  own. `cold=1`: the file was read for it and the time counts from that ask; `cold=0`: the
  broker held the file already (a thumbnail came first, or the size changed) and the time
  counts from the newest ask for the whole picture;
- `images: pieces (n= ms= decode_ms= store_kb=)` — thumbnails or tiles, once nothing is out;
- `images: purge (level= freed_kb=)` — memory given back at a pressure level.

## Invariants

- Every length a file states is bounded before it is used; no allocation is sized by a file's
  own claim beyond `limits` — `test_reject_decompression_bomb`, `test_reject_oversized_picture`,
  `test_reject_work_memory_over_budget`, `test_reject_too_many_scans`.
- A truncated or inconsistent file is refused whole — `test_reject_truncated_file`,
  `test_reject_bad_checksum`, `test_reject_bad_huffman_table`, `test_reject_scan_out_of_order`.
- No input makes the decoder panic, loop without progress or read out of bounds: the fuzz run
  (mutations of the corpus with overflow checks on: 12.8 million inputs in ten minutes, no
  panic, the slowest 27 ms).
- A decode is deterministic: one thread or many, one step size or another, the same bytes.
- The app's process holds no decoder: `picture-decode` is linked by the worker image only
  (a dependency gate over the OS graph).

## Failure model

| condition | the user sees | the page hears |
| --- | --- | --- |
| not a picture, malformed, truncated, beyond a limit, unsupported | the box's ground | `Error` (the reason is the table's, `picture_reason`) |
| the file cannot be read, or the app holds no file grant | the box's ground | `Error` |
| the broker busy, or the job cancelled by a newer ask | the pieces it has | nothing — the ask is made again when a job of the app's own ends |
| the worker lost while a picture already shows | the pieces it has | nothing |
| the worker lost before the picture showed | the box's ground | `Error` |
| no broker for this app, or the session refused | the box's ground | `Error` for every picture that waited; `apphost: FAIL pictures (…)` |

## Security

The decoders run in the worker process only (ADR-0074). The file service bounds the file's size
before it reads it (`LOAD_MAX_BYTES = 64 MiB`); the runtime made the object the pixels are
written into and reads a piece at the size it asked for, never at one the worker states. A
worker's output is pixels — it can be wrong, it cannot be code. The proof on the device
(`SELFTEST: picture decode ok`, `picture reject ok`) decodes two pinned pictures in a worker
process and compares their digests with the same decoder's on the host; a text file, a cut PNG,
a window beyond the edges, an object with no room and an unknown source are each refused by
name while the worker lives on.

## Proof

```bash
cargo test -p picture-decode                 # conformance (byte-equal), the rejects, determinism
cargo run -p picture-decode --example fuzz --release -- --minutes 10
cargo run -p picture-decode --example bench --release   # the cost table of the reference sizes
cargo test -p picture-store                  # the table: naming allocates nothing, trim, compose
cargo test -p app-host picture_flow          # the order of asks, the bounds, the rejects
cargo test -p nexus-dsl-runtime --test image_file
cargo test -p dsl_apps_conformance --test images --test stash
just test-os headless                        # SELFTEST: picture decode ok / picture reject ok
just ci-os-usb-visible                       # Images launched: `images: pieces (n=` (thumbnails)
```

Board: a 24 MP JPEG fitted into the 900 × 580 window in at most 300 ms; no frame of 32 dropped
while zooming 25–400 %; peak memory at most four times the pixels shown; the UI thread's longest
block at most 2 ms.

## Alternatives considered

- **A third-party decoder.** The OS graph admits no crate whose every line we do not own
  (RFC-0009's spirit), the decoders would bring their allocators' and SIMD paths' `unsafe`, and
  none decodes a region to a target size in bounded memory. Rejected.
- **Decode whole, scale on the GPU.** 96 MB of pixels for a 24 MP photo on a board with shared
  memory; the transform at 1/8 costs a sixtieth of the arithmetic. Rejected.
- **A mip pyramid kept per picture.** Fast zoom, a third more memory, and a 24 MP level 0 nobody
  looks at. Tiles decode what is seen.
