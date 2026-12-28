// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// A window's width against its texts (TASK-0145B P1, RFC-0057 "Text preparation contract"), on the
// real pages: a window dragged over every width prepares no text and lays out what a fresh layout
// does; which texts wrap at the size an app opens with, in the baked English and in the German
// pack. The services answer with made-up data; what a page says when one does not answer is
// a page too.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::pages::{App, Page, APPS, CHAT, SECTIONS};
use nexus_dsl_runtime::FixtureEnv;
use nexus_layout::LayoutBox;
use nexus_layout_types::{LayoutNode, MeasureText};
use nexus_text_baked::measure_text::BakedTextMeasure;
use nexus_text_baked::PreparedTexts;

/// The widths of the sweep: every seventh, and the size classes' borders with their neighbours.
fn widths() -> Vec<i32> {
    let borders = [639, 640, 641, 1023, 1024, 1025, 1920];
    let mut widths: Vec<i32> = (480..=1920).step_by(7).chain(borders).collect();
    widths.sort_unstable();
    widths.dedup();
    widths
}

/// A window dragged from 480 to 1920 px and back, over the chat's and Settings' real pages: at
/// every width the boxes are a fresh layout's, no text is measured inside the pass, and one is
/// prepared only where a border shows a page of another size class for the first time. A text of
/// several lines has room for all of them.
#[test]
fn a_resize_prepares_no_text_and_equals_a_fresh_layout() {
    let chat = CHAT.iter().map(|page| ("chat", 780, page));
    let pages: Vec<_> = chat.chain(SECTIONS.iter().map(|page| ("settings", 620, page))).collect();
    // Four pages at a time: one after another they take minutes in a debug build.
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(&(app, height, page)) =
                    pages.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    sweep(app, height, page);
                }
            });
        }
    });
}

/// The texts of several lines among `boxes`, each in a box as high as its lines.
fn wrapped_with_room(
    app: &App,
    boxes: &[LayoutBox],
    store: &PreparedTexts,
    at: &str,
) -> Vec<String> {
    let mut wrapped = Vec::new();
    let mut ends = Vec::new();
    for (i, node) in common::numbered(app.view.scene()).into_iter().enumerate() {
        let LayoutNode::Text(node, _) = node else { continue };
        let Some(b) = boxes.get(i).filter(|b| b.text_px.is_none()) else { continue };
        let (width, words) = (b.rect.width, node.content.as_str());
        store.line_ends(words, &node.style, width, node.max_lines, &mut ends);
        if ends.len() > 1 {
            wrapped.push(words.to_string());
            let line = BakedTextMeasure::line_box(&node.style) as i32;
            let height = ends.len() as i32 * line;
            assert_eq!(b.rect.height.0, height, "{at}: {words:?} in {} px", width.0);
        }
    }
    wrapped
}

fn sweep(app: &str, height: i32, &(page, steps): &Page) {
    let mut class = common::window_device(480).size_class;
    let mut opened = App::open(app, common::window_device(480), true);
    steps.iter().for_each(|step| opened.send(*step));
    let mut store = PreparedTexts::of(opened.view.scene());
    let mut most = store.take_counts();
    assert!(most.prepared > 0, "{app} {page} has texts");
    // The fresh layout of every width, made on the way up: the page is the same on the way back.
    let mut fresh: Vec<(i32, Vec<LayoutBox>)> = Vec::new();
    let mut seen = vec![class];
    let mut wraps: BTreeMap<String, (i32, usize)> = BTreeMap::new();
    let up = widths();
    for (n, width) in up.iter().chain(up.iter().rev()).copied().enumerate() {
        let at = format!("{app} · {page} at {width}");
        let device = common::window_device(width);
        let mut first = false;
        if device.size_class != class {
            class = device.size_class;
            first = !seen.contains(&class);
            seen.push(class);
            opened.resize_class(device);
        }
        store.sync(opened.view.scene());
        let synced = store.take_counts();
        assert!(first || synced.prepared == 0, "{at}: {synced:?}");
        let boxes = opened.boxes((width, height), &store);
        let laid = store.take_counts();
        assert_eq!((laid.prepared, laid.walked), (0, 0), "{at}: measured in the pass");
        most.bytes = most.bytes.max(laid.bytes);
        most.entries = most.entries.max(laid.entries);
        if n < up.len() {
            let new = PreparedTexts::of(opened.view.scene());
            fresh.push((width, opened.boxes((width, height), &new)));
        }
        let (of, expected) = &fresh[n.min(2 * up.len() - 1 - n)];
        assert!(*of == width && boxes == *expected, "{at}: not the boxes of a fresh layout");
        for text in wrapped_with_room(&opened, &boxes, &store, &at) {
            let widest = wraps.entry(text).or_insert((width, 0));
            *widest = (widest.0.max(width), widest.1 + 1);
        }
    }
    println!("[resize] {app} · {page}: store bytes={} entries={}", most.bytes, most.entries);
    for (text, (widest, _)) in &wraps {
        println!("[resize]   {app} · {page} wraps up to {widest}: {text:.60}");
    }
    assert!(page != "thread" || !wraps.is_empty(), "a message wraps");
    assert!(most.bytes <= 64 * 1024, "{app} {page}: the store holds {} B", most.bytes);
}

/// Lists every text that wraps at the default window size, once per app: `app · page · text ·
/// box width · natural width · lines`. It asserts that it saw the pages; the list is for reading.
#[test]
fn the_wrap_census() {
    let (mut listed, mut looked) = (0, 0);
    for (app, size, pages) in APPS {
        let mut seen = std::collections::BTreeSet::new();
        for german in [false, true] {
            for (page, steps) in pages {
                let device = match app {
                    "desktop-shell" | "greeter" | "ime-ui" => FixtureEnv::desktop(),
                    _ => common::window_device(size.0),
                };
                let mut opened = App::open(app, device, german);
                steps.iter().for_each(|step| opened.send(*step));
                let store = PreparedTexts::of(opened.view.scene());
                let boxes = opened.boxes(size, &store);
                for (i, node) in common::numbered(opened.view.scene()).into_iter().enumerate() {
                    let LayoutNode::Text(node, _) = node else { continue };
                    looked += 1;
                    let Some(b) = boxes.iter().find(|b| b.node_id == i + 1) else { continue };
                    let mut style = node.style.clone();
                    style.font_size = b.text_px.unwrap_or(style.font_size);
                    let handle = store.prepare(&node.content, &style);
                    let laid = store.layout_lines(&handle, b.rect.width, node.max_lines);
                    let words = node.content.as_str();
                    if laid.lines.len() > 1 && seen.insert(words.to_string()) {
                        listed += 1;
                        let short: String = words.chars().take(40).collect();
                        println!(
                            "[wrap] {app} · {page}{} · {short} · {} · {} · {}",
                            if german { " (de)" } else { "" },
                            b.rect.width.0,
                            laid.natural_width.0,
                            laid.lines.len()
                        );
                    }
                }
                assert_eq!(store.take_counts().walked, 0, "{app} {page}: a text was not prepared");
            }
        }
    }
    println!("[wrap] {listed} texts wrap of {looked} looked at");
    assert!(looked > 1000, "the pages are not there: {looked} texts");
}
