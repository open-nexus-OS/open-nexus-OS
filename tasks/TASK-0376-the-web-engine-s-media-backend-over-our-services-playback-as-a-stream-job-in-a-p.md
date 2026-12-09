---
schema: 1
id: TASK-0376
title: "The web engine's media backend over our services: playback as a stream job in a per-client worker and a compositor layer, capture from our camera and microphone, sound through the mixer"
status: draft
owner: ["@runtime"]
created: 2026-12-08
updated: 2026-12-09
subsystem: media
kind: service
novelty: first
estimate: 6
goal:
  metric: "media the engine plays and captures through our services; engine wakeups during playback"
  baseline: "the engine's media backends are a desktop multimedia framework, an OpenHarmony one and a dummy; none speaks to our services; no audio or camera service exists on the OS"
  target: "the engine's Backend trait implemented over our services: a local segmented VP9+Opus page plays with the video as a compositor layer, capture streams from our camera and microphone, WebAudio into the mixer; the engine not woken per video frame"
  instrument: "QEMU and board lanes with a local media page; A/V drift and engine wakeups during playback reported"
consumer: hardware-network/W4
phases:
  - id: P1
    story: "a page's video plays from a per-client worker as a compositor layer and its sound through the mixer, the engine is not woken per frame"
    state: planned
    gate: "host: backend reject tests (test_reject_stream_job_from_another_session); QEMU: a local segmented stream plays, A/V drift reported; board: the same, fps and engine wakeups reported; the stream job holds a time right while its video is VISIBLE and gives it back when hidden (RFC-0120, RFC-0122 class), the mixer's device period is met under a CPU-hog load (0 underruns reported)"
    note: "2026-12-09 operator: video decode holds a time right while shown; the audio mixer (audiod, TASK-0255) holds one sized to its device period — a missed period is an audible glitch. RFC-0126 records the mixer's."
  - id: P2
    story: "a page captures from our camera and microphone and its WebAudio plays through the mixer"
    state: planned
    gate: "QEMU: getUserMedia on the virtual camera and microphone shows a preview layer; WebAudio tone audible on the board (operator-acked)"
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

The operator (2026-12-08/09): even the large video and chat sites should work where they can,
very lean but powerful, ideal for pinched; the web engine covers the web frame, image, sound and
video come from us. The codec set for the webview and the browser (operator 2026-12-09):

| Area | Format | For | Licence |
|---|---|---|---|
| Video | AV1 Main 8/10 bit | the large video and chat sites, AVIF images | free |
| Video | VP9 profile 0 | the video sites' fallback, chat | free |
| Video | VP8 | WebRTC's mandatory codec (calls) | free |
| Audio | Opus | video, chat, WebRTC | free |
| Audio | Vorbis, FLAC | older web content, files | free |
| Audio | MP3 | widespread | patents expired |
| Container | WebM/Matroska, fMP4 | demux for the video element and MSE (streaming from script) | free |
| Image | JPEG, PNG | done (picture-decode, TASK-0368/0369) | own |
| Image | WebP, GIF, AVIF | web images; AVIF is a single AV1 frame | free |

**Calls need encoders, not only decoders:** Opus and at least VP8 or AV1, so that camera and
microphone are sent; the camera delivers near zero-copy into the encoder.

**Order** (operator's proposal): 1. Opus (decode and encode) · 2. WebM demux · 3. AV1 Main
8 bit · 4. VP9 and VP8 · 5. WebP, GIF and AVIF · 6. 10 bit, film grain and fMP4 for MSE ·
7. encoders for calls. **Bottleneck:** vector code (RVV) for real time on the board's SoC —
measurement M10 (is the SoC's hardware decoder usable?) shows how much of it we need.

**How it fits** (pinched-optimised): the engine does not decode; it hands a stream to this
backend and is not woken per frame. Decode runs as a stream job under pinched in a worker
process per client — foreign media data is untrusted, a decoder fault stays inside the worker.
Classes and cancellation: the visible video first, a hidden tab is stopped or frozen, a
cancelled job ends at its next chunk. Zero-copy: the decoder writes into a shared buffer that
becomes a compositor layer directly; sound goes into audiod's mixer. Time rights (RFC-0120): a
visible video and the mixer hold a reservation, background runs fair. One backend path: the
SoC's hardware decoder can later sit behind the same interface, the engine notices nothing.
Battery: no stream means zero wakeups; the audio device clocks itself, a video is coupled to
vblank.

## Measured before the cut

What the code and the system do today — numbers, log paths, the measurement folder. A plan
that names no measurement is a guess.

## Three lenses

- **Scope** — in: … · out: … (with where each "out" goes).
- **Invariant** — what must hold, and the `test_reject_*` that proves it.
- **Contract** — the RFC/ADR this implements or seeds.

## Not doing here

- **Patent-pool codecs (H.264, AAC):** not needed for now (operator 2026-12-09); the operator
  decides later. The interface leaves room for them as further workers, nothing depends on them.
- **DRM-protected content (EME):** not possible — it needs a provider's proprietary module.
  Ordinary videos of the large video sites carry no DRM.
- **The decoders themselves:** TASK-0099 (decode as stream jobs, in the order above); the mixer:
  TASK-0255 (audiod).

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
