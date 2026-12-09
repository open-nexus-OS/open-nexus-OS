---
schema: 1
id: TASK-0099
title: "Media decode as stream jobs in per-client workers, video as a compositor layer"
status: draft
owner: ["@media"]
created: 2025-12-23
updated: 2026-12-08
subsystem: ui
tracks: [TRACK-NEXUSMEDIA-SDK]
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "UI renderer baseline"
    target: tasks/TASK-0054-ui-v1a-cpu-renderer-host-snapshots.md
  - label: "SVG pipeline (for APNG/GIF frame blit patterns)"
    target: tasks/TASK-0057-ui-v2b-text-shaping-svg-pipeline.md
---

## Context

UI v16 needs a QEMU-safe media stack without hardware decode. We start with pure-Rust decoders:

- audio: WAV (PCM) + Ogg Vorbis → PCM frames, resampled to a target spec,
- video (v1 scope): GIF/APNG/MJPEG → BGRA frames.

Mixer, sessions, and apps are separate tasks.

**Codec set and order (operator 2026-12-09, the full table and the architecture in TASK-0376
"The ask"):** Opus (decode + encode) → WebM demux → AV1 Main 8 bit → VP9, VP8 → WebP, GIF,
AVIF → 10 bit, film grain, fMP4 for MSE → encoders for calls (Opus, VP8 or AV1; the camera
feeds the encoder near zero-copy). Vorbis, FLAC and MP3 (patents expired) for files and older
web content. **Not now:** H.264 and AAC (patent pools — the operator decides later). Each
decoder runs in a per-client pinched worker (untrusted input), writes into a shared buffer that
becomes a compositor layer, sound into audiod. Real time on the board needs RVV vector code —
measurement M10 (the SoC's hardware decoder usable or not) sizes how much. The v1 list below (WAV, GIF/APNG, MJPEG) is the host-first start.

## Goal

Deliver:

1. `userspace/media/decoders` crate:
   - WAV reader (PCM)
   - Ogg Vorbis decoder (pure Rust)
   - resampler to target rate/channels (deterministic)
   - GIF/APNG frame iterator to BGRA
   - MJPEG multipart parser to per-frame JPEG decode (pure Rust)
   - pull-based API returning `MediaPacket::{Pcm, VideoFrame}`
2. Markers:
   - `decoder: wav/ogg/gif/apng/mjpeg on`
3. Host tests proving determinism:
   - fixture decode checksums and frame counts stable.

## Non-Goals

- Kernel changes.
- MP4/H264/AV1, and full video/audio sync.

## Constraints / invariants

- **Decode of a shown video holds a time right** (operator 2026-12-09, RFC-0120 / RFC-0122): the per-client
  stream job binds a reservation while its video is VISIBLE (frames due every vblank) and gives it back when
  hidden or frozen; decode of something not shown runs in the fair class. Gate: a local segmented stream keeps its
  frame rate under a CPU-hog load; the job's reservation released on hide.
- Deterministic decode and resample results for fixtures.
- Bounded decode:
  - cap max pixels for video frames,
  - cap max packet sizes,
  - cap total decoded bytes per test run.
- No `unwrap/expect`; no blanket `allow(dead_code)`.

## Stop conditions (Definition of Done)

### Proof (Host) — required

`tests/ui_v16a_host/`:

- WAV and Vorbis decode fixtures → PCM checksum stable; resampled length matches expected
- GIF/APNG/MJPEG fixtures → deterministic frame count; first/last frame checksums stable

## Touched paths (allowlist)

- `userspace/media/decoders/` (new)
- `tests/ui_v16a_host/`
- `docs/media/decoders.md` (new)

## Plan (small PRs)

1. implement WAV + Vorbis + resampler + tests
2. implement GIF/APNG/MJPEG + tests
3. docs + marker
