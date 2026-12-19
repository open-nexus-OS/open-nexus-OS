// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The full launcher's language surface (design artifacts: launcher §10/§11): a MEASURED paged
//! grid (`.cells(w, h)` on a `.scroll(paged)` list — NX0418 otherwise), the track's
//! `PageChange` on the collection's own container with `device.pageIndex`/`pageCount` read in
//! the reducer, a sheet over the whole page (`.overlay(page)`) and a bare piece lifted with the
//! dock (`.lift(dock)` — a region root for NX0414).

use nexus_dsl_core::{check_file, parse_file, DiagCode};

fn codes(view: &str) -> Vec<DiagCode> {
    let src = format!(
        "Event E {{ Paged, Go, }}\nStore S {{ items: List<Str> = [], page: Int = 0, pages: Int = 1, }}\n\
         reduce E {{ Paged => {{ state.page = device.pageIndex; state.pages = device.pageCount; }}, Go => state.page = 0, }}\n\
         Page P {{\n{view}\n}}\n"
    );
    let file = parse_file(&src).expect("parses");
    check_file(&file).1.iter().map(|d| d.code).collect()
}

fn grid(modifiers: &str) -> String {
    format!(
        "    List($state.items) {{ item in\n        Text(item).key(item)\n    }}\n    {modifiers}\n    on PageChange -> dispatch(Paged)"
    )
}

#[test]
fn a_measured_paged_grid_reports_its_pages() {
    let ok = grid(".cells(144, 154).rowGap(20).gap(12).scroll(paged).grow(1)");
    assert!(codes(&ok).is_empty(), "{:?}", codes(&ok));
}

#[test]
fn test_reject_cells_without_a_paged_track_or_beside_columns() {
    let unpaged = grid(".cells(144, 154)");
    assert!(codes(&unpaged).contains(&DiagCode::CellsShape), "{:?}", codes(&unpaged));
    let vertical = grid(".cells(144, 154).scroll(vertical)");
    assert!(codes(&vertical).contains(&DiagCode::CellsShape), "{:?}", codes(&vertical));
    let both = grid(".cells(144, 154).columns(4).scroll(paged)");
    assert!(codes(&both).contains(&DiagCode::CellsShape), "{:?}", codes(&both));
}

#[test]
fn test_reject_the_retired_page_turn_triggers() {
    for retired in ["PageNext", "PagePrev"] {
        let old = format!(
            "    List($state.items) {{ item in\n        Text(item).key(item)\n    }}\n    .cells(144, 154).scroll(paged)\n    on {retired} -> dispatch(Go)"
        );
        assert!(codes(&old).contains(&DiagCode::UnknownName), "{retired}: {:?}", codes(&old));
    }
}

#[test]
fn a_page_sheet_and_a_lifted_row_compile() {
    let sheet = "    Stack {\n        Stack { Text(\"x\") }\n            .overlay(page)\n            .material(dock)\n    }";
    assert!(codes(sheet).is_empty(), "{:?}", codes(sheet));
    let lifted = "    Stack {\n        Stack { Text(\"back\") }\n            .lift(dock)\n    }";
    assert!(codes(lifted).is_empty(), "{:?}", codes(lifted));
}

#[test]
fn test_reject_a_lift_and_a_blur_inside_each_other() {
    let lift_in_blur = "    Stack {\n        Stack { Text(\"x\") }\n            .lift(dock)\n    }\n    .material(dock)";
    assert!(codes(lift_in_blur).contains(&DiagCode::NestedBlur), "{:?}", codes(lift_in_blur));
    let blur_in_lift = "    Stack {\n        Stack { Text(\"x\") }\n            .material(panel)\n    }\n    .lift(dock)";
    assert!(codes(blur_in_lift).contains(&DiagCode::NestedBlur), "{:?}", codes(blur_in_lift));
    let unknown = "    Stack { Text(\"x\") }\n        .lift(panel)";
    assert!(!codes(unknown).is_empty(), "`.lift` takes `dock` only: {:?}", codes(unknown));
}
