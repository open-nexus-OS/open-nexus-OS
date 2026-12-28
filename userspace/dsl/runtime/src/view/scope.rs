// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The host's scope around an emit: where the scene's memory comes from.

/// A scope the host wants held for the duration of EMISSION (TASK-0077C P2b).
///
/// The runtime does not know what this is for and must not: from here it is
/// "the host would like to be told when a scene is being built". The app-host
/// routes emission into a generation arena whose memory is recycled two frames
/// later (ADR-0065); the host test harness routes it into a POISONING arena to
/// prove nothing reads recycled memory; every other host and test uses nothing.
///
/// Set ONCE after mount, held by the one funnel every emitting entry point
/// reaches (`View::emit`). A scope argument threaded through six entry points
/// would be an alternate surface for a fact that never varies per call
/// (`principles.md` §5).
///
/// **The contract that makes it safe — and that the harness enforces:** while
/// the scope is held, emission touches NOTHING that outlives the frame. Store
/// mutations, focus revalidation and the live-instance sweep run after the
/// scope has ended, and every retained output (`deps`, `handlers`,
/// `animations`, the scene) is a FRESH value each frame — a buffer kept across
/// frames with `clear()` would be written in generation g+1 and reset
/// underneath its owner in g+2. And a frame that FAILS is abandoned, never
/// kept: its outputs are dropped, so the retained ones must stay readable.
pub trait FrameScope {
    /// Called before emission begins; the returned guard is completed when the
    /// frame is built and dropped unfinished when emission failed.
    fn enter(&self) -> FrameScopeGuard;
}

/// What a [`FrameScope`] hands back. [`FrameScopeGuard::complete`] ends the
/// scope with its frame KEPT; dropping it unfinished — emission failed and
/// returned early — ends it ABANDONED: the frame it built is discarded and the
/// last completed one stays the retained frame. A failed frame kept as if it
/// had completed let the next frame reset the scene still on screen (board
/// cycle 62: the chat's crash in the focus walk, TASK-0344).
pub struct FrameScopeGuard {
    on_exit: Option<fn(bool)>,
}

impl FrameScopeGuard {
    /// A guard that runs `on_exit(completed)` when emission ends.
    #[must_use]
    pub fn new(on_exit: fn(bool)) -> Self {
        Self { on_exit: Some(on_exit) }
    }

    /// A guard that does nothing.
    #[must_use]
    pub fn inert() -> Self {
        Self { on_exit: None }
    }

    /// The frame is built: the scope ends with it kept.
    pub fn complete(mut self) {
        if let Some(on_exit) = self.on_exit.take() {
            on_exit(true);
        }
    }
}

impl Drop for FrameScopeGuard {
    /// Dropped without [`FrameScopeGuard::complete`]: the frame failed.
    fn drop(&mut self) {
        if let Some(on_exit) = self.on_exit.take() {
            on_exit(false);
        }
    }
}
