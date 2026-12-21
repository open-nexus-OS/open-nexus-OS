// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host render environment — the pushed-profile → `FixtureEnv`
//! mapping every mount/dispatch site shares (moved out of `main.rs`,
//! structure gate); the theme-token sets live in `crate::theme_sets`.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: exercised by every app render; theme/profile switching is
//! proven by the windowd push markers in QEMU boots.

use super::wire;

// The theme-token sets and their pick live in `crate::theme_sets` (host-tested).
pub(crate) use crate::theme_sets::tokens_for;

/// The width class of the TOUCH axis (design artifacts: launcher: mode ⟂
/// width — `desktopMode` is an explicit toggle, width only picks between
/// the touch layouts). Mobile-first breakpoints, `device.sizeClass`:
/// compact = phone (<640), regular = tablet portrait (<1024), wide =
/// landscape (≥1024).
pub(crate) fn size_class_for(w: u32) -> &'static str {
    if w < 640 {
        "compact"
    } else if w < 1024 {
        "regular"
    } else {
        "wide"
    }
}

/// The device environment for a pushed shell profile — what the DSL's
/// `device.profile` reads, so `ui/platform/<profile>/` override arms
/// select to the environment's windowing policy. EVERY profile derives
/// `device.sizeClass` from the REAL surface width (the design's `vw`
/// axis) — RFC-0084 P7: the desktop arm used to pin `"wide"`, which made
/// every responsive arm dead code for desktop-profile apps; a narrow
/// desktop window now takes the same regular/compact tiers as a tablet.
pub(crate) fn device_for(
    profile: u8,
    w: u32,
    locale: &str,
    keymap: &str,
    theme: u8,
) -> nexus_dsl_runtime::FixtureEnv {
    use nexus_dsl_runtime::FixtureEnv;
    let mut env = match profile {
        wire::PROFILE_DESKTOP => FixtureEnv::desktop(),
        wire::PROFILE_PHONE => FixtureEnv::phone("portrait"),
        // Any other profile: a landscape tablet; the size class follows the real width.
        _ => FixtureEnv::tablet("landscape"),
    };
    env.size_class = size_class_for(w);
    // Region axes (RFC-0075 Phase 8b): runtime-varying, from the windowd
    // region push — `if device.locale/keymap` arms re-select on reemit.
    env.locale = alloc::string::String::from(locale);
    env.keymap = alloc::string::String::from(keymap);
    // The theme axis, from the SAME packed byte `tokens_for` resolves — a
    // control that has to name the mode (the appearance toggle) reads the
    // same truth the colors come from, never a mirrored copy in a store.
    env.theme = match wire::unpack_theme(theme).0 {
        wire::THEME_LIGHT => "light",
        _ => "dark",
    };
    // The appearance axes from the same byte (RFC-0083 amendment 2026-12-20): Settings names the
    // accent and the material it shows selected from here, never from a store of its own.
    env.accent = nexus_theme_tokens::accent_name(wire::unpack_theme(theme).1);
    env.material = if wire::theme_is_solid(theme) { "solid" } else { "glass" };
    // The icon style and folder colour (the snapshot's `icons` byte, same amendment): Settings
    // shows them selected and the Image widget resolves every icon from them. An index past a
    // table is the default name — never a refusal.
    (env.icon_style, env.folder_color) =
        crate::theme_sets::icon_names(ICONS.load(core::sync::atomic::Ordering::Relaxed));
    env.tile_preview = tile_preview_name();
    env.drag = super::drag::current();
    env.press_ctrl = crate::pager_math::press_ctrl();
    env.picture = super::pictures::current();
    env.page = super::scroll::told_page();
    env
}

/// The icons byte of the latest presentation snapshot (RFC-0083 amendment 2026-12-20: icon style
/// + folder colour). One app-host per process, so the cell is process-wide like `TILE_PREVIEW`:
/// written before the first mount (the boot handshake) and by every snapshot after it, read by
/// every `device_for`. 0 = the defaults (`default` icons, `teal` folders).
static ICONS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Records the snapshot's icons byte; returns whether it changed (a re-emit is due).
pub(crate) fn set_icons(byte: u8) -> bool {
    ICONS.swap(byte, core::sync::atomic::Ordering::Relaxed) != byte
}

/// The tile-preview axis (`device.tilePreview`, TASK-0066): the zone windowd says a title-bar
/// drag would take if released now, pushed to the DESKTOP surface only. One app-host per
/// process, so a process-wide cell is its honest home — every `device_for` reads it.
static TILE_PREVIEW: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Records the pushed zone code; returns whether it changed (a re-emit is due).
pub(crate) fn set_tile_preview(code: u8) -> bool {
    TILE_PREVIEW.swap(code, core::sync::atomic::Ordering::Relaxed) != code
}

/// The zone name the shell's `TilePreview` draws ("" = none) — windowd's `zones` names.
pub(crate) fn tile_preview_name() -> &'static str {
    match TILE_PREVIEW.load(core::sync::atomic::Ordering::Relaxed) {
        1 => "left-half",
        2 => "right-half",
        3 => "top-half",
        4 => "bottom-half",
        5 => "top-left",
        6 => "top-right",
        7 => "bottom-left",
        8 => "bottom-right",
        9 => "fill",
        _ => "",
    }
}
