// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The order of a picture's asks (`picture_flow`): the file, its size, its whole, its tiles;
//! what a resize waits for, what a pan cancels, and the bounds a folder of pictures meets.

use std::sync::Arc;
use std::vec::Vec;

use picture_store::{Facts, Fit, Piece, Table, View};

use super::picture_flow::{Act, Class, Flow, What, MAX_LOADS, MAX_OUT, MAX_SOURCES, SETTLE_NS};

fn view(box_w: u32, box_h: u32, zoom: u16) -> View {
    View { box_w, box_h, fit: Fit::Contain, zoom }
}

fn cover(side: u32) -> View {
    View { box_w: side, box_h: side, fit: Fit::Cover, zoom: 100 }
}

/// Puts what a finished job computed into the table, as the host does.
fn put(table: &mut Table, id: u32, what: What, natural: (u32, u32)) {
    match what {
        What::Probe => {
            table.set_facts(id, Facts { width: natural.0, height: natural.1, alpha: false });
        }
        What::Piece { scaled, window } => table.put(
            id,
            Piece {
                scaled,
                window,
                stride: window.2 as usize * 4,
                pixels: Arc::new(std::vec![0u8; window.2 as usize * window.3 as usize * 4]),
            },
        ),
    }
}

/// Answers every submit in `acts` (and the ones those answers bring) until nothing is out.
fn run(flow: &mut Flow, table: &mut Table, mut acts: Vec<Act>, natural: (u32, u32)) -> Vec<Act> {
    let mut all = Vec::new();
    while !acts.is_empty() {
        let batch = core::mem::take(&mut acts);
        for act in &batch {
            match *act {
                Act::Load { id } => flow.loaded(id, true, table, &mut acts),
                Act::Submit { job, .. } => {
                    let (id, what, cancelled) = flow.answered(job).expect("the job is out");
                    if !cancelled {
                        put(table, id, what, natural);
                    }
                    flow.pump(table, &mut acts);
                }
                Act::Cancel { .. } | Act::DropSource { .. } => {}
            }
        }
        all.extend(batch);
    }
    all
}

#[test]
fn a_picture_is_read_probed_and_decoded_to_the_size_it_is_shown_at() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let id = table.intern("/Pictures/lake.jpg").expect("room");
    flow.survey(&[(id, view(900, 580, 100))], 0, &table, &mut acts);
    assert_eq!(acts, [Act::Load { id }], "the file first");
    let done = run(&mut flow, &mut table, acts, (6000, 4000));
    // 6000 x 4000 fitted into 900 x 580 is 870 x 580: one whole, no tile.
    let whole = What::Piece { scaled: (870, 580), window: (0, 0, 870, 580) };
    assert_eq!(
        done,
        [
            Act::Load { id },
            Act::Submit { job: 1, id, what: What::Probe, class: Class::Visible },
            Act::Submit { job: 2, id, what: whole, class: Class::Visible },
        ]
    );
    assert_eq!(flow.out(), 0);
    // The same layout again asks for nothing.
    let mut again = Vec::new();
    flow.survey(&[(id, view(900, 580, 100))], 1, &table, &mut again);
    assert!(again.is_empty(), "{again:?}");
}

#[test]
fn a_size_that_keeps_changing_is_decoded_for_once_it_rests() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let id = table.intern("/Pictures/lake.jpg").expect("room");
    flow.survey(&[(id, view(900, 580, 100))], 0, &table, &mut acts);
    run(&mut flow, &mut table, acts, (6000, 4000));
    // A resize: every frame another box. Nothing is asked while it moves.
    let mut acts = Vec::new();
    for step in 1..=10u32 {
        let now = u64::from(step) * 16_000_000;
        flow.survey(&[(id, view(900 - step * 10, 580, 100))], now, &table, &mut acts);
        flow.tick(now, &table, &mut acts);
    }
    assert!(acts.is_empty(), "{acts:?}");
    let rested = flow.deadline().expect("a view rests");
    assert_eq!(rested, 160_000_000 + SETTLE_NS);
    flow.tick(rested - 1, &table, &mut acts);
    assert!(acts.is_empty());
    flow.tick(rested, &table, &mut acts);
    assert_eq!(flow.deadline(), None);
    // 6000 x 4000 in 800 x 580 is 800 x 533.
    let whole = What::Piece { scaled: (800, 533), window: (0, 0, 800, 533) };
    assert!(
        matches!(acts[..], [Act::Submit { what, class: Class::Visible, .. }] if what == whole),
        "{acts:?}"
    );
}

#[test]
fn a_zoomed_picture_is_asked_in_tiles_and_a_pan_cancels_what_it_left() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let id = table.intern("/Pictures/lake.jpg").expect("room");
    flow.survey(&[(id, view(900, 580, 100))], 0, &table, &mut acts);
    run(&mut flow, &mut table, acts, (6000, 4000));
    // 400 %: 3480 x 2320 shown — more than a whole may be. The seen tiles, then the ring.
    let mut acts = Vec::new();
    flow.survey(&[(id, view(900, 580, 400))], 1, &table, &mut acts);
    flow.tick(1 + SETTLE_NS, &table, &mut acts);
    let submits: Vec<(What, Class)> = acts
        .iter()
        .filter_map(|a| match a {
            Act::Submit { what, class, .. } => Some((*what, *class)),
            _ => None,
        })
        .collect();
    assert_eq!(submits.len(), MAX_OUT, "the bound on jobs out: {acts:?}");
    assert!(submits.iter().all(|(what, _)| matches!(
        what,
        What::Piece { scaled: (3480, 2320), window: (_, _, w, h) } if *w <= 512 && *h <= 512
    )));
    assert_eq!(submits[0].1, Class::Visible);
    // The pan moves to the picture's corner: tiles of the middle still out are cancelled,
    // and the corner's are asked as jobs come back.
    table.set_pan(id, Some((0, 0)));
    let mut moved = Vec::new();
    flow.moved(id, &table, &mut moved);
    assert!(moved.iter().any(|a| matches!(a, Act::Cancel { .. })), "{moved:?}");
    let all = run(&mut flow, &mut table, [acts, moved].concat(), (6000, 4000));
    assert_eq!(flow.out(), 0);
    assert!(table.has(id, (3480, 2320), (0, 0, 512, 512)), "the corner tile is there");
    assert!(all.iter().any(|a| matches!(a, Act::Submit { class: Class::Near, .. })), "a ring");
}

#[test]
fn a_folder_of_pictures_queues_here_and_gives_its_sources_back() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let ids: Vec<u32> =
        (0..40).map(|i| table.intern(&std::format!("/Pictures/{i}.png")).expect("room")).collect();
    let shown: Vec<(u32, View)> = ids.iter().map(|id| (*id, cover(96))).collect();
    flow.survey(&shown, 0, &table, &mut acts);
    assert_eq!(acts.len(), MAX_LOADS, "two files at a time: {acts:?}");
    assert!(acts.iter().all(|a| matches!(a, Act::Load { .. })));
    // Step by step: never more files held or jobs out than the bounds.
    let (mut held, mut most_held, mut most_out) = (0usize, 0usize, 0usize);
    let mut pending = acts;
    let mut classes = Vec::new();
    while !pending.is_empty() {
        let batch = core::mem::take(&mut pending);
        for act in batch {
            match act {
                Act::Load { id } => {
                    held += 1;
                    flow.loaded(id, true, &table, &mut pending);
                }
                Act::Submit { job, class, .. } => {
                    most_out = most_out.max(flow.out());
                    classes.push(class);
                    let (id, what, _) = flow.answered(job).expect("out");
                    put(&mut table, id, what, (640, 480));
                    flow.pump(&table, &mut pending);
                }
                Act::DropSource { .. } => held -= 1,
                Act::Cancel { .. } => {}
            }
            most_held = most_held.max(held);
        }
    }
    assert!(most_held <= MAX_SOURCES && most_out <= MAX_OUT, "{most_held} {most_out}");
    assert!(classes.iter().all(|c| *c == Class::Background), "thumbnails wait behind a picture");
    for id in &ids {
        assert_eq!(table.phase(*id), Some(picture_store::Phase::Shown), "picture {id}");
    }
    // The layout leaves: every source goes back, nothing stays here.
    let mut left = Vec::new();
    flow.survey(&[], 1, &table, &mut left);
    assert_eq!(left.iter().filter(|a| matches!(a, Act::DropSource { .. })).count(), held);
    assert!(flow.idle());
    // Shown again, the store still has them: no file is read.
    let mut back = Vec::new();
    flow.survey(&shown, 2, &table, &mut back);
    assert!(back.is_empty(), "{back:?}");
}

#[test]
fn test_reject_a_file_that_is_no_picture_and_a_picture_nobody_shows_any_more() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let (bad, gone) =
        (table.intern("/Pictures/notes.txt").expect("room"), table.intern("/a.png").expect("room"));
    flow.survey(&[(bad, view(300, 200, 100)), (gone, view(300, 200, 100))], 0, &table, &mut acts);
    assert_eq!(acts, [Act::Load { id: bad }, Act::Load { id: gone }]);
    // The first cannot be read at all.
    let mut next = Vec::new();
    flow.loaded(bad, false, &table, &mut next);
    assert!(next.is_empty(), "{next:?}");
    // The second leaves the layout while its file is read: its source goes straight back.
    flow.survey(&[(bad, view(300, 200, 100))], 1, &table, &mut next);
    assert!(next.is_empty(), "nothing is asked for a refused file again: {next:?}");
    flow.loaded(gone, true, &table, &mut next);
    assert_eq!(next, [Act::DropSource { id: gone }]);
    // A probe that is refused ends the picture: its source goes back, its jobs are cancelled.
    let odd = table.intern("/Pictures/odd.jpg").expect("room");
    let mut acts = Vec::new();
    flow.survey(&[(odd, view(300, 200, 100))], 2, &table, &mut acts);
    flow.loaded(odd, true, &table, &mut acts);
    let Some(Act::Submit { job, what: What::Probe, .. }) = acts.last().copied() else {
        panic!("a probe: {acts:?}");
    };
    assert_eq!(flow.answered(job), Some((odd, What::Probe, false)));
    let mut end = Vec::new();
    flow.refused(odd, &mut end);
    flow.pump(&table, &mut end);
    assert_eq!(end, [Act::DropSource { id: odd }]);
    assert_eq!(flow.answered(job), None, "an answer for no job is nobody's");
}

#[test]
fn a_session_that_is_gone_ends_every_picture_that_waited() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let (a, b) = (table.intern("/a.png").expect("room"), table.intern("/b.png").expect("room"));
    flow.survey(&[(a, view(300, 200, 100)), (b, cover(96))], 0, &table, &mut acts);
    flow.loaded(a, true, &table, &mut acts);
    assert!(flow.shows(a) && flow.shows(b) && !flow.shows(a + b + 1));
    assert_eq!(flow.out(), 1, "a's probe is out");
    // The broker refuses the session: nothing is out any more, and both are told so.
    let mut waiting = flow.lost();
    waiting.sort_unstable();
    assert_eq!(waiting, [a.min(b), a.max(b)]);
    assert_eq!(flow.out(), 0);
    // Nothing is asked for them again, whatever arrives or moves.
    let mut later = Vec::new();
    flow.loaded(b, true, &table, &mut later);
    table.set_facts(a, Facts { width: 640, height: 480, alpha: false });
    flow.survey(&[(a, view(320, 200, 100)), (b, cover(96))], 1, &table, &mut later);
    flow.tick(1 + SETTLE_NS, &table, &mut later);
    assert!(later.iter().all(|act| matches!(act, Act::DropSource { .. })), "{later:?}");
}

#[test]
fn a_session_that_gave_way_asks_for_the_file_again_when_something_is_owed() {
    let (mut flow, mut table, mut acts) = (Flow::new(), Table::new(), Vec::new());
    let a = table.intern("/a.png").expect("room");
    flow.survey(&[(a, view(300, 200, 100))], 0, &table, &mut acts);
    run(&mut flow, &mut table, acts, (640, 480));
    assert_eq!(flow.out(), 0, "the fitted picture is shown");
    // The broker ends the idle session: nothing is asked while the view rests as it is.
    flow.gave_way();
    let mut quiet = Vec::new();
    flow.pump(&table, &mut quiet);
    assert_eq!(quiet, [], "what is shown stays, and costs nothing");
    // The view grows: the picture is owed again — its file first, then the decode.
    let mut again = Vec::new();
    flow.survey(&[(a, view(600, 400, 100))], 1, &table, &mut again);
    flow.tick(1 + SETTLE_NS, &table, &mut again);
    assert_eq!(again, [Act::Load { id: a }]);
    let mut decode = Vec::new();
    flow.loaded(a, true, &table, &mut decode);
    assert!(matches!(decode[..], [Act::Submit { id, what: What::Piece { .. }, .. }] if id == a));
}
