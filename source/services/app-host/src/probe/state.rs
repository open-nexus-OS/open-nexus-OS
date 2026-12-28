// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the mounted-app STATE — `DslApp`, the owned aggregate the event
//! loop re-layouts/re-renders after taps. Split out of `main.rs` (TASK-0307
//! structure ratchet): this file holds the data contract; behavior lives in
//! the sibling probe modules (`boot` mount/remount, `interaction`, `clock`,
//! `presentation`, `scroll`, `paint`, `anim`).
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: exercised by every probe-module path + the QEMU ladder.

use super::anim;
use crate::effect_host;

/// The mounted DSL app: interpreter view + current layout + text runs.
/// Owned state so the event loop can re-layout/re-render after taps.
pub(super) struct DslApp {
    pub(super) view: nexus_dsl_runtime::View<'static>,
    pub(super) symbols: alloc::vec::Vec<alloc::string::String>,
    pub(super) keys: alloc::vec::Vec<u32>,
    pub(super) layout: nexus_layout::LayoutResult,
    /// The pre-order text runs the painter indexes by. The REQUESTED weight
    /// rides along because `FontSize` cannot give it back — a Light request at
    /// 36px already resolved to the SemiBold rung, so re-resolving a
    /// `.textFit` size from the FontSize alone would silently change weight.
    pub(super) texts: alloc::vec::Vec<crate::layout_diff::TextRun>,
    /// The scene's texts, each walked by the pen once: a new width costs arithmetic (RFC-0057).
    /// DURABLE — it is synced before a layout generation opens and only read inside one.
    pub(super) prepared: nexus_text_baked::PreparedTexts,
    /// The width the last layout had, and how many lines `report_texts` may still print.
    pub(super) texts_told: (u32, u8),
    /// The service seam: `svc.*` effects (tap handlers AND the root
    /// initial-load effects) call through this over the provisioned slots.
    pub(super) host: effect_host::AppEffectHost,
    /// Base (page background) alpha: OPAQUE for a desktop/fullscreen
    /// surface (it IS the base layer — the shell/greeter owns every
    /// pixel; a translucent base let the wallpaper — or its solid-blue
    /// fallback — bleed through), frosted-translucent for floating
    /// windows (the glass material over the blurred backdrop).
    pub(super) base_alpha: u8,
    /// Surface dimensions (the WM-composed content rect, or the probe
    /// default). Layout width + render bounds derive from these — a
    /// full-screen shell lays out at the display size, a windowed app at its
    /// own size.
    pub(super) w: u32,
    pub(super) h: u32,
    /// Active theme mode (`THEME_*`, pushed by windowd). Selects the token
    /// set for every render so the app matches the compositor.
    pub(super) theme_mode: u8,
    /// Active shell profile (`PROFILE_*`, pushed by windowd). The device
    /// env every mount/interaction passes to the runtime.
    pub(super) shell_profile: u8,
    /// The `node_id` of the interactive box under the pointer (windowd MOVE events →
    /// `hover()`): its wash is a layer the compositor draws (RFC-0109) — a hover re-runs no
    /// layout and paints nothing.
    pub(super) hovered: Option<usize>,
    /// The pointer's last position over the surface (MOVE, DRAG, TAP): where a wheel notch
    /// goes, and what a scrolled layer hovers under a still pointer.
    pub(super) pointer: Option<(i32, i32)>,
    /// Whether the pointer sits over a text field (the I-beam), whether the held press moves
    /// something — a picture inside its box, a slider's thumb (the closed hand) — and the
    /// cursor hint windowd was last told (`cursor_hint_sync` sends it only on a change).
    pub(super) hover_text: bool,
    pub(super) grab: bool,
    pub(super) hint_sent: u8,
    /// Reused render row buffer (width×4): no allocation per render (when the
    /// heap never freed, a per-render `vec!` leaked ~5KB per hover repaint until
    /// it page-faulted: the "nothing clickable after mousing around" crash).
    /// One allocation at mount, resized on WM resize.
    pub(super) row_scratch: alloc::vec::Vec<u8>,
    /// The page's scroll layers (RFC-0109, `probe/scroll.rs`): every top-level `.scroll(...)`
    /// container, its offset, its physics and its band.
    pub(super) scroll_layers:
        [Option<super::scroll::ScrollLayer>; super::scroll::MAX_SCROLL_LAYERS],
    /// The top-level scroll containers past the bound: no layer — their content paints in the
    /// base at identity, clipped to the viewport (where the hit-test finds it too).
    pub(super) flat_views: alloc::vec::Vec<nexus_scene_raster::ScrollView>,
    /// Reused per pass: the views the base paints scroll content through (`probe/paint.rs`).
    pub(super) view_scratch: alloc::vec::Vec<nexus_scene_raster::ScrollView>,
    /// The surface's rows (base + store) — its VMO and the atlas region windowd keeps.
    pub(super) store_rows: u32,
    /// The store's used width the surface was created with (RFC-0109: windowd's store region).
    pub(super) store_w: u16,
    /// windowd placed no store at the last create (`NO_STORE`): every scroll layer is flat.
    pub(super) store_refused: bool,
    /// The wash patches' place in the store (`probe/band.rs`).
    pub(super) patch: (u16, u16),
    /// The theme's hover and press layer colours on the patches (`crate::interaction_layer`).
    pub(super) palette: crate::interaction_layer::Palette,
    /// The hover and press layers shown or fading — washes the compositor draws (RFC-0116).
    pub(super) layers: crate::interaction_layer::Layers,
    /// The press held down (windowd's TAP until its RELEASE): what it dipped, what it washes.
    pub(super) press: Option<super::anim::HeldPress>,
    /// The structure changed since the last `OP_SURFACE_TREE` (regions, layers, bands).
    pub(super) tree_dirty: bool,
    /// The structure last sent — what windowd checks a motion against (`probe/band.rs`).
    pub(super) sent_tree: nexus_display_proto::surface_layers::SurfaceTree,
    /// Where the base holds pixels (RFC-0121, `probe/base_ink.rs`): sent with the structure.
    pub(super) ink: crate::ink::Ink,
    /// A relayout ran since the ink was computed.
    pub(super) ink_stale: bool,
    /// A base box was moving when the ink was computed (it is the whole base then).
    pub(super) ink_moving: bool,
    /// The motion changed since the last `OP_SURFACE_MOTION` (an offset, the wash).
    pub(super) motion_dirty: bool,
    /// The store's latest plan since the surface was made (TASK-0354 P8): the surface is made
    /// again only when THAT plan does not fit — derived from the last plan, never latched by a
    /// transient one on the way to it.
    pub(super) store_wanted: Option<super::band::StorePlan>,
    /// Where the store's bands and motion layers live: stable places (TASK-0354 P9).
    pub(super) store_alloc: crate::store_alloc::StoreAlloc,
    /// The base's height when the surface was made: at that height a re-create never asks for
    /// fewer rows or a narrower store than it holds.
    pub(super) created_h: u32,
    /// The create refused a reserved store (`QUOTA`): later creates ask for the plan alone.
    pub(super) reserve_refused: bool,
    /// What a paint pass's rows read beside the picked boxes (`probe/paint.rs`).
    pub(super) pass_ctx: super::paint::PassCtx,
    /// The DSL animation subsystem (`.animate`/`.transition`/`.effect`):
    /// the `AnimationDriver` physics + per-node paint transforms, ticked on
    /// the compositor frame pulse. Host owns the clock (the DSL stays pure);
    /// see `probe/anim.rs`.
    pub(super) anim: anim::AnimState,
    /// RFC-0077 locale packs from the payload container: (tag, catalog).
    pub(super) catalogs: alloc::vec::Vec<(alloc::string::String, nexus_dsl_runtime::Catalog)>,
    /// Index into `catalogs` of the ACTIVE locale (None = baked default).
    pub(super) active_catalog: Option<usize>,
    /// One-shot guard for the text-run dump (see `paint::dump_text_runs_once`).
    pub(super) text_dump_pending: bool,
    /// The last region-pushed locale tag (e.g. `de-DE`).
    pub(super) locale_tag: alloc::string::String,
    /// The active keymap layout tag (`us`/`de`/… — `device.keymap`).
    pub(super) keymap: alloc::string::String,
    /// Clock state (RFC-0076, `probe/clock.rs`): tz, format, next wait.
    pub(super) clock_tz: alloc::string::String,
    pub(super) clock_hour24: bool,
    /// Absolute monotonic deadline of the next clock tick (0 = tick as soon as possible).
    pub(super) clock_deadline_ns: u64,
    /// The date and the locale the calendar's months were last dispatched for
    /// (`probe/calendar.rs`): a tick that changed neither dispatches nothing.
    pub(super) cal_shown: Option<(i32, u8, u8)>,
    pub(super) cal_locale: alloc::string::String,
    /// The modal depth last mirrored to windowd (`CONTROL_WIN_MODAL` on the 0↔n edge) and
    /// named in the `apphost: modal open` marker (TASK-0074, `probe/overlay.rs`).
    pub(super) modal_depth_sent: usize,
    /// The topmost modal last synced, by identity (node path, store instance): a modal that
    /// closed and another that opened between two paints keep the depth — the identity tells.
    pub(super) modal_top_sent: Option<(alloc::vec::Vec<u32>, u64)>,
    /// The transient overlay whose `.dismissAfter` is armed: (its node path, the absolute
    /// monotonic deadline). Re-armed only when a DIFFERENT transient layer appears.
    pub(super) transient_armed: Option<(alloc::vec::Vec<u32>, u64)>,
    /// Reused per-picked-box animation index (parallel to `vis_pick`;
    /// -1 = none) — resolved ONCE per repaint so the painter never scans
    /// the anims slice per box per row (the hover slowdown).
    pub(super) vis_anim: alloc::vec::Vec<i16>,
    /// Reused visibility index (box indices intersecting the repaint
    /// span) — per-row paint cost follows what is ON SCREEN, not the
    /// page's total box count (the 1000-message transcript contract).
    pub(super) vis_pick: alloc::vec::Vec<u32>,
    /// Reused (box index, texts index) pairs for the span's text runs.
    pub(super) vis_text: alloc::vec::Vec<(u32, u32)>,
    /// What the next present paints of the base (TASK-0354 P8, `probe/damage.rs`): rectangles
    /// in LAYOUT pixels, added by whoever changes a pixel — the layout diff, an animated node,
    /// a motion layer that went, a field's selection — and taken by the event loop alone.
    pub(super) pending: crate::band_math::Pending,
    /// The bounded relayouts so far: a dispatch that reports a change and ran none named no
    /// rectangle (`Self::dispatched`).
    pub(super) diffs: u32,
    /// The first input since the last answer that asked for work (RFC-0108 §hops,
    /// `probe/band.rs`), and the input chain's hop in the app: received → answered.
    pub(super) input_rx_ns: Option<u64>,
    pub(super) hop_input: nexus_ux_budgets::Hop,
    /// One frame's timeline (RFC-0108 §hops, TASK-0373, `probe/hop_trace.rs`): its ring on the
    /// heap, allocated once at the mount.
    pub(super) hops: alloc::boxed::Box<crate::hop_record::AppHops>,
    /// The hovers that changed the hovered control in this window, and how many of them asked
    /// for a raster (`probe/drag.rs`, `apphost: hops hover`): a hover is motion, so 0.
    pub(super) hover_window: (u32, u32),
    /// The motion chain's hop in the app (RFC-0108 §hops, TASK-0354 P1): a pulse that found
    /// motion live → its present, and the wake-ups of the episode.
    pub(super) motion_hops: nexus_ux_budgets::chains::MotionHops,
    /// Whether the staged pass ran (`paint/split.rs`, `apphost: raster split`): once a process.
    pub(super) split_done: bool,
    /// The focused field's input session (RFC-0113 §6): counts and key → present latencies,
    /// one aggregate when the focus leaves the field — never for a secure one.
    pub(super) input_session: nexus_ux_budgets::session::InputSession,
    /// The keyboard overlay (`level: overlay`): a tap here IS a keystroke, so it
    /// is never traced — no per-tap line carries what was typed (privacy rule).
    pub(super) taps_are_keystrokes: bool,
    /// A traced tap repainted; its present owes `apphost: tap settled` (the live
    /// injector's anchor that the tap's frame is on screen).
    pub(super) tap_present_owed: bool,
    /// The press a drag may grow from (RFC-0095, `probe/drag.rs`): the press point, and the
    /// box that took `DragStart` once the pointer moved past the slop (`None` until then).
    pub(super) drag: Option<super::drag::Drag>,
    /// Pictures from files (`Image { file }`, `probe/pictures.rs`): what the layout shows of
    /// them, what is on its way, what the page was told.
    pub(super) pictures: super::pictures::Pictures,
    /// The app's stack session (`probe/net.rs`): only an app that declares `NetEvent::Changed`
    /// and holds the network pair has one.
    pub(super) net: Option<super::net::Net>,
    /// The driver of the machine's radio (`probe/net/wlan.rs`): beside the session, and only for an app
    /// that declares `WlanEvent::RadioChanged`.
    pub(super) wlan: Option<super::net::Wlan>,
    /// The held press began on the focused text field: a drag selects (TASK-0346 P2).
    pub(super) text_press: bool,
    /// The caret windowd was last told of (RFC-0113 §5; hidden = none).
    pub(super) sent_caret: nexus_display_proto::surface_caret::Caret,
    /// The field a Tab moves the focus to, focused after the next present (TASK-0346 P2).
    pub(super) pending_focus: Option<usize>,
    /// The focused field's horizontal text offset and the focus session it belongs to
    /// (TASK-0346 P2: the caret stays in view; `paint.rs`, `text_caret.rs`, `text_pointer.rs`).
    pub(super) field_scroll: (u32, i32),
    /// The motion layers (TASK-0354 P2, `probe/motion_layers.rs`): `.transition` nodes the
    /// compositor moves — painted once into the store, their enter stated once.
    pub(super) motion_layers:
        [Option<super::motion_layers::MotionLayer>; super::motion_layers::MAX_MOTION_LAYERS],
    /// What each motion layer's store holds and the stores parked by dropped ghosts (package B
    /// 1a, `crate::motion_reuse`): a store is kept or repainted where it changed, never thrown away.
    pub(super) motion_cache: crate::motion_reuse::Cache,
    /// The last motion id stated (a new one starts a motion in windowd).
    pub(super) motion_seq: u16,
    /// Layout rows a change inside the motion layers named (TASK-0354 P5): painted again into
    /// the layers' store rows — never the base's, which never held them.
    pub(super) motion_rows: Option<(i32, i32)>,
    /// Rows a re-create at the same size carried over from the old buffer
    /// (`SurfaceMem::carry_from`): the next present names them.
    pub(super) carried: Option<u32>,
    /// A geometry inside the surface's buffer the next frame commits (`probe/surface.rs`).
    pub(super) geometry: Option<nexus_display_proto::client_surface::SurfaceResize>,
    /// Resizes in place since the last line that said one, and when that was.
    pub(super) in_place_told: (u32, u64),
    /// The scene's scroll containers when the layers were last synced (`scroll::sync_layers`).
    pub(super) scroll_places: alloc::vec::Vec<nexus_dsl_runtime::ScrollPlace>,
}
