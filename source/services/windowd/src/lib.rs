// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `windowd` surface/layer/present/input authority for headless, visible, and v2a UI proofs.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests plus integration coverage in `ui_windowd_host`, `ui_v2a_host`, `launcher`, and `selftest-client`
//! ADR: docs/adr/0028-windowd-surface-present-and-visible-bootstrap-architecture.md

#![cfg_attr(all(nexus_env = "os", target_os = "none"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

// Dynamic Apps menu model (RFC-0065 — dropdown built from the bundlemgrd registry,
// not a hardcoded const). Host-tested + consumed by the os compositor.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
// Live registry fetch (RFC-0065): windowd → bundlemgrd OP_LIST_APPS over CAP_MOVE,
// parsed into `app_menu::AppMenu`. OS-only (IPC); the parser it feeds is host-tested.
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
// Session-authority client (TASK-0065B): windowd → sessiond GET_STATE/LOGIN over
// CAP_MOVE — the greeter/login relay. OS-only (IPC); codecs host-tested in nexus-abi.
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
mod session_client;
// Settings-registry client (TASK-0072 Phase 10): windowd → settingsd GET/SET of
// `ui.theme.mode` over CAP_MOVE — restores the persisted theme at boot + persists
// the toggle. OS-only (IPC); codecs host-tested in nexus-abi::settingsd.
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
mod settings_client;
// Pure window-composition decisions (which windows show + z-order) extracted from
// the runtime monolith so the black-screen-prone logic is host-tested (RFC-0066).
/// TASK-0068: the screen-capture machine — admission, freeze, thaw, bounds (pure, host-tested).
pub mod capture_gate;
/// RFC-0113 §5: the compositor caret's blink phase and placement (pure, host-tested).
pub mod caret_rule;
/// TASK-0346 P2: a press's click count — the double and the triple click (pure, host-tested).
pub mod click_count;
/// RFC-0086 sender-identity gates (own-window verbs + taskbar verbs) — pure,
/// host-tested (`test_reject_*` tables), like `window_scene`.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod control_gate;
/// Which ghost an owner's rejoin takes over, which ghosts a sweep closes (RFC-0112 Phase 3;
/// pure, host-tested).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod ghost_pick;
/// Frame-aligned input staging: motion coalesces, a button edge never does (pure, host-tested).
pub mod input_stage;
/// RFC-0113 / ADR-0090: the key-route gate — the key channel's sender, a key's target, the
/// input method's session and pushes (pure, host-tested from `tests/`).
pub mod key_gate;
/// Where the lanes pull a window by its edge.
#[cfg(test)]
mod lane_points_tests;
/// TASK-0074 D4: the app-modal routing gate (pure, host-tested from `tests/`).
pub mod modal_gate;
/// ADR-0119: what a frame draws of a window whose frame is ahead of its app (pure, host-tested).
pub mod resize_frame;
/// ADR-0119: the conversation about a window's size with its app (pure, host-tested).
pub mod resize_talk;
/// What the compositor states about each app window to the lifecycle authority (6d) — pure,
/// host-tested, built from `window_feed`'s slot facts.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod seen;
/// TASK-0067: which pointer positions belong to the shell above every window (pure).
pub mod shell_band;
/// Declarative window-presentation SSOT (intent ⟂ policy → compositing props) —
/// host-tested, like `window_scene`. windowd reads this instead of hardcoding
/// per-window-type behaviour (RFC-0065 / Umbau #17). Same cfg gate as
/// `window_scene` (it imports `WindowRole` from there): present in the OS build
/// and under `cargo test`, configured out of the plain host lib.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod surface_presentation;
/// RFC-0086 window-feed derivation (which windows the shell sees) — pure,
/// host-tested.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod window_feed;
/// RFC-0114 §7: the windows' keys on the wire — fresh per window, never a live one's (pure,
/// host-tested).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod window_keys;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod window_scene;
/// An app window's shape from the token set — radius, shadow, backdrop (RFC-0116; pure,
/// host-tested, drawn by the OS-only frame composite).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod window_shape;
/// RFC-0117: the app's window size under the window manager's rule (pure, host-tested).
pub mod window_size;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod window_state;
/// Pure drag-to-edge snap geometry (TASK-0070 Phase 3) — host-tested.
/// TASK-0066: window tiling geometry — zones, arrangements, the verb's codes (pure, host-tested).
pub mod zones;
// Per-app surface lifecycle model (RFC-0065 — own VMO per app, lazy load/free).
// Host-proven now; the gate widens to the OS build when the compositor runtime
// drives it from the abilitymgr launch handoff (TASK-0065 P4b).
#[cfg(test)]
mod app_surface;
// ADR-0042 client-surface bookkeeping (TASK-0080D R1) — host-tested state
// machine (create/seq/damage); the compositor runtime drives it on OS.
mod assets;
// The pointer's sprites in both Mocu variants, picked by the theme (TASK-0353 P8).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod atlas;
mod bitmap_font;
mod buffer;
mod cli;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod client_surface;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod cursor_assets;
// A surface's declared layers and their geometry (RFC-0109): pure, host-TESTED, consumed by the
// OS-only compositor runtime.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod layer_geometry;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod layer_quota;
// A declared layer windowd moves (RFC-0109 §motion layers, TASK-0354 P2): its motion at the
// shown time and who belongs to it — pure, host-TESTED.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod motion_geometry;
// A transform as the present carries it: a group scaled about one origin (TASK-0354 P3) — pure,
// host-TESTED.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod frame_transform;
// The loop's one-shot wake: the earliest deadline the screen changes by (caret blink, wait ring)
// — pure, host-TESTED.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod surface_regions;
// Where a surface is on the screen: the scene's and the damage's one place (TASK-0351 P18).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod surface_place;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod wake_clock;
// ADR-0075 (TASK-0339): the compositor never waits on a client — the bounded per-client
// outbox, pure and host-TESTED, consumed by the OS-only compositor runtime.
/// The desktop body as pieces where its base holds pixels (RFC-0121) — pure, host-TESTED.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod body_ink;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod client_outbox;
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
mod compositor;
/// The origin of a surface's change (RFC-0101 §8): which layer draws it — pure, host-TESTED.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod damage_origin;
/// The damage-rect model (TASK-0335): pure, host-TESTED, consumed by the OS-only compositor.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod damage_rects;
/// The display's timeline from gpud's timed acks (RFC-0110, TASK-0343): pure, host-TESTED,
/// consumed by the OS-only compositor.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod frame_clock;
/// One frame's timeline in windowd (RFC-0108 §hops, TASK-0373): pure, host-TESTED, fed and
/// printed by the OS-only compositor.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod hop_trace;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod presentation_state;
/// A surface's regions keep their layer key while they stay what they are (TASK-0351 P6).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod region_ids;
// RFC-0093 §5 (TASK-0324 P6-b): sequence-tracked present-ack window — pure, host-TESTED
// (its negative tests are the security invariant), consumed by the OS-only compositor runtime.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod present_acks;
/// Runtime text from the baked A8 glyph atlases (TASK-0070 Phase 6) — the
/// dynamic-text replacement for `bitmap_font` (which now only backs the legacy
/// scene-graph tile-text primitive).
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod text;
/// Runtime theme tokens + light/dark selector (TASK-0072 Phase 9).
mod theme;
// RFC-0067 P3: the desktop-scene adapter moved to `nexus-shell-desktop`
// (`desktop_scene`); windowd consumes it as a client.
mod display_backend;
mod error;
// RFC-0067 P5: the fixed-point AA SDF math lives in `nexus-sdf` (the one SDF
// math SSOT — float + fixed-point); the compositor now consumes it via
// `nexus-gfx`, so windowd no longer re-exports it.
mod frame;
mod geometry;
mod ids;
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod interaction;
mod markers;
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
mod render_assets;
#[cfg(any(test, target_os = "none"))]
mod resource_pool;
pub mod scene_graph;
mod server;
mod smoke;
// Consumed only by the `compositor` module (+ host unit tests), so it shares
// that gate: when windowd is pulled in as a plain library dependency (no
// `os-lite`, e.g. by inputd) the compositor is absent and this retained-scene
// registry would otherwise compile with everything unused.
#[cfg(any(test, all(feature = "os-lite", nexus_env = "os", target_os = "none")))]
mod systemui_shell;
mod telemetry;
pub mod ux_input;
mod visible_state;
// RFC-0067 P3: window-frame geometry moved to `nexus-widget-window` (`frame`);
// windowd consumes it as a client (re-exported in `compositor::shell_window`).

pub use assets::{proof_text_asset, ProofTextAsset};
pub use buffer::{PixelFormat, SurfaceBuffer, VmoHandle, VmoRights};
pub use cli::{execute, help};
pub use display_backend::{
    bootstrap_display_handoff, live_visible_state_handoff, DisplayFrameSource,
    DisplayPresentHandoff,
};
pub use error::{Result, WindowdError};
pub use frame::{Frame, Layer};
pub use geometry::Rect;
pub use ids::{
    CallerCtx, CallerId, CommitSeq, FenceId, FrameIndex, InputSeq, PresentSeq, SurfaceId,
    VmoHandleId,
};
pub use markers::{
    damage_rects_marker,
    focus_marker,
    marker_postflight_ready,
    present_marker,
    CLICK_LATENCY_OK_MARKER,
    // TASK-0059 markers
    COMPOSE_READY_MARKER,
    CURSOR_MOVE_VISIBLE_MARKER,
    CURSOR_SVG_LOADED_MARKER,
    DISPLAY_BOOTSTRAP_MARKER,
    DISPLAY_FIRST_SCANOUT_MARKER,
    DISPLAY_MODE_MARKER,
    EFFECTS_ON_MARKER,
    EFFECT_BLUR_OK_MARKER,
    FAIL_COMPOSE_EVIDENCE_MARKER,
    FAIL_PRESENT_STALL_MARKER,
    FOCUS_VISIBLE_MARKER,
    FULL_WINDOW_VISIBLE_MARKER,
    HOVER_VISIBLE_MARKER,
    ICON_TARGET_VISIBLE_MARKER,
    IDLE_FASTPATH_OK_MARKER,
    INPUT_ON_MARKER,
    INPUT_VISIBLE_ON_MARKER,
    INTERACTIVE_CLICK_TARGET_READY_MARKER,
    INTERACTIVE_FULL_MARKERS_MARKER,
    INTERACTIVE_KEYBOARD_TARGET_READY_MARKER,
    INTERACTIVE_SCENE_READY_MARKER,
    KEYBOARD_LATENCY_OK_MARKER,
    KEYBOARD_VISIBLE_MARKER,
    LAUNCHER_CLICK_OK_MARKER,
    LAUNCHER_CLICK_VISIBLE_OK_MARKER,
    LAUNCHER_MARKER,
    LAYOUT_ENGINE_ON_MARKER,
    LIVE_SCROLL_OK_MARKER,
    NO_DAMAGE_SKIP_OK_MARKER,
    POINTER_COALESCE_OK_MARKER,
    PRESENT_COALESCED_MARKER,
    PRESENT_FASTPATH_MARKER,
    PRESENT_QUEUED_MARKER,
    PRESENT_SCHEDULER_ON_MARKER,
    PRESENT_VISIBLE_MARKER,
    READY_MARKER,
    SCROLL_ON_MARKER,
    SELFTEST_DISPLAY_BOOTSTRAP_VISIBLE_MARKER,
    SELFTEST_LAUNCHER_PRESENT_MARKER,
    SELFTEST_RESIZE_MARKER,
    SELFTEST_UI_V2B_ASSETS_OK_MARKER,
    SELFTEST_UI_V2_INPUT_OK_MARKER,
    SELFTEST_UI_V2_PRESENT_OK_MARKER,
    SELFTEST_UI_V3_EFFECT_OK_MARKER,
    SELFTEST_UI_VISIBLE_INPUT_OK_MARKER,
    SELFTEST_UI_VISIBLE_PRESENT_MARKER,
    SELFTEST_UI_VISIBLE_WHEEL_OK_MARKER,
    SYSTEMUI_FIRST_FRAME_VISIBLE_MARKER,
    SYSTEMUI_MARKER,
    TEXT_TARGET_VISIBLE_MARKER,
    TEXT_WRAPPING_ON_MARKER,
    VISIBLE_BACKEND_MARKER,
    WALLPAPER_VISIBLE_MARKER,
    WHEEL_VISIBLE_MARKER,
};
pub use server::{
    BackBufferLease, InputDelivery, InputEventKind, InputStubStatus, PointerPosition, PresentAck,
    PresentFenceStatus, PresentFrameAck, ScheduledPresentAck, TouchInputPhase, UiProfile,
    WindowServer, WindowdConfig, VISIBLE_BOOTSTRAP_FORMAT, VISIBLE_BOOTSTRAP_HEIGHT,
    VISIBLE_BOOTSTRAP_HZ, VISIBLE_BOOTSTRAP_WIDTH, VISIBLE_CURSOR_BGRA, VISIBLE_FOCUS_BGRA,
    VISIBLE_HOVER_BGRA,
};
pub use smoke::{
    bootstrap_pixel_bgra, run_headless_ui_smoke, run_ui_v2a_smoke, run_visible_bootstrap_smoke,
    run_visible_input_smoke, run_visible_systemui_smoke, v2a_marker_postflight_ready,
    validate_visible_bootstrap_capability, visible_input_marker_postflight_ready,
    visible_marker_postflight_ready, visible_systemui_marker_postflight_ready, UiSmokeEvidence,
    UiV2aEvidence, UiVisibleInputEvidence, VisibleBootstrapEvidence, VisibleBootstrapMode,
    VisibleDisplayCapability, VisibleSystemUiEvidence, VISIBLE_INPUT_CLICK_BGRA,
    VISIBLE_INPUT_KEYBOARD_BGRA,
};
pub use telemetry::{WindowdDisplayTelemetry, WindowdDisplayTelemetryReport};
pub use visible_state::{
    compose_live_visible_frame, copy_live_visible_row, VISIBLE_INPUT_WHEEL_ACTIVE_BGRA,
    VISIBLE_INPUT_WHEEL_IDLE_BGRA,
};

#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
pub use compositor::service_main_loop;

#[cfg(not(all(nexus_env = "os", target_os = "none")))]
pub use cli::run;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_string_present() {
        assert!(execute(&["--help"])[0].contains("windowd"));
    }

    #[test]
    fn ready_marker_at_baseline_is_the_ladder_literal() {
        assert_eq!(markers::ready_marker(1280, 800), READY_MARKER);
        assert_eq!(markers::ready_marker(600, 800), "windowd: ready (w=600, h=800, hz=120)");
        assert_eq!(markers::display_mode_marker(1280, 800), DISPLAY_MODE_MARKER);
        assert_eq!(markers::display_mode_marker(600, 800), "display: mode 600x800 argb8888");
    }

    #[test]
    fn smoke_markers_require_real_present() {
        let lines = execute(&[]);
        assert_eq!(lines[0], READY_MARKER);
        assert!(lines.iter().any(|line| line == "windowd: present ok (seq=1 dmg=1)"));
        assert!(lines.contains(&String::from(SELFTEST_RESIZE_MARKER)));
    }

    #[test]
    fn marker_postflight_rejects_missing_present() {
        assert_eq!(marker_postflight_ready(None), Err(WindowdError::MarkerBeforePresentState));
    }

    #[test]
    fn visible_bootstrap_smoke_requires_present_before_marker() {
        let evidence = run_visible_bootstrap_smoke().expect("visible bootstrap smoke");
        assert!(evidence.ready);
        assert_eq!(evidence.mode.width, VISIBLE_BOOTSTRAP_WIDTH);
        assert_eq!(evidence.mode.height, VISIBLE_BOOTSTRAP_HEIGHT);
        assert_eq!(evidence.first_present.seq.raw(), 1);
        assert_eq!(evidence.seed_surface.width, 64);
        assert_eq!(evidence.seed_surface.height, 48);
        assert!(visible_marker_postflight_ready(Some(evidence)).is_ok());
        assert_eq!(
            visible_marker_postflight_ready(None),
            Err(WindowdError::MarkerBeforePresentState)
        );
    }

    #[test]
    fn visible_systemui_smoke_requires_present_before_marker() {
        let evidence = run_visible_systemui_smoke().expect("visible systemui smoke");
        assert!(evidence.ready);
        assert!(evidence.backend_visible);
        assert!(evidence.systemui_first_frame);
        assert_eq!(evidence.first_present.seq.raw(), 1);
        assert_eq!(evidence.frame_source.width, VISIBLE_BOOTSTRAP_WIDTH);
        assert_eq!(evidence.frame_source.height, VISIBLE_BOOTSTRAP_HEIGHT);
        assert!(visible_systemui_marker_postflight_ready(Some(evidence)).is_ok());
        assert_eq!(
            visible_systemui_marker_postflight_ready(None),
            Err(WindowdError::MarkerBeforePresentState)
        );
    }

    #[test]
    fn visible_bootstrap_rejects_invalid_mode_and_capability() {
        let mode = VisibleBootstrapMode::fixed().expect("fixed mode");
        // Visible modes ≤ the fixed layout are VALID (dynamic display info);
        // zero or above-layout dimensions are rejected.
        assert!(VisibleBootstrapMode { width: 1024, ..mode }.validate().is_ok());
        assert_eq!(
            VisibleBootstrapMode { width: 0, ..mode }.validate(),
            Err(WindowdError::InvalidDimensions)
        );
        assert_eq!(
            VisibleBootstrapMode { width: VISIBLE_BOOTSTRAP_WIDTH + 1, ..mode }.validate(),
            Err(WindowdError::InvalidDimensions)
        );
        assert_eq!(
            VisibleBootstrapMode { stride: mode.stride - 4, ..mode }.validate(),
            Err(WindowdError::InvalidStride)
        );
        assert_eq!(
            VisibleBootstrapMode { format: PixelFormat::Unsupported(1), ..mode }.validate(),
            Err(WindowdError::UnsupportedFormat)
        );
        assert_eq!(
            validate_visible_bootstrap_capability(
                mode,
                VisibleDisplayCapability {
                    byte_len: mode.byte_len().expect("mode bytes") - 1,
                    mapped: true,
                    writable: true,
                },
            ),
            Err(WindowdError::InvalidDisplayCapability)
        );
    }

    #[test]
    fn visible_input_smoke_requires_routed_visible_state() {
        let evidence = run_visible_input_smoke().expect("visible input smoke");
        assert!(evidence.input_visible_on);
        assert!(evidence.full_window_visible);
        assert!(evidence.cursor_move_visible);
        assert!(evidence.hover_visible);
        assert!(evidence.focus_visible);
        assert!(evidence.launcher_click_visible);
        assert!(evidence.keyboard_visible);
        assert_eq!(evidence.focused_surface.raw(), 1);
        assert!(visible_input_marker_postflight_ready(Some(evidence)).is_ok());
        assert_eq!(
            visible_input_marker_postflight_ready(None),
            Err(WindowdError::MarkerBeforePresentState)
        );
    }
}
