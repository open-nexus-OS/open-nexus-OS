// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Tests of the prepared texts: a line's width is the pen's, one line stays what it was, where a
//! long text breaks, what the store keeps and what it lets go.

use super::*;
use crate::breaks::is_gap;
use crate::measure;
use alloc::string::{String, ToString};
use alloc::vec;
use nexus_layout_types::{
    FlexItem, FontWeight, LineHeight, Stack, TextContent, TextInputNode, TextNode, VisualStyle,
};

fn style(px: i32, weight: FontWeight, milli_em: i16, tabular: bool) -> TextStyle {
    TextStyle {
        font_size: FxPx::new(px),
        font_weight: weight,
        line_height: LineHeight::Absolute(FxPx::new(20)),
        tracking_milli_em: milli_em,
        tabular,
        ..TextStyle::default()
    }
}

fn body() -> TextStyle {
    style(14, FontWeight::Normal, 0, false)
}

fn text(content: &str, style: &TextStyle) -> LayoutNode {
    let node = TextNode {
        id: None,
        content: TextContent::new(content),
        style: style.clone(),
        item: FlexItem::default(),
        max_lines: None,
        min_width: None,
        max_width: None,
    };
    LayoutNode::Text(node, VisualStyle::default())
}

fn page(children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode::Stack(Stack::default(), VisualStyle::default(), children)
}

fn width_of(text: &str, style: &TextStyle) -> i32 {
    let (font, tracking) = (BakedTextMeasure::font(style), BakedTextMeasure::tracking(style));
    measure(text.chars(), font, tracking) as i32
}

/// The laid-out lines `(text, width)` of `content`, checked against what the painter is told.
fn lay(content: &str, style: &TextStyle, width: i32, max: Option<u32>) -> Vec<(String, i32)> {
    let store = PreparedTexts::of(&text(content, style));
    let handle = store.prepare(&TextContent::new(content), style);
    let laid = store.layout_lines(&handle, FxPx::new(width), max);
    assert_eq!(laid.natural_width.0, width_of(content, style), "natural width of {content:?}");
    let size = store.lines_size(&handle, FxPx::new(width), max);
    let widest = laid.lines.iter().map(|l| l.width).max().unwrap_or(FxPx::new(width));
    assert_eq!(size, (widest, laid.lines.iter().fold(FxPx::ZERO, |sum, l| sum + l.height)));
    assert_eq!(store.take_counts().walked, 0, "{content:?} was prepared");
    let mut ends = Vec::new();
    store.line_ends(content, style, FxPx::new(width), max, &mut ends);
    let drawn: Vec<&str> = lines(content, &ends).collect();
    let ranges: Vec<&str> = laid.lines.iter().map(|l| &content[l.text_range.clone()]).collect();
    if max != Some(0) {
        assert_eq!(drawn, ranges, "painter and layout break {content:?} at {width} alike");
    }
    laid.lines.iter().map(|l| (content[l.text_range.clone()].to_string(), l.width.0)).collect()
}

fn broken(content: &str, width: i32) -> Vec<String> {
    lay(content, &body(), width, None).into_iter().map(|(line, _)| line).collect()
}

const CORPUS: [&str; 14] = [
    "Handgloves",
    "The quick brown fox jumps over the lazy dog, twice in a row.",
    "AVATAR To Wave Ty AV. Yo-yo LT we-ll PA",
    "10:45 11:11 1,234,567.89 to 7,111 in 24 h",
    "Größe ändern: Übermäßig schöne Überschrift für ein Fenster",
    "a b c d e f g h i j k l m n o p q r s t u v w x y z",
    "Donaudampfschifffahrtsgesellschaftskapitänsmütze",
    "see /home/user/a/very/long/path/without/any/space/in/it.txt now",
    "well-known state-of-the-art 3-4 a- -b x-1",
    "  two leading  and   many    gaps   ",
    "first line\nsecond line is longer\n\nfourth",
    "no\u{a0}break here\u{a0}but there and 5\u{a0}km",
    "日本語のテキスト と한국어 텍스트 mixed with Latin AVA",
    "zero\u{200b}width\u{200b}space",
];

/// The invariant of the store: a width from an entry is what a fresh pen measures over exactly
/// that line's characters — every face, tracking, figure width and box.
#[test]
fn a_line_measures_as_the_pen_draws_it() {
    let mut wrapped = 0;
    for face in FontSize::ALL {
        for tracking in [
            Tracking::NONE,
            Tracking::em(10),
            Tracking::em(60),
            Tracking::em(-20),
            Tracking::NONE.tabular(),
            Tracking::em(-20).tabular(),
        ] {
            let key = Key { face, tracking, white_space: WhiteSpace::Normal };
            for content in CORPUS {
                let mut store = PreparedTexts::new();
                store.stamp = 1;
                store.keep(content, key, false);
                let entry = &store.entries[0];
                let natural = measure(content.chars(), face, tracking) as i32;
                assert_eq!(entry.natural(), natural);
                for limit in (1..=12).map(|i| natural * i / 12).chain([1, 40, 111, 240]) {
                    if !entry.wraps(limit, None) {
                        continue;
                    }
                    let mut next = 0;
                    entry.run().break_lines(limit, None, |line| {
                        wrapped += 1;
                        assert_eq!(line.start, next, "no byte is skipped or drawn twice");
                        assert!(line.next > line.start, "a line takes something");
                        next = line.next;
                        let drawn = &content[line.start as usize..line.end as usize];
                        let gap = &content[line.end as usize..line.next as usize];
                        assert!(gap.chars().all(is_gap), "{gap:?} is not drawn");
                        let own = measure(drawn.chars(), face, tracking) as i32;
                        assert_eq!(line.width, own, "{face:?} {tracking:?} {limit} {drawn:?}");
                        assert!(
                            own <= limit || drawn.chars().count() == 1,
                            "{drawn:?} is {own} px in {limit}"
                        );
                    });
                    assert_eq!(next as usize, content.len(), "the lines are the whole text");
                }
            }
        }
    }
    assert!(wrapped > 50_000, "only {wrapped} lines compared");
}

/// `NoWrap`, a single allowed line and every text that fits keep the one line they had: the
/// natural width capped by the box, the style's line box.
#[test]
fn one_line_is_what_it_was() {
    let nowrap = TextStyle { white_space: WhiteSpace::NoWrap, ..body() };
    for content in CORPUS.into_iter().chain([""]) {
        let natural = width_of(content, &body());
        for width in [0, 1, natural / 2, natural - 1, natural, natural + 1, 4000] {
            let was = vec![(content.to_string(), natural.min(width.max(1)))];
            assert_eq!(lay(content, &nowrap, width, None), was, "NoWrap at {width}");
            assert_eq!(lay(content, &body(), width, Some(1)), was, "one line at {width}");
            if natural <= width {
                assert_eq!(lay(content, &body(), width, None), was, "fits {width}");
                assert_eq!(lay(content, &body(), width, Some(3)), was, "fits {width}");
            }
        }
        assert!(lay(content, &body(), 4000, Some(0)).is_empty());
    }
    // The line box is the style's, whatever the entry was prepared with.
    let store = PreparedTexts::of(&text("Ansicht", &body()));
    let tall = TextStyle { line_height: LineHeight::Absolute(FxPx::new(33)), ..body() };
    let handle = store.prepare(&TextContent::new("Ansicht"), &tall);
    assert_eq!(store.layout_lines(&handle, FxPx::new(400), None).lines[0].height.0, 33);
    assert_eq!(store.take_counts().walked, 0, "a line height is no new text");
}

#[test]
fn a_long_text_breaks_into_lines() {
    let at = |s: &str| width_of(s, &body());
    // Behind a run of spaces, and the run is not drawn.
    assert_eq!(broken("one two   three", at("one two")), ["one two", "three"]);
    // Behind a hyphen between two letters — not between digits, not before one.
    assert_eq!(broken("state-of-art", at("state-of-")), ["state-of-", "art"]);
    assert_eq!(broken("ab 12-34", at("ab 12-3")), ["ab", "12-34"]);
    // At a zero-width space.
    assert_eq!(broken("zero\u{200b}width", at("width")), ["zero", "width"]);
    // Always at a newline; an empty line stays.
    assert_eq!(broken("a\nb\n\nc and more", at("c and more")), ["a", "b", "", "c and more"]);
    // Never at a no-break space.
    assert_eq!(broken("in 5\u{a0}km", at("5\u{a0}km")), ["in", "5\u{a0}km"]);
    // A word wider than the line breaks inside, on a line of its own; the rest goes on.
    let lines = broken("a wwwwwwwwww b", at("wwww"));
    assert_eq!(lines, ["a", "wwww", "wwww", "ww b"]);
    // Spaces behind the text alone do not make a second line.
    assert_eq!(broken("one two     ", at("one two")), ["one two"]);
    // A box of no width takes a glyph a line and ends.
    assert_eq!(broken("ab c", 0), ["a", "b", "c"]);
    // Only the word broken inside is walked by the pen again.
    let store = PreparedTexts::of(&text("a wwwwwwwwww b", &body()));
    let handle = store.prepare(&TextContent::new("a wwwwwwwwww b"), &body());
    let _ = store.layout_lines(&handle, FxPx::new(at("wwww")), None);
    let counts = store.take_counts();
    assert_eq!((counts.prepared, counts.walked, counts.walked_words), (1, 0, 1));
}

#[test]
fn max_lines_ends_in_one_cut_line() {
    let content = "one two three four five six";
    let width = width_of("three", &body());
    let free = lay(content, &body(), width, None);
    assert!(free.len() > 3);
    // The second line runs to the end of the text and is as wide as its box: the painter's
    // ellipsis cut is the one place that shortens it.
    let two = lay(content, &body(), width, Some(2));
    assert_eq!(two, [free[0].clone(), ("two three four five six".into(), width)]);
    let rest = &two[1].0;
    let (font, tracking) = (BakedTextMeasure::font(&body()), Tracking::NONE);
    assert!(crate::ellipsis_cut(rest, font, tracking, width as u32).1, "the rest is cut");
    // As many lines as the text needs: nothing is cut.
    assert_eq!(lay(content, &body(), width, Some(free.len() as u32)), free);
    assert_eq!(lay(content, &body(), width, Some(64)), free);
}

#[test]
fn a_miss_in_the_pass_is_one_direct_line_and_is_counted() {
    let content = "never prepared, and wider than its box";
    let store = PreparedTexts::new();
    let handle = store.prepare(&TextContent::new(content), &body());
    assert_eq!(store.measure_width(&handle).0, width_of(content, &body()));
    let laid = store.layout_lines(&handle, FxPx::new(50), None);
    assert_eq!((laid.lines.len(), laid.lines[0].width.0, laid.lines[0].height.0), (1, 50, 20));
    let mut ends = vec![7];
    store.line_ends(content, &body(), FxPx::new(50), None, &mut ends);
    assert!(ends.is_empty(), "the painter draws the one line the layout made");
    let counts = store.take_counts();
    assert_eq!((counts.walked, counts.prepared, counts.entries), (1, 0, 0), "never stored");
    assert_eq!(store.take_counts().walked, 0, "counted once");
}

fn names(store: &PreparedTexts, s: &str) -> bool {
    let key = Key::of(&body());
    store.find(key.hash(s), &key, s).is_some()
}

#[test]
fn the_store_keeps_what_the_scene_names_and_retains_by_bytes() {
    let mut store = PreparedTexts::new();
    // Below the bound everything stays, and a page that comes back prepares nothing.
    store.sync(&page(vec![text("first page", &body())]));
    store.sync(&page(vec![text("second page", &body())]));
    assert_eq!(store.take_counts().prepared, 2);
    store.sync(&page(vec![text("first page", &body())]));
    assert_eq!(store.take_counts().prepared, 0);

    // A scene larger than the bound is held whole; the unseen go, the oldest first.
    let big = |i: usize| alloc::format!("{i} {}", "word ".repeat(1500));
    let half: Vec<LayoutNode> = (0..4).map(|i| text(&big(i), &body())).collect();
    store.sync(&page(half));
    assert!(names(&store, "first page") && names(&store, "second page"));
    let mut both: Vec<LayoutNode> = (4..12).map(|i| text(&big(i), &body())).collect();
    both.push(text("first page", &body()));
    store.sync(&page(both));
    assert!(store.take_counts().bytes > RETAIN_BYTES);
    assert!((4..12).all(|i| names(&store, &big(i))), "the scene's own never go");
    assert!(names(&store, "first page"), "named again, so it is not old");
    assert!(!names(&store, "second page"), "the oldest unseen went");
    // Back below the bound: what is left of the large page is retained up to it, no further.
    store.sync(&text("small", &body()));
    let held: usize = store.entries.iter().map(Entry::bytes).sum();
    assert!(held <= RETAIN_BYTES && held > RETAIN_BYTES / 2, "retained {held} B");
    assert!(names(&store, "small"));

    // What was typed goes with the scene that showed it.
    let typed = TextInputNode {
        content: TextContent::new("typed words"),
        style: body(),
        ..TextInputNode::default()
    };
    store.sync(&LayoutNode::TextInput(typed, VisualStyle::default()));
    assert!(names(&store, "typed words"));
    store.sync(&text("small", &body()));
    assert!(!names(&store, "typed words"));
}

#[test]
fn text_fit_prepares_every_face_of_its_ladder() {
    let fit = TextFit { pct: 50, min: FxPx::new(11), max: FxPx::new(44) };
    let key = text("1234567890", &body());
    let stack = Stack { text_fit: Some(fit), ..Stack::default() };
    let store = PreparedTexts::of(&LayoutNode::Stack(stack, VisualStyle::default(), vec![key]));
    for px in 11..=44 {
        let style = TextStyle { font_size: FxPx::new(px), ..body() };
        let _ = store.prepare(&TextContent::new("1234567890"), &style);
    }
    assert_eq!(store.take_counts().walked, 0);
}

/// Two contents on one hash are two entries, each found by its own bytes.
#[test]
fn test_reject_a_hash_collision_as_a_hit() {
    let (hash, key) = (42, Key::of(&body()));
    let mut store = PreparedTexts::new();
    store.stamp = 1;
    store.keep_hashed(hash, "short", key, false);
    assert_eq!(store.find(hash, &key, "a much longer text"), None);
    store.keep_hashed(hash, "a much longer text", key, false);
    assert_eq!(store.entries.len(), 2);
    let other = Key { tracking: Tracking::em(60), ..key };
    assert_eq!(store.find(hash, &other, "short"), None, "another tracking is another entry");
    for content in ["short", "a much longer text"] {
        let at = store.find(hash, &key, content).expect("its own entry");
        assert_eq!(&*store.entries[at].text, content);
        assert_eq!(store.entries[at].natural(), width_of(content, &body()));
    }
}

/// A host that showed a secret: whatever leaves the screen leaves the store.
#[test]
fn test_reject_a_shown_secret_outlasts_its_showing() {
    let shown = |words: &str| text(words, &body());
    let mut store = PreparedTexts::new();
    store.sync(&shown("a page left"));
    store.sync(&shown("shown words"));
    assert!(names(&store, "a page left"), "an ordinary host retains");
    store.keep_only_shown();
    store.sync(&shown("shown words"));
    assert!(names(&store, "shown words") && !names(&store, "a page left"));
    store.sync(&shown("hidden"));
    assert!(!names(&store, "shown words"));
    assert_eq!(store.take_counts().entries, 1);
}
