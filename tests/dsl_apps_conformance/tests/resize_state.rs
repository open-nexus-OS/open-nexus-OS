// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// What a window's width must not touch (TASK-0145B P2): a window dragged over both borders of the
// size classes (640, 1024) and back shows another page on the way, and the same one at the end —
// what was opened, picked and typed is there, no pane lies over the content that nobody opened,
// and no service is asked for it again. Every app, every page.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::pages::{App, Page, APPS};
use nexus_dsl_runtime::{follow, Value};
use nexus_text_baked::PreparedTexts;

const TYPED: &str = "Harbour 7";

/// Across both borders, and back to where it began.
const WIDTHS: [i32; 5] = [1100, 800, 500, 800, 1100];

/// One page, opened wide, its first field filled, dragged over the borders and back.
fn crosses(app: &str, &(page, steps): &Page, typed: &AtomicUsize) {
    let mut opened = App::open(app, common::window_device(WIDTHS[0]), true);
    steps.iter().for_each(|step| opened.send(*step));
    let laid = |app: &App, width| app.boxes((width, 620), &PreparedTexts::of(app.view.scene()));
    let boxes = laid(&opened, WIDTHS[0]);
    let empty = opened.view.scene().clone();
    if opened.types(&boxes, TYPED) {
        typed.fetch_add(1, Ordering::Relaxed);
        assert!(empty != *opened.view.scene(), "{app} · {page}: the field shows what was typed");
    }
    let asked = opened.host.asked;
    let mut seen = vec![(opened.device.size_class, opened.view.scene().clone())];
    // Every scroll container of the wide page, followed from page to page as app-host does.
    let wide = opened.view.scroll_places().to_vec();
    let mut followed: Vec<_> = wide.iter().map(|place| Some(*place)).collect();
    let mut before = wide.clone();
    for width in WIDTHS.into_iter().skip(1) {
        let at = format!("{app} · {page} at {width}");
        opened.resize_class(common::window_device(width));
        assert!(!laid(&opened, width).is_empty(), "{at}");
        let class = opened.device.size_class;
        match seen.iter().find(|(of, _)| *of == class) {
            Some((_, scene)) => assert!(scene == opened.view.scene(), "{at}: another page"),
            None => seen.push((class, opened.view.scene().clone())),
        }
        let now = opened.view.scroll_places().to_vec();
        for place in &mut followed {
            let id = place.as_ref().and_then(|was| follow(was, &before, &now));
            *place = id.and_then(|id| now.iter().find(|p| p.box_id == id).copied());
        }
        before = now;
    }
    assert_eq!(opened.host.asked, asked, "{app} · {page}: a width asked a service");
    for (was, is) in wide.iter().zip(&followed) {
        assert!(is.is_none_or(|is| is == *was), "{app} · {page}: a scroll place moved to another");
    }
    // A sidebar goes with a narrow window, and its place with it; the content stays.
    let kept = followed.iter().flatten().count();
    assert!(wide.is_empty() || kept > 0, "{app} · {page}: the content lost its place");
    println!("[state] {app} · {page}: {kept} of {} scroll places kept", wide.len());
}

#[test]
fn every_page_keeps_its_state_across_both_borders() {
    // The shell, the greeter and the keyboard have the screen: nobody drags them.
    let windows = APPS.iter().filter(|(app, size, _)| {
        !["desktop-shell", "greeter", "ime-ui"].contains(app) && size.0 != 1440
    });
    let pages: Vec<_> =
        windows.flat_map(|(app, _, pages)| pages.iter().map(move |page| (*app, page))).collect();
    let (next, typed) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((app, page)) = pages.get(next.fetch_add(1, Ordering::Relaxed)) {
                    crosses(app, page, &typed);
                }
            });
        }
    });
    let typed = typed.into_inner();
    println!("[state] {} pages, typed on {typed}", pages.len());
    assert!(typed > 5, "the text fields are not there: {typed}");
}

/// In a narrow window the sidebar lies over the content: a pick in it shows the content.
#[test]
fn a_pick_in_the_sidebar_over_the_content_closes_it() {
    let place = |id: &str| vec![Value::Str(id.into())];
    let picks = [
        ("settings", "WindowEvent", "WinMenuPick", place("sound")),
        ("stash", "WindowEvent", "WinMenuPick", place("documents")),
        ("chat", "ThreadEvent", "OpenThread", thread()),
    ];
    for (app, event, case, payload) in picks {
        let mut opened = App::open(app, common::window_device(800), true);
        let covers = |app: &App| app.view.overlays().plain().len();
        let none = covers(&opened);
        opened.tell("WindowEvent", "WinLeft", vec![Value::Bool(false)]);
        assert_eq!(covers(&opened), none + 1, "{app}: the sidebar lies over the content");
        opened.tell(event, case, payload);
        assert_eq!(covers(&opened), none, "{app}: the pick closed it");
    }
}

/// A row of the chat's list as its tap sends it.
fn thread() -> Vec<Value> {
    let text = |s: &str| Value::Str(s.into());
    let mut row = vec![text("ada"), text("Ada"), text("A"), text("@ada"), text(""), text("label")];
    row.extend([text(""), text("label"), Value::Bool(false), Value::Bool(false)]);
    row.extend([Value::Bool(false), text("family"), Value::Bool(false)]);
    row
}

/// The pane a user opened beside the content of a wide window is not laid over the content of a
/// narrow one, and it is back with the width. In a narrow window the same button opens it over the
/// content, and a wider window shows its own.
#[test]
fn a_pane_opened_in_one_width_covers_nothing_in_another() {
    let (inline, over) = (Value::Bool(true), Value::Bool(false));
    for app in ["settings", "stash", "chat", "images"] {
        let mut opened = App::open(app, common::window_device(1100), true);
        let covers = |app: &App| app.view.overlays().plain().len();
        let bare = opened.view.scene().clone();
        opened.resize_class(common::window_device(500));
        let none = covers(&opened);
        opened.resize_class(common::window_device(1100));
        opened.tell("WindowEvent", "WinRight", vec![inline.clone()]);
        assert!(bare != *opened.view.scene(), "{app}: the pane shows beside the content");
        opened.resize_class(common::window_device(500));
        assert_eq!(covers(&opened), none, "{app}: nothing over the narrow window's content");
        opened.tell("WindowEvent", "WinRight", vec![over.clone()]);
        assert_eq!(covers(&opened), none + 1, "{app}: its button lays the pane over it");
        opened.tell("WindowEvent", "WinPaneClose", Vec::new());
        assert_eq!(covers(&opened), none, "{app}: closed by a tap beside it");
        opened.resize_class(common::window_device(1100));
        assert!(bare != *opened.view.scene(), "{app}: beside the content again");
        opened.tell("WindowEvent", "WinRight", vec![inline.clone()]);
        assert!(bare == *opened.view.scene(), "{app}: and closed there");
    }
}
