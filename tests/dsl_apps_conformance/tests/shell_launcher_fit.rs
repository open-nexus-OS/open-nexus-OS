// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The launcher (design artifacts: launcher §10/§11). The full launcher is a PAGE sheet — the
//! whole screen, from the top edge behind the bar to the bottom edge behind the taskbar or the
//! dock, which stay above it in box order — and its grid is MEASURED: at the board's 1280×800
//! desktop 8 columns × 3 rows of xl icons a page, each page filled from its top-left corner
//! under the search row, further pages BESIDE the first, never an empty one; one dot per
//! page, a single page included. On the touch fixtures the sheet's chrome rows equal the real
//! bar and dock, the content keeps the previews' paddings and the dock's bare nav row is lifted
//! above the sheet. The compact launcher is the 720×520 panel with a four-column grid and its
//! footer inside it.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, Value, View};
use nexus_layout::LayoutBox;
use nexus_layout_types::{FxPx, Material};

/// The registry: `n` apps for every `bundlemgr.enumerate`.
struct Registry {
    syms: Vec<(&'static str, u32)>,
    apps: usize,
}

impl nexus_dsl_runtime::EffectHost for Registry {
    fn call(&mut self, svc: &str, method: &str, _: &[Value]) -> Result<Value, u32> {
        if (svc, method) != ("bundlemgr", "enumerate") {
            return Ok(Value::List(Vec::new()));
        }
        let sym = |name: &str| self.syms.iter().find(|(n, _)| *n == name).expect(name).1;
        let rows = (0..self.apps)
            .map(|i| {
                let mut fields = vec![
                    (sym("id"), Value::Str(format!("app{i}"))),
                    (sym("label"), Value::Str(format!("App {i}"))),
                    (sym("icon"), Value::Str("star".into())),
                    (sym("iconTop"), Value::Str("#4ade80".into())),
                    (sym("iconBottom"), Value::Str("#15803d".into())),
                    (sym("iconArt"), Value::Str(String::new())),
                    (sym("running"), Value::Bool(false)),
                ];
                fields.sort_by_key(|(s, _)| *s);
                Value::Record(fields)
            })
            .collect();
        Ok(Value::List(rows))
    }
}

/// The desktop shell at 1280×800 with `apps` registry entries and the launcher panel `panel` open.
fn shell(apps: usize, panel: &str) -> Vec<LayoutBox> {
    shell_on(FixtureEnv::desktop(), (1280, 800), apps, panel, None)
}

/// The shell on `device` at `size`; `paged`: the track's `(page, pages)` reported once, as the
/// host's `PageChange` would.
fn shell_on(
    device: FixtureEnv,
    size: (i32, i32),
    apps: usize,
    panel: &str,
    paged: Option<(i32, i32)>,
) -> Vec<LayoutBox> {
    with_shell_on(device, apps, panel, paged, |view| boxes_at(view, size))
}

/// `f` over the desktop [`shell`]'s mounted view.
fn with_shell<R>(apps: usize, panel: &str, f: impl FnOnce(&mut View<'_>) -> R) -> R {
    with_shell_on(FixtureEnv::desktop(), apps, panel, None, f)
}

fn with_shell_on<R>(
    device: FixtureEnv,
    apps: usize,
    panel: &str,
    paged: Option<(i32, i32)>,
    f: impl FnOnce(&mut View<'_>) -> R,
) -> R {
    let nxir = common::compile("desktop-shell");
    let symbols = common::program_symbols(&nxir);
    let keys = common::program_i18n_keys(&nxir);
    let syms = ["id", "label", "icon", "iconTop", "iconBottom", "iconArt", "running"]
        .iter()
        .map(|n| (*n, symbols.iter().position(|s| s == n).expect(n) as u32))
        .collect();
    let mut host = Registry { syms, apps };
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let mut view = View::mount(&nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
        .expect("the shell mounts");
    view.run_initial_effects(&nexus_theme_tokens::BaseTokens, &device, &locale, &mut host)
        .expect("the initial effects run");
    let mut dispatch = |view: &mut View<'_>, device: &FixtureEnv, event, case, payload| {
        common::dispatch_with_keys(view, device, &mut host, &symbols, &keys, event, case, payload);
    };
    let panel = vec![Value::Str(panel.to_string())];
    dispatch(&mut view, &device, "PanelEvent", "SetPanel", panel);
    if let Some(page) = paged {
        let track = FixtureEnv { page, ..device };
        dispatch(&mut view, &track, "LauncherEvent", "Paged", Vec::new());
    }
    f(&mut view)
}

fn boxes_at(view: &View, (w, h): (i32, i32)) -> Vec<LayoutBox> {
    nexus_layout::LayoutEngine::new()
        .layout_with_viewport(
            view.scene(),
            FxPx::new(w),
            Some(FxPx::new(h)),
            &nexus_text_baked::PreparedTexts::of(view.scene()),
        )
        .expect("lays out")
        .boxes
}

fn sized(boxes: &[LayoutBox], w: i32, h: i32) -> Vec<(i32, i32)> {
    boxes
        .iter()
        .filter(|b| b.rect.width.as_i32() == w && b.rect.height.as_i32() == h)
        .map(|b| (b.rect.x.as_i32(), b.rect.y.as_i32()))
        .collect()
}

fn distinct(mut v: Vec<i32>) -> Vec<i32> {
    v.sort_unstable();
    v.dedup();
    v
}

/// The shell program's symbol of the `Tap` trigger (handler entries carry symbol ids).
fn tap_symbol() -> u32 {
    let nxir = common::compile("desktop-shell");
    common::program_symbols(&nxir).iter().position(|s| s == "Tap").expect("Tap") as u32
}

/// The full launcher's sheet: the page-sized box with the dock material.
fn sheet(boxes: &[LayoutBox], (w, h): (i32, i32)) -> usize {
    boxes
        .iter()
        .position(|b| {
            (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0) == (0, 0, w, h)
                && b.visual.material == Some(Material::Dock)
        })
        .unwrap_or_else(|| panic!("no {w}×{h} sheet at 0,0 with the dock material"))
}

/// The paged grid's track: its viewport's rows `y0..y1`.
/// The bar's pills (a handler box inside the 36 px row) and their box indices — the boxes are in
/// paint order, so each must come after the sheet's: in the surface the bar lies over the sheet
/// (the compositor's bar strip samples those rows, and the sheet's own region holds them when its
/// layer found no room).
fn bar_pills(view: &View, boxes: &[LayoutBox]) -> Vec<(usize, LayoutBox)> {
    view.handlers()
        .iter()
        .filter_map(|(id, _)| boxes.iter().position(|b| b.node_id == *id))
        .map(|i| (i, boxes[i].clone()))
        .filter(|(_, b)| b.rect.y.0 + b.rect.height.0 <= 36 && b.rect.width.0 > 0)
        .collect()
}

fn track(boxes: &[LayoutBox]) -> (i32, i32) {
    let strip = boxes
        .iter()
        .find(|b| matches!(b.overflow, nexus_layout_types::Overflow::Scroll(_)))
        .expect("the paged grid");
    (strip.rect.y.0, strip.rect.y.0 + strip.rect.height.0)
}

/// The rows `rows` (tile tops, 8 px under their 136 px cells) start at the track's top `y0`.
fn at_top(rows: &[i32], (y0, _): (i32, i32)) -> bool {
    rows[0] - 8 == y0
}

#[test]
fn the_full_screen_grid_is_measured_and_pages_sit_side_by_side() {
    let boxes = shell(40, "launcher-big");
    let tiles = sized(&boxes, 88, 88);
    let first: Vec<_> = tiles.iter().filter(|(x, _)| *x < 1280).collect();
    let second: Vec<_> = tiles.iter().filter(|(x, _)| (1280..2560).contains(x)).collect();
    assert_eq!(first.len(), 24, "8 × 3 icons on page one: {tiles:?}");
    assert_eq!(second.len(), 16, "the other 16 apps on page two, no third page: {tiles:?}");
    let cols = distinct(first.iter().map(|(x, _)| *x).collect());
    let rows = distinct(first.iter().map(|(_, y)| *y).collect());
    assert_eq!((cols.len(), rows.len()), (8, 3), "columns {cols:?} rows {rows:?}");
    // The row pitch is the 136 px cell + the 20 px row gap.
    assert_eq!(rows[1] - rows[0], 156, "rows {rows:?}");
    // The search row (the 36 px round buttons) is at y 114: the content starts 48 from the top.
    let buttons = sized(&boxes, 36, 36);
    assert!(buttons.iter().any(|(_, y)| *y == 114), "search row at y 114: {buttons:?}");
    // The track spans the area between the search row and the dots; every page fills from its
    // top: page one's three rows and page two's two rows start at the track's top.
    let (y0, y1) = track(&boxes);
    assert!(y0 >= 150 + 16, "the grid starts under the search row: {y0}");
    assert!(at_top(&rows, (y0, y1)), "page one at the top of {y0}..{y1}: {rows:?}");
    let rows_two = distinct(second.iter().map(|(_, y)| *y).collect());
    assert_eq!(rows_two.len(), 2, "{rows_two:?}");
    assert!(at_top(&rows_two, (y0, y1)), "page two at the top of {y0}..{y1}: {rows_two:?}");
    // The dots sit under the track, inside the content's bottom padding (800 − 56 − 16).
    let dots = sized(&boxes, 20, 8);
    assert_eq!(dots.len(), 1, "one active page dot: {dots:?}");
    assert!(y1 <= dots[0].1 && dots[0].1 + 8 <= 728, "the dots under the grid: {dots:?}");
}

#[test]
fn the_page_dots_follow_the_track() {
    let at = |page| shell_on(FixtureEnv::desktop(), (1280, 800), 40, "launcher-big", Some(page));
    let first = at((0, 2));
    let (active, other) = (sized(&first, 20, 8), sized(&first, 8, 8));
    assert_eq!((active.len(), other.len()), (1, 1), "two pages, two dots: {active:?} {other:?}");
    assert!(active[0].0 < other[0].0, "page one active: {active:?} {other:?}");
    let second = at((1, 2));
    let (active, other) = (sized(&second, 20, 8), sized(&second, 8, 8));
    assert!(active[0].0 > other[0].0, "page two active: {active:?} {other:?}");
}

#[test]
fn five_apps_are_one_row_at_the_top_left_on_one_page_with_one_dot() {
    let boxes = shell(5, "launcher-big");
    let tiles = sized(&boxes, 88, 88);
    assert_eq!(tiles.len(), 5, "{tiles:?}");
    let rows = distinct(tiles.iter().map(|(_, y)| *y).collect());
    assert_eq!(rows.len(), 1, "one row: {tiles:?}");
    assert!(at_top(&rows, track(&boxes)), "the row at the top, never in the middle: {rows:?}");
    // The five sit in the first five columns of a full page, from the left.
    let full = shell(40, "launcher-big");
    let cols =
        distinct(sized(&full, 88, 88).iter().filter(|(x, _)| *x < 1280).map(|(x, _)| *x).collect());
    let five = distinct(tiles.iter().map(|(x, _)| *x).collect());
    assert_eq!(five, cols[..5], "the first five columns: {five:?} of {cols:?}");
    // No second page: nothing of the grid reaches past the first page.
    let strip = boxes
        .iter()
        .position(|b| matches!(b.overflow, nexus_layout_types::Overflow::Scroll(_)))
        .expect("the paged grid");
    let root = boxes[strip].node_id;
    let past = boxes.iter().filter(|b| b.scroll_root == Some(root) && b.rect.x.0 >= 1280).count();
    assert_eq!(past, 0, "no second page");
    assert_eq!(sized(&boxes, 20, 8).len(), 1, "one dot on a single page");
    assert!(sized(&boxes, 8, 8).is_empty(), "and no other");
    let none = shell(0, "launcher-big");
    assert!(sized(&none, 88, 88).is_empty(), "no grid without apps");
}

#[test]
fn the_full_launcher_is_a_page_sheet_under_the_bar_and_the_taskbar() {
    with_shell(5, "launcher-big", |view| {
        let boxes = boxes_at(view, (1280, 800));
        let sheet = sheet(&boxes, (1280, 800));
        let taskbar = boxes
            .iter()
            .position(|b| b.rect.y.0 == 744 && b.rect.height.0 == 56 && b.visual.material.is_some())
            .expect("the taskbar");
        assert!(sheet < taskbar, "the taskbar's region comes after the sheet's");
        // A press on a bar pill reaches the pill, not the launcher; the pill paints over the
        // sheet.
        let nxir_tap = tap_symbol();
        let pills = bar_pills(view, &boxes);
        assert!(!pills.is_empty(), "the bar has pills");
        for (at, b) in &pills {
            assert!(*at > sheet, "the pill at {:?} paints over the sheet", b.rect);
        }
        for (id, r) in pills.iter().map(|(_, b)| (b.node_id, b.rect)) {
            let (x, y) = (r.x + FxPx::new(r.width.0 / 2), r.y + FxPx::new(r.height.0 / 2));
            let hit = nexus_dsl_runtime::interact::hit_scrolled(
                view.handlers(),
                &boxes,
                nxir_tap,
                x,
                y,
                &[],
                None,
            )
            .expect("a press on the bar lands");
            assert_eq!(hit.box_id, id, "the pill at {r:?} takes its press");
        }
    });
}

/// The touch fixtures: the sheet covers the screen to the bottom edge, its chrome rows are the
/// real bar and dock, the content keeps the previews' paddings, the dock is above the sheet.
#[test]
fn the_touch_sheet_reaches_the_bottom_and_the_dock_stays_above_it() {
    let cases = [
        ("tablet portrait", FixtureEnv::tablet("portrait"), (834, 1194), 122, (40, 20), Some(5)),
        ("tablet landscape", FixtureEnv::tablet("landscape"), (1194, 834), 122, (40, 20), None),
        ("phone", FixtureEnv::phone("portrait"), (390, 844), 114, (32, 16), None),
    ];
    for (name, device, (w, h), dock_rows, (pad_top, pad_bottom), cols) in cases {
        with_shell_on(device, 10, "launcher", None, |view| {
            let boxes = boxes_at(view, (w, h));
            let sheet = sheet(&boxes, (w, h));
            let at = |y: i32, height: i32| {
                boxes.iter().filter(|b| b.rect.y.0 == y && b.rect.height.0 == height).count()
            };
            assert!(at(0, 36) >= 2, "{name}: the bar spacer ends where the bar ends");
            let pills = bar_pills(view, &boxes);
            assert!(!pills.is_empty(), "{name}: the bar has pills");
            assert!(pills.iter().all(|(at, _)| *at > sheet), "{name}: the bar over the sheet");
            assert!(at(h - dock_rows, dock_rows) >= 2, "{name}: the dock spacer is the dock's box");
            let body = boxes[sheet..].iter().any(|b| b.rect.y.0 == 36 + pad_top);
            assert!(body, "{name}: the content starts {pad_top} under the bar");
            let dots = sized(&boxes, 20, 8);
            assert_eq!(dots.len(), 1, "{name}: one dot: {dots:?}");
            assert!(dots[0].1 + 8 <= h - dock_rows - pad_bottom, "{name}: dots {dots:?}");
            if let Some(cols) = cols {
                let xs = distinct(sized(&boxes, 88, 88).iter().map(|(x, _)| *x).collect());
                assert_eq!(xs.len(), cols, "{name}: measured columns {xs:?}");
            }
            // The dock above the sheet: its pill and its lifted nav row come later in box order.
            let pill = boxes[sheet + 1..]
                .iter()
                .position(|b| {
                    b.visual.material == Some(Material::Dock) && b.rect.y.0 >= h - dock_rows
                })
                .map(|i| i + sheet + 1)
                .unwrap_or_else(|| panic!("{name}: the dock pill"));
            let nav = boxes.iter().position(|b| b.lift).unwrap_or_else(|| panic!("{name}: nav"));
            assert!(sheet < pill && pill < nav, "{name}: sheet {sheet} < pill {pill} < nav {nav}");
            // A press on a nav circle reaches it.
            let tap = tap_symbol();
            let nav_rect = boxes[nav].rect;
            let circles: Vec<_> = view
                .handlers()
                .iter()
                .filter_map(|(id, _)| boxes.iter().find(|b| b.node_id == *id))
                .filter(|b| {
                    b.rect.y >= nav_rect.y
                        && b.rect.y + b.rect.height <= nav_rect.y + nav_rect.height
                        && b.rect.x >= nav_rect.x
                        && b.rect.x + b.rect.width <= nav_rect.x + nav_rect.width
                        && b.rect.width.0 > 0
                })
                .map(|b| (b.node_id, b.rect))
                .collect();
            assert!(circles.len() >= 3, "{name}: the nav circles {circles:?}");
            for (id, r) in circles {
                let (x, y) = (r.x + FxPx::new(r.width.0 / 2), r.y + FxPx::new(r.height.0 / 2));
                let hit = nexus_dsl_runtime::interact::hit_scrolled(
                    view.handlers(),
                    &boxes,
                    tap,
                    x,
                    y,
                    &[],
                    None,
                );
                assert_eq!(hit.map(|h| h.box_id), Some(id), "{name}: the nav circle at {r:?}");
            }
        });
    }
}

#[test]
fn the_compact_launcher_is_the_panel_with_a_four_column_grid_and_its_footer() {
    let boxes = shell(40, "launcher");
    let panels: Vec<_> = boxes
        .iter()
        .filter(|b| b.rect.width.as_i32() == 720 && b.rect.height.as_i32() == 520)
        .collect();
    assert!(!panels.is_empty(), "the 720×520 panel");
    let p = panels[0].rect;
    let (px, py) = (p.x.as_i32(), p.y.as_i32());
    assert_eq!(px, 280, "centred in 1280");
    assert_eq!(py + 520, 744 - 32, "32 px above the taskbar");
    let tiles: Vec<_> = sized(&boxes, 56, 56)
        .into_iter()
        .filter(|(x, y)| *x >= px && *x < px + 720 && *y >= py && *y < py + 520)
        .collect();
    let cols = distinct(tiles.iter().map(|(x, _)| *x).collect());
    assert_eq!(cols.len(), 4, "four columns: {cols:?}");
    // Head (36 + 16), section (14 + 12), the grid's 4 px, then the first tile row.
    let first_row = tiles.iter().map(|(_, y)| *y).min().unwrap();
    assert!(first_row >= py + 24 + 36 + 16 + 14 + 12 + 4, "the grid starts under the section row");
    // The footer's round buttons sit inside the panel, in its last 36 px.
    let footer: Vec<_> = sized(&boxes, 36, 36)
        .into_iter()
        .filter(|(x, y)| *x >= px && *x < px + 720 && *y >= py + 520 - 24 - 36 - 1)
        .collect();
    assert_eq!(
        distinct(footer.iter().map(|(x, _)| *x).collect()).len(),
        2,
        "settings and power: {footer:?}"
    );
    assert!(footer.iter().all(|(_, y)| *y + 36 <= py + 520 - 24 + 1), "inside the padding");
}

/// The visible lanes launch Images and Stash by their launcher tiles (`launch_images`,
/// `launch_stash`, the scenarios' `targets.toml`): with the system's five launchable apps in the
/// registry's order (calculator, chat, images, settings, stash) each point lies on its tile's
/// glyph — the third and the fifth.
#[test]
fn the_injectors_app_points_lie_on_their_launcher_tiles() {
    let boxes = shell(5, "launcher");
    let mut tiles = sized(&boxes, 56, 56);
    tiles.retain(|(x, y)| (280..1000).contains(x) && (192..712).contains(y));
    tiles.sort_unstable_by_key(|(x, y)| (*y, *x));
    tiles.dedup();
    assert_eq!(tiles.len(), 5, "five tiles: {tiles:?}");
    for (name, index) in [("launch_images", 2), ("launch_stash", 4)] {
        let (x, y) = tiles[index];
        let (px, py) = common::inject_point(name);
        assert!(
            (x..x + 56).contains(&px) && (y..y + 56).contains(&py),
            "{name} {px},{py} is not on tile {index} at {x},{y} (56 px)"
        );
    }
}

/// The operator on the board (2026-12-19): the launcher's "Apps suchen" field took no click and
/// showed no caret. A press on the field focuses it, in the compact and the full-screen launcher.
#[test]
fn a_press_on_the_launcher_search_focuses_it() {
    for panel in ["launcher", "launcher-big"] {
        let (focused, x, y) = with_shell(5, panel, |view| {
            let field = view.autofocus_box().expect("the field asks for the keyboard");
            let boxes = common::layout_boxes(view);
            let b = boxes.iter().find(|b| b.node_id == field).expect("field box");
            let (x, y) = (b.rect.x.0 + b.rect.width.0 / 2, b.rect.y.0 + b.rect.height.0 / 2);
            let at = |v: i32| nexus_layout_types::FxPx::new(v);
            (view.focus_text_at(&boxes, at(x), at(y), &[]).is_some(), x, y)
        });
        assert!(focused, "{panel}: the press focuses the search at {x},{y}");
    }
}

/// The tile preview lies over the windows (operator 2026-12-20: under a large window the
/// desktop's preview was hidden): the zone's pane is a lifted box, the rest of the band is not.
#[test]
fn the_tile_preview_pane_is_lifted_above_the_windows() {
    let lifted = |preview| {
        let device = FixtureEnv { tile_preview: preview, ..FixtureEnv::desktop() };
        let boxes = shell_on(device, (1280, 800), 3, "", None);
        let lifted: Vec<(i32, i32)> = boxes
            .iter()
            .filter(|b| b.lift)
            .map(|b| (b.rect.x.as_i32(), b.rect.width.as_i32()))
            .collect();
        lifted
    };
    let none = lifted("");
    let right = lifted("right-half");
    assert_eq!(right.len(), none.len() + 1, "one pane more: {right:?} over {none:?}");
    let pane = right.iter().find(|r| !none.contains(r)).expect("the pane");
    assert!(pane.0 >= 640 && pane.1 < 640, "the right half, lifted: {pane:?}");
}
