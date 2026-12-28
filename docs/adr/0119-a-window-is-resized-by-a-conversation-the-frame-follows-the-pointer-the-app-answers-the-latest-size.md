<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0119: a window is resized by a conversation: the frame follows the pointer, the app answers the latest size

- Status: Proposed (TASK-0145B P2, 2026-12-28)
- Date: 2026-12-28
- Links:
  - Tasks: `tasks/TASK-0145B-ui-interaction-latency-budget.md`, TASK-0111 (the web view resizes the same way)
  - RFCs: RFC-0114 §1 and §3 (the surface and its ops), RFC-0117 (the content rect), RFC-0057 (a new width is arithmetic)
  - ADRs: ADR-0075 (the compositor never waits on a client), ADR-0092 (a surface is a buffer)
  - Decision source: `build/agents/arch-live-resize-2026-12-27.md` D3 to D6

## Context

While a window's edge is dragged, windowd spreads the app's last picture over the new frame. The
content is distorted until the button is released; only then does the app hear its size, and it
answers with a new surface: a new buffer, a new GPU binding, a new map. Asking for each size of a
drag that way would allocate thirty buffers a second.

## Decision

- **windowd asks, one size at a time, and the latest wins.** Per window one ask is under way. A size
  that comes meanwhile replaces the one that waits. An ask ends with the app's answer, whatever size
  it has. An app that never answers is asked once and holds nothing up.
- **The app answers in place when its buffer holds the size** (`OP_SURFACE_RESIZE`), else with a new
  surface. The geometry is staged; the surface's next accepted present commits it together with the
  layers sent after it. No frame shows a new size with old pixels.
- **A dragged window has room.** The first new surface during a drag gets a buffer as large as the
  work area allows. At release windowd asks once with `RECT_REMAKE` and the room is given back: the
  app makes a new surface even when the size is the one it has. Another size may overtake that ask. Only
  the window under the pointer ever has it.
- **Nothing is stretched.** The app's picture is drawn one to one at the frame's top left. Where the
  frame is larger, the window's own colour shows inside the window's own shape. gpud refuses an app's
  layer whose content and size differ. One thing still spreads: a patch of one colour of at most
  16 × 16 px that the layer declares as solid (a hover wash, a scrim; RFC-0109). It is no picture.
- **The class of a width applies during the drag.** A page crosses its borders when the pointer does.

## Consequences

- A window under the pointer costs one larger buffer (33 to 47 MiB of span; on the board pages are
  spent when touched). Every other window costs what it costs today.
- A glass window is solid while it is dragged: one change at the start, one at the end.
- Tile, maximize and restore use the same conversation, without the room.
- An app that draws its own surface (the web view) needs these two messages and nothing else.

## Alternatives

- **A new surface per size**: an allocation, a GPU binding and a map per step.
- **Room for every window from the start**: sixty windows would hold a gigabyte of span.
- **The frame waits for the app**: a slow app would make the pointer slow (ADR-0075).
- **Repeat the picture's last column**: three executors change, and below the base lie the store's
  rows.
