// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The size this crate places a fitted picture at is the size the decoder brings it to: a
//! picture decoded for a box is copied row for row, never sampled. Proven over the decoder's
//! corpus and a spread of boxes.

use picture_decode::{Decode, Limits, Want};
use picture_store::{fitted, Fit};

#[test]
fn the_fit_rule_is_the_decoders() {
    let corpus = concat!(env!("CARGO_MANIFEST_DIR"), "/../picture-decode/tests/corpus");
    let limits = Limits::default();
    let boxes = [(870, 480), (160, 160), (48, 48), (1, 1), (33, 1000), (4000, 7), (5000, 5000)];
    let mut pictures = 0;
    for entry in std::fs::read_dir(corpus).expect("the decoder's corpus") {
        let path = entry.expect("entry").path();
        let known = matches!(path.extension().and_then(|e| e.to_str()), Some("png" | "jpg"));
        let Some(bytes) = known.then(|| std::fs::read(&path).expect("read")) else { continue };
        let Ok(info) = picture_decode::probe(&bytes, &limits) else { continue };
        for (w, h) in boxes {
            let Ok(decode) = Decode::new(&bytes, &Want::fit(w, h), &limits) else { continue };
            assert_eq!(
                fitted((info.width, info.height), (w, h), Fit::Contain),
                decode.out_size(),
                "{} in {w}x{h}",
                path.display()
            );
        }
        pictures += 1;
    }
    assert!(pictures >= 100, "the corpus has {pictures} pictures");
}
