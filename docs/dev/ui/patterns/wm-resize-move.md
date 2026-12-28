<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Resize / Move

Resize/move patterns include:

- pointer resize handles,
- keyboard nudges,
- snap hints and accessibility.

## A window while it is resized (ADR-0119)

- The frame follows the pointer at once. The compositor asks the app for the frame's size, one
  size at a time; what the pointer did meanwhile is one ask, the latest size, after the answer.
- The app answers in the buffer it has (`OP_SURFACE_RESIZE`, then the layers and the present of
  that size) or with a new surface. A buffer made during a drag has room for every size the drag
  can reach; the room goes back when the edge is let go.
- The app's picture is never stretched. Until the app has answered, its last picture stands at the
  frame's top left, cut where the frame is smaller, on the window's own colour where it is larger.
  A glass window is solid from the begin of the drag to its end.
- A tile, a maximize, a restore and a mode switch ask the same way.
