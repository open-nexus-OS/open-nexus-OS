// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Images (TASK-0369 P5, RFC-0123 §7): the viewer's behaviour against a file service that
// answers the picture aggregate — the picker as the start, a tile's tap showing its picture,
// the facts a loaded picture brings, the zoom (steps, 1:1 following the window, the slider's
// two-way bind beside the buttons' exact values) and a refused file said in its place.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use nexus_dsl_runtime::{EffectHost, FixtureEnv, IdentityLocale, Value, View};
use nexus_layout::LayoutBox;
use nexus_layout_types::{FxPx, ShapeKind};

/// The file service: `list("pictures:")` answers the home's pictures, everything else fails.
struct Home {
    name: u32,
    picture: u32,
    size_text: u32,
    listed: usize,
}

impl Home {
    fn new(symbols: &[String]) -> Self {
        let sym = |name: &str| symbols.iter().position(|s| s == name).expect(name) as u32;
        Self { name: sym("name"), picture: sym("picture"), size_text: sym("sizeText"), listed: 0 }
    }
}

const PICTURES: [(&str, &str, &str); 3] = [
    ("/Bilder/Abendsee.jpg", "Abendsee.jpg", "125.1 KB"),
    ("/Bilder/Bergsee.jpg", "Bergsee.jpg", "39.4 KB"),
    ("/Bilder/Screenshots/Shot.png", "Shot.png", "1.2 MB"),
];

impl EffectHost for Home {
    fn call(&mut self, service: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        if (service, method) != ("files", "list") {
            return Err(u32::MAX);
        }
        assert_eq!(args.first(), Some(&Value::Str(String::from("pictures:"))));
        self.listed += 1;
        let rows = PICTURES
            .iter()
            .map(|(path, name, size)| {
                let mut fields = vec![
                    (self.name, Value::Str(String::from(*name))),
                    (self.picture, Value::Str(String::from(*path))),
                    (self.size_text, Value::Str(String::from(*size))),
                ];
                fields.sort_by_key(|(sym, _)| *sym);
                Value::Record(fields)
            })
            .collect();
        Ok(Value::List(rows))
    }
}

struct App<'a> {
    view: View<'a>,
    host: Home,
    symbols: Vec<String>,
    keys: Vec<u32>,
}

/// `(box, path, cover, zoom)` of every picture box.
fn pictures(boxes: &[LayoutBox]) -> Vec<(&LayoutBox, String, bool, u16)> {
    boxes
        .iter()
        .filter_map(|b| match b.visual.shape {
            ShapeKind::Picture { id, cover, zoom } => {
                let path = picture_store::with(|t| t.path(id).map(String::from))?;
                Some((b, path, cover, zoom))
            }
            _ => None,
        })
        .collect()
}

impl App<'_> {
    fn env(picture: (i32, i32, i32)) -> FixtureEnv {
        FixtureEnv { picture, ..FixtureEnv::desktop() }
    }

    fn texts(&self) -> Vec<String> {
        common::scene_texts(&self.view)
    }

    fn says(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t == text)
    }

    fn boxes(&self) -> Vec<LayoutBox> {
        common::layout_boxes(&self.view)
    }

    fn dispatch(&mut self, event: &str, case: &str) {
        self.dispatch_with(event, case, Vec::new());
    }

    fn dispatch_with(&mut self, event: &str, case: &str, payload: Vec<Value>) {
        let (symbols, keys) = (self.symbols.clone(), self.keys.clone());
        common::dispatch_with_keys(
            &mut self.view,
            &Self::env((0, 0, 0)),
            &mut self.host,
            &symbols,
            &keys,
            event,
            case,
            payload,
        );
    }

    /// A tap at the middle of `b`.
    fn tap(&mut self, b: &LayoutBox) {
        let boxes = self.boxes();
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        let (x, y) = (b.rect.x.0 + b.rect.width.0 / 2, b.rect.y.0 + b.rect.height.0 / 2);
        self.view
            .pointer(
                &nexus_theme_tokens::BaseTokens,
                &Self::env((0, 0, 0)),
                &locale,
                &mut self.host,
                &boxes,
                "Tap",
                FxPx::new(x),
                FxPx::new(y),
            )
            .expect("the tap dispatches");
    }

    /// The stage's picture box (the one that is not a thumbnail).
    fn stage(&self) -> Option<(LayoutBox, String, u16)> {
        let boxes = self.boxes();
        let shown = pictures(&boxes);
        shown
            .iter()
            .find(|(_, _, cover, _)| !cover)
            .map(|(b, p, _, z)| ((*b).clone(), p.clone(), *z))
    }

    /// Fires the stage image's `trigger` with the picture's facts as the host fills them.
    fn tell(&mut self, trigger: &str, picture: (i32, i32, i32)) {
        let (stage, _, _) = self.stage().expect("a picture is shown");
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        let fired = self
            .view
            .fire_on_box(
                &nexus_theme_tokens::BaseTokens,
                &Self::env(picture),
                &locale,
                &mut self.host,
                stage.node_id,
                trigger,
            )
            .expect("dispatches");
        assert!(fired.is_some(), "the stage image declares `on {trigger}`");
    }

    /// Picks the picture `path` in the open dialog.
    fn pick(&mut self, path: &str) {
        let boxes = self.boxes();
        let tile = pictures(&boxes)
            .into_iter()
            .find(|(_, p, cover, _)| *cover && p == path)
            .map(|(b, ..)| b.clone())
            .unwrap_or_else(|| panic!("the dialog shows a tile for {path}"));
        self.tap(&tile);
    }
}

fn with_images(f: impl FnOnce(&mut App<'_>)) {
    let bytes = common::compile("images");
    let symbols = common::program_symbols(&bytes);
    let keys = common::program_i18n_keys(&bytes);
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = App::env((0, 0, 0));
    let mut host = Home::new(&symbols);
    let view = {
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let mut view = View::mount(&bytes, &tokens, &device, &locale).expect("images mounts");
        view.run_initial_effects(&tokens, &device, &locale, &mut host).expect("lists");
        view
    };
    f(&mut App { view, host, symbols: symbols.clone(), keys: keys.clone() });
}

#[test]
fn the_picker_is_the_start_and_offers_the_homes_pictures() {
    with_images(|app| {
        assert_eq!(app.host.listed, 1, "the library is listed once, at mount");
        assert!(app.says("Open picture") && app.says("No picture open"), "{:?}", app.texts());
        for (_, name, size) in PICTURES {
            assert!(app.says(name) && app.says(size), "{name}: {:?}", app.texts());
        }
        let boxes = app.boxes();
        let tiles = pictures(&boxes);
        assert_eq!(tiles.len(), 3, "one thumbnail per picture");
        assert!(tiles.iter().all(|(b, _, cover, _)| *cover && b.rect.height.0 == 96));
        assert!(app.stage().is_none() && !app.says("100%"), "no picture, no zoom bar");
    });
}

#[test]
fn a_tile_shows_its_picture_and_load_brings_its_facts() {
    with_images(|app| {
        app.pick("/Bilder/Abendsee.jpg");
        let (stage, path, zoom) = app.stage().expect("the stage shows the picture");
        assert_eq!((path.as_str(), zoom), ("/Bilder/Abendsee.jpg", 100));
        assert!(stage.rect.width.0 > 400 && stage.rect.height.0 > 300, "{:?}", stage.rect);
        assert!(!app.says("Cancel"), "the dialog closed: {:?}", app.texts());
        assert!(app.says("Abendsee.jpg") && app.says("125.1 KB") && app.says("100%"));

        app.tell("Load", (4000, 3000, 520));
        assert!(app.says("4000 × 3000 · 125.1 KB"), "{:?}", app.texts());
        // The properties pane: where it lies, its pixels, megapixels to a tenth, its shape.
        app.dispatch_with("WindowEvent", "WinRight", vec![Value::Bool(true)]);
        for fact in ["Information", "/Bilder/Abendsee.jpg", "4000 × 3000", "12.0 MP", "Landscape"]
        {
            assert!(app.says(fact), "{fact}: {:?}", app.texts());
        }
        // The pane's preview is the same picture, filled into its box.
        let boxes = app.boxes();
        let previews = pictures(&boxes).into_iter().filter(|(_, _, cover, _)| *cover).count();
        assert_eq!(previews, 1);
    });
}

#[test]
fn the_buttons_name_exact_zooms_and_one_to_one_follows_the_window() {
    with_images(|app| {
        app.pick("/Bilder/Abendsee.jpg");
        app.tell("Load", (4000, 3000, 520));
        let zoom = |app: &App<'_>| app.stage().expect("shown").2;
        app.dispatch("ZoomEvent", "ZoomIn");
        assert_eq!(zoom(app), 125);
        app.dispatch("ZoomEvent", "ZoomIn");
        assert!(zoom(app) == 150 && app.says("150%"), "{:?}", app.texts());
        app.dispatch("ZoomEvent", "ZoomOut");
        app.dispatch("ZoomEvent", "ZoomOut");
        app.dispatch("ZoomEvent", "ZoomOut");
        assert_eq!(zoom(app), 75);
        for _ in 0..6 {
            app.dispatch("ZoomEvent", "ZoomOut");
        }
        assert_eq!(zoom(app), 25, "the range ends at 25");
        // 1:1 is the picture's own zoom — beyond the slider's range — and follows a resize.
        app.dispatch("ZoomEvent", "ZoomActual");
        assert!(zoom(app) == 520 && app.says("520%"), "{:?}", app.texts());
        app.tell("Change", (4000, 3000, 388));
        assert_eq!(zoom(app), 388, "the window changed size: 1:1 is another zoom");
        app.dispatch("ZoomEvent", "ZoomIn");
        assert_eq!(zoom(app), 400);
        app.tell("Change", (4000, 3000, 610));
        assert_eq!(zoom(app), 400, "a step left 1:1: the zoom stays");
        app.dispatch("ZoomEvent", "ZoomFit");
        assert_eq!(zoom(app), 100);
    });
}

#[test]
fn the_slider_sets_the_zoom_and_a_step_continues_from_it() {
    with_images(|app| {
        app.pick("/Bilder/Bergsee.jpg");
        app.tell("Load", (1600, 1067, 180));
        // The slider's track: the widest box of the zoom bar's 168 px cell.
        let boxes = app.boxes();
        let track = boxes
            .iter()
            .filter(|b| b.rect.width.0 == 160 && b.rect.height.0 <= 40)
            .min_by_key(|b| b.rect.height.0)
            .expect("the slider in its 168 px cell (4 px beside it)")
            .clone();
        // A tap three quarters along: 25 + 75 * 375 / 100.
        let boxes = app.boxes();
        let locale = IdentityLocale { symbols: &app.symbols, keys: &app.keys };
        let x = track.rect.x.0 + track.rect.width.0 * 3 / 4;
        let y = track.rect.y.0 + track.rect.height.0 / 2;
        app.view
            .pointer(
                &nexus_theme_tokens::BaseTokens,
                &App::env((0, 0, 0)),
                &locale,
                &mut app.host,
                &boxes,
                "Tap",
                FxPx::new(x),
                FxPx::new(y),
            )
            .expect("the bind writes");
        let zoom = app.stage().expect("shown").2;
        assert!((290..=320).contains(&zoom), "three quarters of 25..400: {zoom}");
        // A resize leaves the slider's zoom alone (no exact zoom is in force).
        app.tell("Change", (1600, 1067, 240));
        assert_eq!(app.stage().expect("shown").2, zoom);
        // A step continues from where the slider is: the next multiple of 25.
        app.dispatch("ZoomEvent", "ZoomIn");
        assert_eq!(app.stage().expect("shown").2, (zoom / 25 + 1) * 25);
    });
}

#[test]
fn a_refused_file_is_said_in_the_pictures_place() {
    with_images(|app| {
        app.pick("/Bilder/Screenshots/Shot.png");
        app.tell("Error", (0, 0, 0));
        assert!(app.says("This picture cannot be shown"), "{:?}", app.texts());
        assert!(app.stage().is_none() && !app.says("100%"), "no picture, no zoom bar");
        // Another picture can be opened: the picker lists afresh.
        app.dispatch("DialogEvent", "OpenPicker");
        assert_eq!(app.host.listed, 2);
        app.pick("/Bilder/Bergsee.jpg");
        assert_eq!(app.stage().expect("shown").1, "/Bilder/Bergsee.jpg");
    });
}

/// The boxes a window of `size` lays the app out in.
fn boxes_in(app: &App<'_>, size: (i32, i32)) -> Vec<LayoutBox> {
    nexus_layout::LayoutEngine::new()
        .layout_with_viewport(
            app.view.scene(),
            FxPx::new(size.0),
            Some(FxPx::new(size.1)),
            &nexus_text_baked::PreparedTexts::of(app.view.scene()),
        )
        .expect("lays out")
        .boxes
}

/// A tap at `at` (window coordinates) in a window of `size`.
fn tap_in(app: &mut App<'_>, size: (i32, i32), at: (i32, i32)) {
    let boxes = boxes_in(app, size);
    let locale = IdentityLocale { symbols: &app.symbols, keys: &app.keys };
    app.view
        .pointer(
            &nexus_theme_tokens::BaseTokens,
            &App::env((0, 0, 0)),
            &locale,
            &mut app.host,
            &boxes,
            "Tap",
            FxPx::new(at.0),
            FxPx::new(at.1),
        )
        .expect("the tap dispatches");
}

/// The visible lane runs two Images windows (the scenarios' `targets.toml`). The second is a
/// 900x580 window at 190,100 — the cascade's second place on a 1280x800 screen (windowd's
/// `the_second_window_of_the_images_size_starts_where_the_lane_presses`); the first is tiled
/// to the left half (640x708 under the 36 px bar). In each, the lane's point on the picker's
/// first picture shows that picture; in the second, `images_second_actual` then lies on the
/// zoom bar's 1:1. The first window's point lies left of the second window's edge.
#[test]
fn the_injectors_points_press_what_the_lane_names_in_both_windows() {
    const SECOND: (i32, i32, i32, i32) = (190, 100, 900, 580);
    const FIRST: (i32, i32, i32, i32) = (0, 36, 640, 708);
    let local = |name: &str, window: (i32, i32, i32, i32)| {
        let (x, y) = common::inject_point(name);
        (x - window.0, y - window.1)
    };
    for (name, window) in [("images_first_picture", SECOND), ("images_left_first_picture", FIRST)] {
        with_images(|app| {
            let size = (window.2, window.3);
            tap_in(app, size, local(name, window));
            let shown = app.stage().map(|(_, path, _)| path);
            assert_eq!(shown.as_deref(), Some(PICTURES[0].0), "{name} picks the first picture");
            if window == SECOND {
                app.tell("Load", (4000, 3000, 520));
                tap_in(app, size, local("images_second_actual", window));
                assert_eq!(app.stage().map(|s| s.2), Some(520), "the point lies on 1:1");
            }
        });
    }
    assert!(common::inject_point("images_left_first_picture").0 < SECOND.0);
}
