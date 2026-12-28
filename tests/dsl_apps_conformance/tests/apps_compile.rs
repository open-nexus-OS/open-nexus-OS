// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Gate zero: every shipped DSL app project compiles to canonical `.nxir` and
// mounts at the display size. Per-app interaction tests live in their own
// files (shell.rs / settings.rs / chat.rs).

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, View};

fn app_root(app: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../userspace/apps").join(app)
}

/// A conformance FIXTURE project (tests/dsl_apps_conformance/fixtures/*) —
/// contract pages that are not installed apps (e.g. the animation-machinery
/// demo that used to ride on the counter).
fn fixture_root(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name)
}

fn compile_and_mount(app: &str) {
    let nxir = nexus_dsl_core::compile_project_dir(&app_root(app))
        .unwrap_or_else(|e| panic!("{app} compiles: {e}"));
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::tablet("landscape");
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&nxir, &tokens, &device, &locale)
        .unwrap_or_else(|e| panic!("{app} mounts: {e:?}"));
    let engine = nexus_layout::LayoutEngine::new();
    let layout = engine
        .layout_with_viewport(
            view.scene(),
            nexus_layout_types::FxPx::new(1280),
            Some(nexus_layout_types::FxPx::new(800)),
            &nexus_text_baked::PreparedTexts::of(view.scene()),
        )
        .unwrap_or_else(|e| panic!("{app} lays out: {e:?}"));
    let sized =
        layout.boxes.iter().filter(|b| b.rect.width.as_i32() > 0 && b.rect.height.as_i32() > 0);
    assert!(sized.count() >= 3, "{app}: expected real geometry");
}

#[test]
fn desktop_shell_compiles_and_mounts() {
    compile_and_mount("desktop-shell");
}

#[test]
fn greeter_compiles_and_mounts() {
    compile_and_mount("greeter");
}

#[test]
fn calculator_compiles_and_mounts() {
    compile_and_mount("calculator");
}

#[test]
fn images_compiles_and_mounts() {
    compile_and_mount("images");
}

/// The DSL animation binding (TASK-0062/0075): BOTH modifier intents must
/// reach the mounted `View` — proof the front-end stamps the decided motion
/// modifiers instead of a silent `_ => {}`.
///
/// Asserted on the FIXTURE, not on a shipped app, and that placement is the
/// finding rather than a tidying preference. This used to demand an
/// `AnimKind::Animate` from the calculator, whose doc still described the
/// counter page's activity bar; when the counter became a calculator the bar
/// went away and the assertion was kept alive by putting
/// `.animate(snappy, value: $state.disp)` on the display card. A `Str` has no
/// present/absent reading, so it folded to 0, and the host rested the card at
/// opacity 0 — a blank display, caused by a test demanding a modifier the app
/// had no honest use for. The fixture owns a real `Int` driver; the app owns
/// only the motion it actually wants.
#[test]
fn animdemo_emits_both_modifier_intents() {
    use nexus_dsl_runtime::AnimKind;
    let nxir = nexus_dsl_core::compile_project_dir(&fixture_root("animdemo"))
        .unwrap_or_else(|e| panic!("animdemo compiles: {e}"));
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::tablet("landscape");
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&nxir, &tokens, &device, &locale)
        .unwrap_or_else(|e| panic!("animdemo mounts: {e:?}"));
    let anims = view.animations();
    assert!(
        anims.iter().any(|(_, i)| i.kind == AnimKind::Effect),
        "animdemo: expected the `.effect(wiggle)` intent, got {anims:?}"
    );
    assert!(
        anims.iter().any(|(_, i)| i.kind == AnimKind::Animate),
        "animdemo: expected the `.animate(fadeScale)` intent, got {anims:?}"
    );
}

/// The calculator's display carries no motion (the design artifacts: none — TASK-0353 P3 Q2);
/// the platform's animation demo is `animdemo`. See `calculator_pixels.rs` for the invariant that
/// nothing may rest the display invisible.
#[test]
fn calculator_display_has_no_motion() {
    use nexus_dsl_runtime::AnimKind;
    let nxir = nexus_dsl_core::compile_project_dir(&app_root("calculator"))
        .unwrap_or_else(|e| panic!("calculator compiles: {e}"));
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::tablet("landscape");
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&nxir, &tokens, &device, &locale)
        .unwrap_or_else(|e| panic!("calculator mounts: {e:?}"));
    let anims = view.animations();
    assert!(
        !anims.iter().any(|(_, i)| matches!(i.kind, AnimKind::Effect | AnimKind::Animate)),
        "calculator: the display must carry no `.effect`/`.animate`, got {anims:?}"
    );
}

/// Track B: the Skeleton kit widget emits a continuous Loop intent (no
/// modifier) so the host breathes its resting frame on the frame pulse.
/// Lives on the animdemo FIXTURE since the counter became the calculator.
#[test]
fn skeleton_emits_loop_intent() {
    use nexus_dsl_runtime::AnimKind;
    let nxir = nexus_dsl_core::compile_project_dir(&fixture_root("animdemo"))
        .unwrap_or_else(|e| panic!("animdemo compiles: {e}"));
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::tablet("landscape");
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&nxir, &tokens, &device, &locale)
        .unwrap_or_else(|e| panic!("animdemo mounts: {e:?}"));
    let anims = view.animations();
    assert!(
        anims.iter().any(|(_, i)| i.kind == AnimKind::Loop),
        "animdemo: expected the Skeleton `Loop` intent, got {anims:?}"
    );
}

/// Regression contract for the app-host's scroll detection (probe/scroll.rs):
/// a page may contain CLIPPING widgets (the Skeleton's shimmer band is an
/// `Overflow::Hidden` stack → its boxes carry `clip_rect`) WITHOUT declaring
/// `.scroll(...)`. Scroll detection must key on an `Overflow::Scroll`
/// container, never on "any box with a clip" — the old heuristic misdetected
/// this exact page as scrollable and flipped it onto the banded
/// compositor-scroll surface path (which broke its animations).
#[test]
fn skeleton_clips_without_being_scrollable() {
    use nexus_layout_types::Overflow;
    let nxir = nexus_dsl_core::compile_project_dir(&fixture_root("animdemo"))
        .unwrap_or_else(|e| panic!("animdemo compiles: {e}"));
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::tablet("landscape");
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&nxir, &tokens, &device, &locale)
        .unwrap_or_else(|e| panic!("animdemo mounts: {e:?}"));
    let engine = nexus_layout::LayoutEngine::new();
    let layout = engine
        .layout_with_viewport(
            view.scene(),
            nexus_layout_types::FxPx::new(320),
            Some(nexus_layout_types::FxPx::new(240)),
            &nexus_text_baked::PreparedTexts::of(view.scene()),
        )
        .unwrap();
    let has_clip = layout.boxes.iter().any(|b| b.clip_rect.is_some());
    let has_scroll = layout.boxes.iter().any(|b| matches!(b.overflow, Overflow::Scroll(_)));
    assert!(has_clip, "animdemo: the Skeleton must clip (the hazard's precondition)");
    assert!(!has_scroll, "animdemo: no `.scroll(...)` container — must NOT be scrollable");
}

#[test]
fn settings_compiles_and_mounts() {
    compile_and_mount("settings");
}

#[test]
fn chat_compiles_and_mounts() {
    compile_and_mount("chat");
}
