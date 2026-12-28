// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the app-host probe — bring-up, payload fetch, mount, the present
//! loop and the input/scroll/locale/clock plumbing around it. Lifted out of
//! `main.rs`, where it lived as a ~1000-line INLINE `mod probe { … }` beside
//! the `probe/` directory its own submodules already used (structure-gate).
//! OWNERS: @ui @runtime
//! STATUS: Experimental (TASK-0080D R1)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers (`APPHOST: …`)

use nexus_abi::{cap_clone, debug_println, nsec};
use nexus_ipc::resilience::CircuitBreaker;
use nexus_ipc::service_loop::{self, ErrorStep};

/// Probe markers must NOT fold: `nexus-service-entry` arms verdict
/// folding for every process it bootstraps, so `debug_println` swallows
/// non-FAIL lines in interactive boots (recall-only). The R1 proof chain
/// goes through the raw write syscall instead.
mod marker;
pub(crate) use marker::raw_marker;
use nexus_display_proto::{client_surface as wire, surface_text};
use nexus_ipc::{Client as _, KernelClient, Wait};

mod anim;
mod band;
mod base_ink;
mod boot;
mod calendar;
mod calls;
mod clock;
mod damage;
mod drag;
mod env;
mod frame_arena;
mod hop_trace;
mod interaction;
mod layers;
mod locale;
mod motion_layers;
mod mount;
mod net;
mod overlay;
mod paint;
mod persist;
mod pictures;
mod presentation;
mod pressure;
mod pulse;
mod reconnect;
mod scroll;
mod state;
mod store;
mod surface;
mod surface_mem;
mod windows; // RFC-0086 feed intake // RFC-0095: hover, leave and the drag gesture
use crate::resize_answer::Asked;
use boot::*;
pub(crate) use env::{device_for, size_class_for, tokens_for};
pub(crate) use interaction::TapOutcome;
pub(crate) use locale::app_locale;
use paint::collect_texts;
use state::DslApp;
use surface::Surface;

// The child's fixed slots and payload budgets (`probe/slots.rs`, re-sourced from the topology).
mod slots;
use slots::*;
mod boot_env;
use boot_env::{map_atlas_base, nsec_now, payload_addr};

pub(super) fn run() -> Result<(), &'static str> {
    let start_ns = boot_env::mark_start();
    // RFC-0080: install the shared atlas BEFORE any text renders.
    map_atlas_base();
    // ADR-0099: before the first row, the kernels a row is painted with are chosen.
    boot_env::choose_paint_kernels();
    boot_env::mark_time_right();

    // 1. windowd client + the app's DEDICATED event channel come up FIRST:
    //    the geometry handshake's content-rect reply (and later acks/input)
    //    arrive on the event channel, before any surface exists.
    let client = KernelClient::new_with_slots(WINDOWD_SEND_SLOT, WINDOWD_RECV_SLOT)
        .map_err(|_| "apphost: client slots")?;
    let (events, events_recv_slot) = match cap_clone(EVENTS_RECV_SLOT) {
        Ok(probe) => {
            let _ = nexus_abi::cap_close(probe);
            raw_marker("APPHOST: events source=dedicated");
            let c = KernelClient::new_with_slots(WINDOWD_SEND_SLOT, EVENTS_RECV_SLOT)
                .map_err(|_| "apphost: event slots")?;
            (c, EVENTS_RECV_SLOT)
        }
        Err(_) => {
            raw_marker("APPHOST: events source=shared (fallback)");
            let c = KernelClient::new_with_slots(WINDOWD_SEND_SLOT, WINDOWD_RECV_SLOT)
                .map_err(|_| "apphost: event slots")?;
            (c, WINDOWD_RECV_SLOT)
        }
    };
    // TASK-0324 P7-d: ONE waitset over the event channel and the timer-notify endpoint. The
    // clock (minute boundary) is a kernel one-shot timer armed at the exact deadline;
    // animations ride the compositor's frame pulse EXCLUSIVELY (a pulse request is a waited
    // send, never dropped) — no 12 ms self-pace, no recv timeout. A closed window (RFC-0079
    // EOF) reaches the waitset like any receiver: the member reads ready, the recv says so.
    let mut timer = nexus_ipc::timer::NotifyTimer::bind(TIMER).ok();
    let waitset = slots::waitset(events_recv_slot);
    if timer.is_none() || waitset.is_none() {
        raw_marker("apphost: FAIL waitset/timer (blocking on the event channel alone)");
    }

    // 1a. Attach OUR event channel to windowd, tagged with a self-minted
    //     nonce (repeated on SURFACE_CREATE): windowd binds channel↔surface
    //     by nonce, never by arrival order — N app-hosts may connect
    //     concurrently (the greeter/shell/counter channel-crossing bug).
    let nonce: u64 = nsec().unwrap_or(0) ^ ((payload_addr() as u64) << 16) ^ 0x9E37_79B9;
    // The moved cap is this app's EVENT channel — data, not a reply inbox (`reconnect::attach`).
    match cap_clone(EVENTS_SEND_CLONE_SLOT) {
        Ok(clone) if reconnect::attach(clone, nonce) => {
            raw_marker("APPHOST: events attached (nonce)");
            // RFC-0079: relinquish our OWN send cap to our event inbox — windowd is the sole
            // sender now; a leftover SEND keeps the last-sender scan non-zero and the EOF of
            // the compositor's death never comes.
            let _ = nexus_abi::cap_close(EVENTS_SEND_CLONE_SLOT);
        }
        Ok(clone) => {
            let _ = nexus_abi::cap_close(clone);
            raw_marker("APPHOST: FAIL events attach (send)");
        }
        Err(_) => raw_marker("APPHOST: FAIL events attach (no send clone)"),
    }

    // 1b. Theme: the compositor pushes the active mode (`OP_SURFACE_THEME`)
    //     when the event channel attaches — capture it BEFORE mount so the
    //     app renders with the same tokens as the desktop.
    // Attach-time region push: stashed by the pre-mount drains, applied
    // right after mount (windowd re-pushes only on change).
    let mut boot_region: Option<boot::RegionPush> = None;
    let (mut theme_mode, mut shell_profile, boot_settings_gen) =
        wait_for_boot_pushes(&events, &mut boot_region);

    // 2. The DSL payload + its window intent → the geometry handshake. The
    //    WM owns geometry: a desktop/full-screen surface asks windowd for
    //    its content rect (`chrome = intent ⟂ policy`); a normal app uses
    //    the probe default. Fail-soft — if windowd does not answer, default.
    // No payload = LOUD visible failure: mount(&[]) fails and the probe
    // fill renders (never a silently substituted program).
    let payload = resolve_payload().unwrap_or(&[]);
    // RFC-0077: the payload may be an NXLC container — the intent tags
    // live in the NXIR inside (raw container bytes read as defaults).
    let (style, level, mode, size) = read_window_intent_tags(locale::payload_nxir(payload));
    // Declared resize intent: floating windows are resizable; a desktop/
    // fullscreen surface is not (the presentation resolver enforces this
    // WM-side too). Carried atomically on SURFACE_CREATE.
    let resizable = level != wire::WIN_LEVEL_DESKTOP
        && level != wire::WIN_LEVEL_OVERLAY
        && mode != wire::WIN_MODE_FULLSCREEN;
    let mut win = WindowIntent { style, level, mode, nonce, size };
    // The WM owns every window's geometry (TASK-0336): an `auto` window asks too — the ask
    // shows the launch's starting surface.
    let (safe_top, surf_w, surf_h) =
        compositor_owned_geometry(&client, &events, &win, &mut boot_region)?;
    // Content rect arriving DURING an ack wait (windowd's corrective push
    // after a small create) — stashed by `recv_ack` instead of dropped,
    // applied by the event loop as if it had just been received.
    let mut pending_rect: Option<Asked> = None;
    // The last-APPLIED region push (locale/tz/keymap/hour). REMOUNTS
    // (theme toggle, profile switch) rebuild the DslApp from the payload
    // and must re-apply it — or a tablet/theme switch silently falls
    // back to the baked English catalog (windowd re-pushes only on
    // CHANGE, never on remount).
    let mut last_region: Option<boot::RegionPush> = None;
    // RFC-0083: last applied snapshot gen (dedupe only; apply is
    // per-field idempotent), seeded from the consumed boot snapshot.
    let mut last_settings_gen: Option<u32> = boot_settings_gen;

    // 4. Mount the DSL program FIRST (before the VMO) so its scroll-region
    //    geometry decides the VMO size. The DSL lays out at the VISIBLE
    //    surface size; a windowed page with a scroll region then uses the
    //    WebRender compositor-scroll path (a TALL packed band, rendered once).
    let base_alpha = boot::base_alpha(level, mode); // the desktop's is the wallpaper's
    let mut app = DslApp::mount(payload, surf_w, surf_h, theme_mode, shell_profile, base_alpha);
    boot_env::mark_stage(0, start_ns);
    if let Some(dsl) = app.as_mut() {
        dsl.apply_safe_area_top(safe_top);
        dsl.net_start(waitset); // the stack's link and lease events, if declared (ADR-0111)
    }
    // Drain the still-queued attach-burst REGION frame before the first
    // render (see `boot::drain_region` — the launched-chat "English
    // despite de-DE" gap).
    boot::drain_region(&events, &mut boot_region);
    if let (Some(dsl), Some(r)) = (app.as_mut(), boot_region.take()) {
        let _ = dsl.apply_region(r.hour_fmt, &r.locale, &r.tz, &r.keymap);
        last_region = Some(r);
    }
    // FAIL-CLOSED: no program, no window — the failure stays LOUD in the log (marker below +
    // the payload-path FAIL markers above); no surface is claimed, and the process exits for
    // execd to reap.
    let Some(dsl) = app.as_mut() else {
        raw_marker("APPHOST: FAIL dsl mount (no window, fail-closed)");
        return Err("apphost: dsl mount failed");
    };
    // 3. The surface: its base rows and its STORE (RFC-0109) — the wash patch and every scroll
    //    layer's band, planned from the page's layers. windowd has gpud make its buffer for this
    //    app (RFC-0114) and moves it here with the answer: drawn in place, read by the GPU where
    //    it lies. A WM resize (or a store that outgrew it) re-creates it.
    let plan = dsl.plan_for_create();
    let made = boot::create_surface(
        (&client, &events),
        ((surf_w, surf_h), &win, resizable),
        dsl,
        plan,
        (&mut pending_rect, &mut boot_region),
    )?;
    let mut surf = Surface::new(made, (surf_w, surf_h), safe_top);
    dsl.set_surface_id(surf.id);
    dsl.taps_are_keystrokes = level == wire::WIN_LEVEL_OVERLAY;
    raw_marker("APPHOST: surface created");
    boot_env::mark_stage(2, start_ns);
    boot_env::mark_stage(3, start_ns);
    // The first frame, into slot 0: the base, the patch, every band's visible window.
    let mut first = band::PresentDamage::default();
    surf.mem.begin_frame(true);
    // Everything: whatever a mount-time dispatch named is in it.
    dsl.pending = Default::default();
    if !dsl.redraw(&mut surf.mem, crate::band_math::Change::Whole, &mut first) {
        raw_marker("APPHOST: FAIL dsl frame (render)");
        return Err("apphost: first render failed");
    }
    raw_marker("APPHOST: dsl frame rendered");
    boot_env::mark_stage(1, start_ns);

    // 6. The structure BEFORE the first present (windowd clears it at create) — the first
    //    composite is the whole window with its layers — then SURFACE_PRESENT seq=1 of slot 0
    //    naming every row drawn, strictly one in flight, and the motion (offsets, no wash yet).
    let slot = surf.mem.end_frame(&first);
    dsl.sync_ink(); // RFC-0121: the first frame's ink rides its structure
    dsl.send_tree(&client, surf.id);
    dsl.send_present(&client, surf.id, (1, slot), &first)?;
    let _ = recv_ack(&events, wire::OP_SURFACE_PRESENT, &mut pending_rect, &mut boot_region)?;
    if let Some(dsl) = app.as_mut() {
        dsl.send_motion(&client, surf.id);
    }
    boot_env::mark_first_frame(start_ns);
    if let Some(dsl) = app.as_ref() {
        // Mount-time `.transition` enter animations were seeded in
        // `anim_sync`: arm the frame pulse so they play from the first
        // frame (value/effect tokens are inert until a state change).
        if dsl.anim_active() || dsl.bands_pending() {
            let req = wire::encode_surface_frame_req(surf.id);
            let _ = client.send(&req, Wait::Blocking);
        }
    }

    // 5. The event loop (R3): ONE unified BLOCKING recv on the app event
    //    channel. windowd delivers BOTH body taps (`OP_SURFACE_INPUT`,
    //    surface-local coordinates) AND present-acks here.
    //
    //    The earlier design did `dsl.tap → render → present → recv_ack`,
    //    where `recv_ack` blocked the loop draining the SAME channel and
    //    DISCARDED any input frame that interleaved with the ack ("keep
    //    waiting"). Result: the first tap worked, every tap arriving
    //    during a present's ack-wait was silently dropped — the "+ reacts
    //    only once" bug (counter repro 2026-07-07). It also stalled 30s
    //    when the ack raced behind queued taps.
    //
    //    Fixed design — never drop a tap, decouple the present:
    //    * every tap is applied to the MODEL immediately (the counter
    //      increments even if the display lags);
    //    * a present-ack is pure flow control (clears `surf.in_flight`);
    //    * at most one present is outstanding; what changes while one is in
    //      flight stays pending (`DslApp::pending`, `probe/damage.rs`: the
    //      rectangles to repaint, in the base and in the bands that hold
    //      them — everything only for mount, resize, theme), and the next
    //      ack triggers a single coalesced present of the latest state.
    //    Plain blocking recv (P0.2): the sender-wake of an exec'd child in
    //    blocking recv is proven every boot by the recv-wake gate.
    // Every frame windowd sends fits (RFC-0113: 64 bytes cut long text and candidate pages).
    let mut event_frame = [0u8; nexus_display_proto::surface_text::CLIENT_EVENT_FRAME_MAX];
    let mut recv_errs = CircuitBreaker::new(service_loop::DEFECT_LIMIT, 1);
    let mut odd_frame_markers: u32 = 0;
    let mut tap_miss_markers: u32 = 0;
    let mut wheel_rx_markers: u32 = 0;
    // RFC-0112: the compositor died — the loop rejoins the next one (`reconnect`); until the
    // surface is made again, nothing of this window is sent.
    let mut rejoin_due = false;
    let mut replay: Option<reconnect::Replay> = None;
    raw_marker("APPHOST: event loop armed");
    // From now on a DSL effect's service call is sent without waiting (TASK-0367 P5).
    crate::ui_wait::arm();
    // The app is up: fold the bring-up markers into their verdict line.
    nexus_abi::service_verdict_flush("app-host");
    loop {
        if rejoin_due || reconnect::back_kept() {
            rejoin_due = false;
            let Some(back) = reconnect::rejoin(&client, &events, &mut win) else {
                raw_marker("APPHOST: FAIL rejoin (event channel gone) - exiting");
                return Err("apphost: event channel gone");
            };
            // The rect first — it re-creates the surface — then the attach's snapshot.
            pending_rect = Some(back.rect);
            replay = back.snapshot;
            (surf.lost, surf.in_flight, last_settings_gen) = (true, false, None);
            raw_marker("APPHOST: compositor back (reattached)");
            continue;
        }
        // A rect stashed during an ack wait (`recv_ack`) is replayed here
        // as if it had just been received — same resize path, no drop.
        let len = if let Some(rect) = pending_rect.take() {
            // Verbatim: its inset is the safe area, its flag asks for a new surface.
            let f = rect.frame();
            event_frame[..f.len()].copy_from_slice(&f);
            f.len()
        } else if let Some(frame) = replay.take() {
            frame.copy_into(&mut event_frame)
        } else {
            // The wait — no clock: the timer for the clock (if the app declares one), then
            // the waitset; the recv that follows is non-blocking and EOF-opted.
            if let (Some(t), Some(dsl)) = (timer.as_mut(), app.as_ref()) {
                t.arm_at(dsl.timer_deadline_ns());
            }
            // A call an effect asked goes out before the loop sleeps: the wait is skipped, the
            // recv finds nothing and the wake path below sends it (`probe/calls.rs`).
            let owed = app.as_mut().is_some_and(|dsl| dsl.calls_owed() | dsl.net_owed());
            let wait = match waitset {
                Some(ws) => {
                    if !owed {
                        let _ = nexus_abi::waitset_wait(ws, 0);
                    }
                    Wait::NonBlocking
                }
                None => Wait::Blocking,
            };
            match events.recv_into_with_cap(wait, &mut event_frame, true) {
                Ok((len, cap)) => {
                    recv_errs.on_success();
                    let len = len.min(event_frame.len());
                    // Only a create's answer moves a capability (`boot::create_surface` waits
                    // for it) — and a BACK, kept for the rejoin; any other is closed.
                    if reconnect::take_cap(&event_frame[..len], cap) {
                        continue;
                    }
                    len
                }
                Err(nexus_ipc::IpcError::WouldBlock) => {
                    // Not an event: the one-shot fired (drained; the kernel disarmed it) — or
                    // a spurious wake, which is nothing. `timer_fired` runs the due deadline(s).
                    // — or the jobs endpoint has a picture's answer (`pictures::woke` reads it).
                    let fired = timer.as_mut().is_some_and(|t| t.drain());
                    let Some(dsl) = app.as_mut() else { continue };
                    if !dsl.woke(fired) {
                        continue;
                    }
                    // A grown store, and what only the tail shows, wait for a pulse to the tail.
                    if !surf.live() {
                        // Nothing to show it on until the surface is made again.
                    } else if dsl.replan_owed() || dsl.tail_owed(surf.in_flight) {
                        let req = wire::encode_surface_frame_req(surf.id);
                        let _ = client.send(&req, Wait::Blocking);
                    } else if (!dsl.pending.is_empty() || dsl.tree_dirty) && !surf.in_flight {
                        surf.in_flight =
                            dsl.present_pending(&client, surf.id, &mut surf.mem, &mut surf.seq);
                    }
                    continue;
                }
                Err(nexus_ipc::IpcError::Disconnected)
                | Err(nexus_ipc::IpcError::Kernel(nexus_abi::IpcError::NoSuchEndpoint)) => {
                    // RFC-0112: the channel ran dry with no CLOSED before it — the compositor
                    // died (a window closed on purpose says so first, below). The durable fields
                    // go to the app's own record (TASK-0333 6e-1: statefsd answers, not the
                    // compositor), then the loop waits for the next compositor.
                    persist::save_app(app.as_ref(), persist::Reason::Compositor);
                    raw_marker("apphost: compositor gone (waiting)");
                    rejoin_due = true;
                    continue;
                }
                // The next blocking receive parks again; a streak without one good frame is an
                // endpoint defect: the app ends, its supervisor decides (TASK-0370 P0).
                Err(err) => {
                    match service_loop::on_receive_error(&mut recv_errs, err) {
                        ErrorStep::Continue { log: true } => raw_marker("apphost: FAIL event recv"),
                        ErrorStep::Continue { log: false } => {}
                        ErrorStep::Exit(cause) => {
                            raw_marker("apphost: FAIL event endpoint defect, exiting");
                            nexus_abi::exit(cause.code())
                        }
                    }
                    continue;
                }
            }
        };
        // RFC-0112: the compositor closed the window on purpose. The app's lifetime IS its
        // window: the durable fields go to its own record, then the process ends for execd to
        // reap (#29) — spinning on the closed channel would burn the core instead.
        if nexus_display_proto::surface_restart::is_surface_closed(&event_frame[..len]) {
            persist::save_app(app.as_ref(), persist::Reason::Close);
            raw_marker("APPHOST: window closed - exiting");
            return Ok(());
        }
        // The surface is to be made anew; `true`: at its size, because the store outgrew it.
        let mut anew: Option<bool> = None;
        // Classify the frame: present-ack (flow control) vs input vs theme vs other.
        if let Some((status, acked)) =
            wire::decode_surface_ack(&event_frame[..len], wire::OP_SURFACE_PRESENT)
        {
            // The ack of the present in flight is the release of the other slot (RFC-0114 §5):
            // the next frame may be drawn there. Any other seq names no present of this surface.
            if acked == surf.seq {
                surf.in_flight = false;
                hop_trace::acked(app.as_mut());
            }
            marker::present_nack(status, acked, &mut odd_frame_markers);
        } else if let Some(rect) = Asked::of(&event_frame[..len]) {
            if app.as_mut().is_some_and(|dsl| surf.asked(rect, &client, dsl)) {
                anew = Some(false);
            }
        } else if let Some((status, _)) =
            wire::decode_surface_ack(&event_frame[..len], wire::OP_SURFACE_RESIZE)
        {
            // Taken, a resize is not answered: this one was refused, the size gets a surface.
            raw_marker(&alloc::format!("apphost: FAIL resize in place (status={status})"));
            anew = Some(false);
        } else if wire::decode_surface_frame(&event_frame[..len]).is_some() {
            // The compositor's frame pulse (RFC-0110): the scroll and the DSL animations advance
            // to the time the next frame is shown (`probe/pulse.rs`).
            if let Some(dsl) = app.as_mut() {
                let at = scroll::frame_time(&event_frame[..len]);
                dsl.on_frame_pulse(at, &client, surf.id);
            }
        } else if let Some((_, kind, x, y, facts, motion)) =
            drag::decode_pointer(&event_frame[..len])
        {
            let rx_ns = nsec_now();
            if matches!(
                kind,
                wire::INPUT_KIND_MOVE
                    | wire::INPUT_KIND_LEAVE
                    | wire::INPUT_KIND_DRAG
                    | wire::INPUT_KIND_RELEASE
            ) {
                // Hover, leave and the drag gesture (`probe/drag.rs`).
                if let Some(dsl) = app.as_mut() {
                    if let Some(motion) = &motion {
                        dsl.note_motion(kind, motion);
                    }
                    let (x, y) = (i32::from(x), i32::from(y));
                    dsl.pointer_frame(&client, surf.id, kind, x, y);
                }
            } else if kind == wire::INPUT_KIND_WHEEL {
                // Wheel impulse into the physics of the scroll layer under the pointer: motion,
                // never a raster (`probe/scroll.rs`). A page trigger is a model change.
                if let Some(dsl) = app.as_mut() {
                    let rx = &mut wheel_rx_markers;
                    dsl.dispatched(|d| d.wheel_event(&client, surf.id, y, rx));
                }
            } else if kind == wire::INPUT_KIND_TAP {
                if let Some(dsl) = app.as_mut() {
                    let outcome = dsl.tap(i32::from(x), i32::from(y), facts);
                    dsl.announce_text_focus(&client, surf.id, i32::from(x), i32::from(y));
                    // TASK-0346 P2: the caret where the press landed on the focused field — its
                    // selection is the field's rows.
                    if dsl.press_text(i32::from(x), i32::from(y), facts) {
                        dsl.damage_field();
                    }
                    // The press may have started a dip or a layer fade, the tap an animation or
                    // a pager glide: they tick on the frame pulse, whatever the tap repainted.
                    if dsl.anim_active() || dsl.momentum_active() || dsl.layers_live() {
                        let req = wire::encode_surface_frame_req(surf.id);
                        let _ = client.send(&req, Wait::Blocking);
                    }
                    // A repaint is pending with its damage (`tap`: the layout diff's
                    // rectangles). A tap a handler absorbed without one (`PanelNoop`,
                    // or a control whose effect lands in another service) is NOT a
                    // miss; calling it one sent readers hunting a hit-test bug for days.
                    if outcome == TapOutcome::NoHandler && tap_miss_markers < 8 {
                        tap_miss_markers += 1;
                        raw_marker(&alloc::format!("apphost: input tap miss at ({x},{y})"));
                        if tap_miss_markers == 1 {
                            if let Some(dsl) = app.as_ref() {
                                dsl.dump_handler_boxes();
                            }
                        }
                    }
                }
            }
            if let Some(dsl) = app.as_mut() {
                dsl.note_input_rx(rx_ns);
            }
        } else if app
            .as_mut()
            .is_some_and(|d| d.dispatched(|d| d.absorb_shell_push(&event_frame[..len])))
        {
            // The shell's push changed the model: its relayout named the damage.
        } else if let Some(snap) =
            nexus_display_proto::surface_settings::decode_surface_settings(&event_frame[..len])
        {
            // RFC-0083: the versioned presentation snapshot. Every change
            // is a REEMIT (probe/presentation.rs), never a remount.
            if presentation::absorb_snapshot(
                app.as_mut(),
                &snap,
                &mut last_settings_gen,
                &mut theme_mode,
                &mut shell_profile,
                &mut last_region,
            ) {
                damage::whole(&mut app); // presentation change: full repaint
            }
        } else if let Some(code) =
            nexus_display_proto::surface_windows::decode_surface_tile_preview(&event_frame[..len])
        {
            // TASK-0066: the zone a window drag would tile into — the shell draws it.
            if app.as_mut().is_some_and(|d| d.apply_tile_preview(code)) {
                damage::whole(&mut app);
            }
        } else if surface_text::decode_surface_text(&event_frame[..len]).is_some() {
            if let Some(dsl) = app.as_mut() {
                dsl.text_frame(&event_frame[..len]);
            }
        } else if surface_text::decode_ime_state(&event_frame[..len]).is_some() {
            // Composition-strip push (RFC-0075 Phase 3, ime-ui only —
            // apps without the event ignore it).
            if app.as_mut().is_some_and(|d| d.apply_ime_state(&event_frame[..len])) {
                damage::whole(&mut app);
            }
        } else if persist::absorb_seen(&event_frame[..len], app.as_ref()) {
            // TASK-0333 6e-1 (ADR-0086): the compositor's sighting of THIS window — hidden wrote
            // the `@persist` fields to the app's own record (persist.rs). Nothing to repaint.
        } else if let Some(handled) = pressure::absorb(&event_frame[..len], app.as_mut()) {
            // TASK-0333 6e-3 (RFC-0100 §3): the memory authority's level, raised into the program
            // as the host event `MemoryPressure` (pressure.rs); a handled one changed the view.
            if handled {
                damage::whole(&mut app);
            }
        } else {
            marker::odd_frame(&event_frame[..len], &mut odd_frame_markers);
        }
        // A layer set whose bands outgrew the surface's rows (planned at the relayout).
        if let Some(dsl) = app.as_mut() {
            if dsl.take_replan() && anew.is_none() && surf.store_grew(dsl) {
                anew = Some(true);
            }
        }
        // The surface is made anew (`probe/surface.rs`): a size its buffer does not hold, a store
        // that outgrew it, a rejoin.
        if let (Some(store_only), Some(dsl)) = (anew, app.as_mut()) {
            let along = (&mut pending_rect, &mut last_region);
            let window = (&win, resizable);
            match surf.make_anew((&client, &events), window, dsl, store_only, along) {
                Ok(()) => {}
                Err(ended) => {
                    persist::save_app(Some(dsl), persist::Reason::Close);
                    return match ended {
                        surface::Ended::Closed => {
                            raw_marker("APPHOST: window closed - exiting");
                            Ok(())
                        }
                        surface::Ended::Refused(m) => {
                            raw_marker("APPHOST: FAIL surface after rejoin - exiting");
                            Err(m)
                        }
                    };
                }
            }
        }
        // Coalesced present: render + present the latest model once the
        // previous present is acked. Runs in the same iteration an ack
        // clears the in-flight slot, so a tap that arrived mid-present is
        // shown without waiting for the next input. A held drag computes
        // only its newest position, here (`probe/drag.rs`).
        if let (false, Some(dsl)) = (surf.in_flight || !surf.live(), app.as_mut()) {
            dsl.drag_flush(&client, surf.id);
        }
        if let (false, Some(dsl)) = (surf.in_flight || !surf.live(), app.as_mut()) {
            if !dsl.pending.is_empty() || dsl.bands_pending() || dsl.tree_dirty {
                surf.in_flight =
                    dsl.present_pending(&client, surf.id, &mut surf.mem, &mut surf.seq);
            }
        }
        // The motion — offsets, the wash — in effect at once (after any structure it names).
        if let (false, Some(dsl)) = (!surf.live(), app.as_mut()) {
            if dsl.motion_dirty {
                dsl.send_motion(&client, surf.id);
            }
        }
    }
}
