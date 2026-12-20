// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The visible lane's Stash round (RFC-0133; the scenarios' `targets.toml`): Stash launched from
// its launcher tile and tiled to the right half — a 640x708 window at 640,36 (windowd's
// `zone_frame`: the left half is 0,36,640,708, as the Images round presses it). There the lane
// presses the first row, the selection bar's Delete and the toast's Undo; this test proves each
// point lies on what the lane names, by the service call the press causes — the same call whose
// marker (`apphost: dsl svc files.trash ok`, `files.restore ok`) the lane waits for.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use nexus_dsl_runtime::interact::HandlerAction;
use nexus_dsl_runtime::{EffectHost, FixtureEnv, IdentityLocale, Value, View};
use nexus_layout_types::FxPx;

/// The right half of a 1280x800 desktop under the 36 px bar, above the 56 px taskbar.
const WINDOW: (i32, i32, i32, i32) = (640, 36, 640, 708);

/// The home's top folders as the file service lists them, name order (nxfsd's first-run seed).
const HOME: &[&str] = &["Audio", "Bilder", "Dokumente", "Downloads", "Papierkorb", "Videos"];

/// Records every service call and answers none (the listing's count, the summary): the test
/// reads which call a press caused, not what a file service would say.
#[derive(Default)]
struct Calls(Vec<(String, String, Vec<Value>)>);

impl EffectHost for Calls {
    fn call(&mut self, service: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        self.0.push((service.into(), method.into(), args.to_vec()));
        Err(1)
    }
}

impl Calls {
    /// The paths of the last `files.<method>` call, if one went out.
    fn paths_of(&self, method: &str) -> Option<Vec<String>> {
        let (_, _, args) = self.0.iter().rev().find(|(s, m, _)| s == "files" && m == method)?;
        let Some(Value::List(paths)) = args.first() else { return None };
        Some(
            paths
                .iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
        )
    }
}

struct Stash<'a> {
    view: View<'a>,
    device: FixtureEnv,
    symbols: &'a [String],
    keys: &'a [u32],
    calls: Calls,
}

impl Stash<'_> {
    fn sym(&self, name: &str) -> u32 {
        self.symbols.iter().position(|s| s == name).unwrap_or_else(|| panic!("symbol {name}"))
            as u32
    }

    /// A folder of the home as `svc.files.list` answers it (app-host `file_entry_record`).
    fn folder(&self, name: &str) -> Value {
        let text = |s: &str| Value::Str(String::from(s));
        let mut fields = vec![
            (self.sym("id"), text(name)),
            (self.sym("name"), text(name)),
            (self.sym("kind"), text("dir")),
            (self.sym("size"), Value::Int(0)),
            (self.sym("sizeText"), text("-")),
            (self.sym("icon"), text("mime:folder")),
            (self.sym("date"), text("12.12.2026")),
            (self.sym("path"), Value::Str(format!("/{name}"))),
            (self.sym("picture"), text("")),
        ];
        fields.sort_by_key(|(sym, _)| *sym);
        Value::Record(fields)
    }

    fn send(&mut self, (event, case): (&str, &str), payload: Vec<Value>) {
        let (e, c) = self
            .view
            .runtime()
            .event_case(event, case)
            .unwrap_or_else(|| panic!("stash declares `{event}::{case}`"));
        let tokens = nexus_theme_tokens::BaseTokens;
        let locale = IdentityLocale { symbols: self.symbols, keys: self.keys };
        self.view
            .dispatch(&tokens, &self.device, &locale, &mut self.calls, e, c, payload)
            .unwrap_or_else(|err| panic!("dispatch {case}: {err:?}"));
    }

    /// The page laid out at the lane's window size.
    fn layout(&self) -> Vec<nexus_layout::LayoutBox> {
        nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                self.view.scene(),
                FxPx::new(WINDOW.2),
                Some(FxPx::new(WINDOW.3)),
                &nexus_text_baked::measure_text::BakedTextMeasure,
            )
            .expect("lays out")
            .boxes
    }

    /// Where the taps that dispatch `event.case` lie `(x, y, w, h)` — with `first` as their
    /// first payload, when given.
    fn taps_of(&self, (event, case): (&str, &str), first: Option<&str>) -> Vec<[i32; 4]> {
        let boxes = self.layout();
        let (e, c) = self.view.runtime.event_case(event, case).expect("the case exists");
        let tap = self.symbols.iter().position(|s| s == "Tap").expect("Tap") as u32;
        let want = first.map(|p| Value::Str(p.to_string()));
        self.view
            .handlers()
            .iter()
            .filter(|(_, h)| {
                h.trigger == tap
                    && matches!(&h.action, HandlerAction::Dispatch { event, case, payload }
                        if *event == e && *case == c
                            && want.as_ref().is_none_or(|w| payload.first() == Some(w)))
            })
            .filter_map(|(id, _)| boxes.iter().find(|b| b.node_id == *id))
            .map(|b| {
                let r = &b.rect;
                [r.x.as_i32(), r.y.as_i32(), r.width.as_i32(), r.height.as_i32()]
            })
            .collect()
    }

    /// A press at the lane's display point `name`, in the window's coordinates.
    fn tap(&mut self, name: &str) {
        let (x, y) = common::inject_point(name);
        let boxes = self.layout();
        let tokens = nexus_theme_tokens::BaseTokens;
        let locale = IdentityLocale { symbols: self.symbols, keys: self.keys };
        self.view
            .pointer(
                &tokens,
                &self.device,
                &locale,
                &mut self.calls,
                &boxes,
                "Tap",
                FxPx::new(x - WINDOW.0),
                FxPx::new(y - WINDOW.1),
            )
            .unwrap_or_else(|err| panic!("{name}: the press dispatches: {err:?}"));
    }
}

/// Mounts Stash at the window's width class with the home listed.
fn with_listed_stash(f: impl FnOnce(&mut Stash<'_>)) {
    let bytes = common::compile("stash");
    let symbols = common::program_symbols(&bytes);
    let keys = common::program_i18n_keys(&bytes);
    let mut device = FixtureEnv::desktop();
    device.size_class = "regular";
    let tokens = nexus_theme_tokens::BaseTokens;
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let view = View::mount(&bytes, &tokens, &device, &locale).expect("stash mounts");
    let mut stash = Stash { view, device, symbols: &symbols, keys: &keys, calls: Calls::default() };
    let files: Vec<Value> = HOME.iter().map(|name| stash.folder(name)).collect();
    stash.send(("ListingEvent", "FilesLoaded"), vec![Value::List(files)]);
    f(&mut stash);
}

#[test]
fn the_lanes_stash_points_select_delete_and_undo() {
    with_listed_stash(|stash| {
        // The first row: one tap selects it (a folder opens on a second tap only).
        stash.tap("stash_first_row");
        assert_eq!(
            stash.calls.paths_of("summary"),
            Some(vec![String::from("/Audio")]),
            "stash_first_row selects the first entry"
        );
        // The selection bar's Delete sends the selection to the trash.
        stash.tap("stash_delete");
        assert_eq!(
            stash.calls.paths_of("trash"),
            Some(vec![String::from("/Audio")]),
            "stash_delete trashes the selection"
        );
        // The trash's toast: Undo restores what the batch moved.
        stash.send(
            ("OpsEvent", "Trashed"),
            vec![
                Value::Int(1),
                Value::Int(0),
                Value::List(vec![Value::Str("/Papierkorb/Audio".into())]),
            ],
        );
        stash.tap("stash_undo");
        assert_eq!(
            stash.calls.paths_of("restore"),
            Some(vec![String::from("/Papierkorb/Audio")]),
            "stash_undo restores the trashed entry"
        );
    });
}

/// The board (2026-12-20): a branch with several children is a COLUMN (the runtime's `emit`
/// wraps them), so a bar's `if` holding Verschieben and Kopieren stood them one over the other.
/// Each bar's items stand in one row, left to right.
#[test]
fn the_bars_items_stand_side_by_side() {
    fn one_row(name: &str, items: &[Vec<[i32; 4]>]) {
        let rects: Vec<[i32; 4]> =
            items.iter().map(|r| *r.first().expect("every item is drawn")).collect();
        assert!(
            rects.windows(2).all(|p| p[0][1] == p[1][1] && p[0][0] + p[0][2] <= p[1][0]),
            "{name}: one row, left to right: {rects:?}"
        );
    }
    with_listed_stash(|stash| {
        stash.tap("stash_first_row");
        let selection = [
            stash.taps_of(("OpsEvent", "ClipStart"), Some("move")),
            stash.taps_of(("OpsEvent", "ClipStart"), Some("copy")),
            stash.taps_of(("OpsEvent", "TrashSel"), None),
        ];
        one_row("the selection bar", &selection);
        // In the trash: Wiederherstellen beside Endgültig löschen.
        stash.send(("NavEvent", "NavPick"), vec![Value::Str("nav.trash".into())]);
        let entry = stash.folder("Papierkorb/Alt");
        stash.send(("ListingEvent", "FilesLoaded"), vec![Value::List(vec![entry])]);
        stash.send(("SelectionEvent", "Pick"), vec![Value::Str("/Papierkorb/Alt".into())]);
        let trash = [
            stash.taps_of(("OpsEvent", "RestoreSel"), None),
            stash.taps_of(("SelectionEvent", "ConfirmPurge"), None),
        ];
        one_row("the trash bar", &trash);
    });
}

/// A picture file's row shows its thumbnail beside its name (board, 2026-12-20: the list's mini
/// preview was broken after the selection's rework): one 28 px picture box naming the file.
#[test]
fn a_picture_rows_thumbnail_is_a_picture_box_beside_its_name() {
    with_listed_stash(|stash| {
        let text = |s: &str| Value::Str(String::from(s));
        let mut fields = vec![
            (stash.sym("id"), text("see.png")),
            (stash.sym("name"), text("see.png")),
            (stash.sym("kind"), text("file")),
            (stash.sym("size"), Value::Int(2048)),
            (stash.sym("sizeText"), text("2 KB")),
            (stash.sym("icon"), text("mime:image-png")),
            (stash.sym("date"), text("12.12.2026")),
            (stash.sym("path"), text("/Bilder/see.png")),
            (stash.sym("picture"), text("/Bilder/see.png")),
        ];
        fields.sort_by_key(|(sym, _)| *sym);
        stash.send(("ListingEvent", "FilesLoaded"), vec![Value::List(vec![Value::Record(fields)])]);
        let boxes = stash.layout();
        let shown: Vec<_> = boxes
            .iter()
            .filter_map(|b| match b.visual.shape {
                nexus_layout_types::ShapeKind::Picture { id, .. } => Some((
                    b.rect.width.as_i32(),
                    b.rect.height.as_i32(),
                    picture_store::with(|t| t.path(id).map(String::from)),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(shown, [(28, 28, Some(String::from("/Bilder/see.png")))], "{shown:?}");
    });
}
