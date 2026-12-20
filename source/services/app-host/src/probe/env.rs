// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host render environment — the static theme-token sets (base/
//! dark/light + accent snapshots) and the pushed-profile → `FixtureEnv`
//! mapping every mount/dispatch site shares (moved out of `main.rs`,
//! structure gate).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: exercised by every app render; theme/profile switching is
//! proven by the windowd push markers in QEMU boots.

use super::wire;

// Static theme token sets (ZSTs) → a runtime-selectable `&'static dyn Tokens`.
static BASE_TOKENS: nexus_dsl_runtime::theme_tokens::BaseTokens =
    nexus_dsl_runtime::theme_tokens::BaseTokens;
static DARK_TOKENS: nexus_dsl_runtime::theme_tokens::DarkTokens =
    nexus_dsl_runtime::theme_tokens::DarkTokens;
static LIGHT_TOKENS: nexus_dsl_runtime::theme_tokens::LightTokens =
    nexus_dsl_runtime::theme_tokens::LightTokens;

/// One accent-overridden snapshot per palette entry × mode (alloc-free —
/// `tokens_for` returns `&'static`). Index = palette index − 1.
const fn accented(
    base: &'static (dyn nexus_dsl_runtime::theme_tokens::Tokens + Sync),
    idx: u8,
    dark: bool,
) -> nexus_dsl_runtime::theme_tokens::AccentTokens {
    let accent = match nexus_dsl_runtime::theme_tokens::accent_color(idx, dark) {
        Some(c) => c,
        // Unreachable for 1..=5; keep the built-in blue as a safe value.
        None => nexus_layout_types::Rgba8::new(59, 130, 246, 255),
    };
    nexus_dsl_runtime::theme_tokens::AccentTokens { base, accent }
}
static ACCENTED_DARK: [nexus_dsl_runtime::theme_tokens::AccentTokens; 5] = [
    accented(&DARK_TOKENS, 1, true),
    accented(&DARK_TOKENS, 2, true),
    accented(&DARK_TOKENS, 3, true),
    accented(&DARK_TOKENS, 4, true),
    accented(&DARK_TOKENS, 5, true),
];
static ACCENTED_LIGHT: [nexus_dsl_runtime::theme_tokens::AccentTokens; 5] = [
    accented(&LIGHT_TOKENS, 1, false),
    accented(&LIGHT_TOKENS, 2, false),
    accented(&LIGHT_TOKENS, 3, false),
    accented(&LIGHT_TOKENS, 4, false),
    accented(&LIGHT_TOKENS, 5, false),
];

/// The solid-materials variant of every set above (TASK-0337, `THEME_SOLID`: reduce
/// transparency) — the same alloc-free statics, each wrapping its translucent twin.
type Solid = nexus_dsl_runtime::theme_tokens::SolidTokens;
static SOLID_BASE: Solid = Solid { base: &BASE_TOKENS };
static SOLID_DARK: Solid = Solid { base: &DARK_TOKENS };
static SOLID_LIGHT: Solid = Solid { base: &LIGHT_TOKENS };
static SOLID_ACCENTED_DARK: [Solid; 5] = [
    Solid { base: &ACCENTED_DARK[0] },
    Solid { base: &ACCENTED_DARK[1] },
    Solid { base: &ACCENTED_DARK[2] },
    Solid { base: &ACCENTED_DARK[3] },
    Solid { base: &ACCENTED_DARK[4] },
];
static SOLID_ACCENTED_LIGHT: [Solid; 5] = [
    Solid { base: &ACCENTED_LIGHT[0] },
    Solid { base: &ACCENTED_LIGHT[1] },
    Solid { base: &ACCENTED_LIGHT[2] },
    Solid { base: &ACCENTED_LIGHT[3] },
    Solid { base: &ACCENTED_LIGHT[4] },
];

/// The token set for a PACKED wire theme byte (`mode | accent << 4`) — the
/// app renders with the SAME tokens the compositor pushed (dark desktop ⇒
/// dark app; user accent ⇒ accented widgets). The packed byte flows
/// through `theme_mode` unchanged, so an accent switch re-mounts via the
/// same `mode != theme_mode` path as a light/dark toggle.
pub(crate) fn tokens_for(packed: u8) -> &'static dyn nexus_dsl_runtime::theme_tokens::Tokens {
    let (mode, accent) = wire::unpack_theme(packed);
    let accent_slot = (accent as usize).checked_sub(1);
    if wire::theme_is_solid(packed) {
        return match (mode, accent_slot) {
            (wire::THEME_DARK, Some(i)) if i < SOLID_ACCENTED_DARK.len() => &SOLID_ACCENTED_DARK[i],
            (wire::THEME_LIGHT, Some(i)) if i < SOLID_ACCENTED_LIGHT.len() => {
                &SOLID_ACCENTED_LIGHT[i]
            }
            (wire::THEME_DARK, _) => &SOLID_DARK,
            (wire::THEME_LIGHT, _) => &SOLID_LIGHT,
            _ => &SOLID_BASE,
        };
    }
    match (mode, accent_slot) {
        (wire::THEME_DARK, Some(i)) if i < ACCENTED_DARK.len() => &ACCENTED_DARK[i],
        (wire::THEME_LIGHT, Some(i)) if i < ACCENTED_LIGHT.len() => &ACCENTED_LIGHT[i],
        (wire::THEME_DARK, _) => &DARK_TOKENS,
        (wire::THEME_LIGHT, _) => &LIGHT_TOKENS,
        _ => &BASE_TOKENS,
    }
}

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
    env.tile_preview = tile_preview_name();
    env.drag = super::drag::current();
    env.press_ctrl = crate::pager_math::press_ctrl();
    env.picture = super::pictures::current();
    env.page = super::scroll::told_page();
    env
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
