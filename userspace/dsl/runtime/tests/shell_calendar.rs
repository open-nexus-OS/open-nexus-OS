// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//! The REAL desktop-shell calendar panel (design artifacts: panels §5, CalendarView) fed the
//! host's months: compiles the shipped shell, opens the calendar and dispatches
//! `CalendarEvent::Month` as app-host's clock does (`probe/calendar.rs`) — a synthetic December
//! of five Monday-first weeks. Pins that the month is the host's, not an authored one: no day
//! before the event, then its 35 cells on 7 equal tracks in 5 rows, the title in the header and
//! today selected.

use nexus_dsl_runtime::{IdentityLocale, NoIo, Value, View};
use nexus_layout_types::{FxPx, LayoutNode};

/// The cells of a December whose 1st is a Tuesday: one fill day before, three after.
fn december(sym: &dyn Fn(&str) -> u32, today: u8) -> Value {
    let mut cells = Vec::new();
    let mut push = |cell: usize, day: u8, out: bool| {
        let mut fields = vec![
            (sym("cell"), Value::Int(cell as i64)),
            (sym("day"), Value::Int(i64::from(day))),
            (sym("label"), Value::Str(format!("{day}"))),
            (sym("out"), Value::Bool(out)),
            (sym("today"), Value::Bool(!out && day == today)),
        ];
        fields.sort_by_key(|(s, _)| *s);
        cells.push(Value::Record(fields));
    };
    push(0, 30, true);
    for day in 1..=31u8 {
        push(usize::from(day), day, false);
    }
    for day in 1..=3u8 {
        push(31 + usize::from(day), day, true);
    }
    Value::List(cells)
}

/// The box `width` wide (±3) that holds `left..right` — the month's grid.
fn grid_span(view: &View<'_>, left: i32, right: i32, width: i32) -> Option<(i32, i32)> {
    nexus_layout::LayoutEngine::new()
        .layout_with_viewport(
            view.scene(),
            FxPx::new(1280),
            Some(FxPx::new(800)),
            &nexus_text_baked::PreparedTexts::of(view.scene()),
        )
        .ok()?
        .boxes
        .iter()
        .map(|b| (b.rect.x.as_i32(), b.rect.x.as_i32() + b.rect.width.as_i32()))
        .find(|(x0, x1)| *x0 <= left && *x1 >= right && (x1 - x0 - width).abs() <= 3)
}

fn has_text(node: &LayoutNode, text: &str) -> bool {
    match node {
        LayoutNode::Text(t, _) => t.content.as_str() == text,
        LayoutNode::Stack(_, _, children) | LayoutNode::Grid(_, _, children) => {
            children.iter().any(|c| has_text(c, text))
        }
        _ => false,
    }
}

#[test]
fn the_calendar_shows_the_hosts_month_with_today_selected() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop-shell");
    let nxir = nexus_dsl_core::compile_project_dir(&root).expect("compiles");
    let device = nexus_dsl_runtime::FixtureEnv::desktop();
    let tokens = nexus_theme_tokens::BaseTokens;
    let symbols = nexus_dsl_runtime::Runtime::mount(&nxir).expect("runtime").symbols().to_vec();
    let sym = |n: &str| symbols.iter().position(|s| s == n).expect(n) as u32;
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let mut view = View::mount(&nxir, &tokens, &device, &locale).expect("mounts");
    view.run_initial_effects(&tokens, &device, &locale, &mut NoIo).expect("effects");
    let case = |view: &View<'_>, name: &str| {
        let found = view.runtime().event_cases_named(name);
        assert_eq!(found.len(), 1, "one `{name}` case");
        found[0]
    };
    let (panel, open) = case(&view, "SetPanel");
    view.dispatch(
        &tokens,
        &device,
        &locale,
        &mut NoIo,
        panel,
        open,
        vec![Value::Str("calendar".into())],
    )
    .expect("opens the calendar");
    let circles = |view: &View<'_>| {
        let boxes = nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                view.scene(),
                FxPx::new(1280),
                Some(FxPx::new(800)),
                &nexus_text_baked::PreparedTexts::of(view.scene()),
            )
            .expect("lays out")
            .boxes;
        // The desktop panel's 28 px day circles (`CalDay` sm), one per cell.
        let mut at: Vec<(i32, i32)> = boxes
            .iter()
            .filter(|b| {
                // Below the 36 px top bar, whose controls are 28 tall too.
                b.rect.width.as_i32() == 28
                    && b.rect.height.as_i32() == 28
                    && b.rect.y.as_i32() > 36
            })
            .map(|b| (b.rect.y.as_i32(), b.rect.x.as_i32()))
            .collect();
        at.sort_unstable();
        at.dedup();
        at
    };
    // Before the clock sends a month, the header's two 28 px chevrons are all there is.
    let header = circles(&view);
    assert_eq!(header.len(), 2, "no month before the clock sends one: {header:?}");

    let (cal, month) = case(&view, "Month");
    view.dispatch(
        &tokens,
        &device,
        &locale,
        &mut NoIo,
        cal,
        month,
        vec![Value::Int(1), Value::Str("Dezember 2026".into()), Value::Int(18), december(&sym, 18)],
    )
    .expect("the month arrives");
    let cells: Vec<(i32, i32)> =
        circles(&view).into_iter().filter(|c| !header.contains(c)).collect();
    assert_eq!(cells.len(), 35, "five weeks of seven: {cells:?}");
    let mut rows: Vec<i32> = cells.iter().map(|(y, _)| *y).collect();
    rows.dedup();
    assert_eq!(rows.len(), 5, "five rows: {rows:?}");
    let mut tracks: Vec<i32> = cells.iter().map(|(_, x)| *x).collect();
    tracks.sort_unstable();
    tracks.dedup();
    assert_eq!(tracks.len(), 7, "seven tracks: {tracks:?}");
    let steps: Vec<i32> = tracks.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps.iter().all(|s| (s - steps[0]).abs() <= 1), "the tracks are equal: {steps:?}");
    // Each day sits in the middle of its track, under its weekday letter: as far in from the
    // grid's left edge as the last one from its right edge, and not on the edge.
    let (left, right) = (tracks[0], tracks[6] + 28);
    let width = 7 * (tracks[6] - tracks[0]) / 6;
    let grid = grid_span(&view, left, right, width).expect("the month's grid box");
    let (inset_l, inset_r) = (left - grid.0, grid.1 - right);
    assert!((inset_l - inset_r).abs() <= 1, "centred: {inset_l} vs {inset_r} in {grid:?}");
    assert!(inset_l >= 4, "a day is not pushed to its track's edge: {inset_l} {tracks:?} {grid:?}");
    assert!(has_text(view.scene(), "Dezember 2026"), "the host's title heads the month");
    assert!(has_text(view.scene(), "18") && has_text(view.scene(), "31"));
    let state = |name: &str| view.runtime().field("CalStore", name).cloned();
    assert_eq!(state("calSel"), Some(Value::Int(18)), "today is selected");
    assert_eq!(state("calSelMonth"), Some(Value::Int(1)), "in today's month");
}
