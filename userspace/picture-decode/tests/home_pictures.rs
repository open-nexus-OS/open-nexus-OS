// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The example pictures a home holds (`nxfsd/src/seed/`, drawn by
//! `tools/make-home-pictures.py`): each is a picture this decoder reads — its size, its alpha,
//! and a decode fitted to a window that is not one flat colour.

use std::path::PathBuf;

use picture_decode::{decode, probe, Limits, Serial, Want};

fn seed(name: &str) -> Vec<u8> {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../source/services/nxfsd/src/seed");
    std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("home picture {name}: {e}"))
}

#[test]
fn every_home_picture_is_a_picture_this_decoder_reads() {
    let limits = Limits::default();
    let expected = [
        ("Bergsee.jpg", 1600, 1067, false),
        ("Gipfel.jpg", 1067, 1600, false),
        ("Abendsee.jpg", 6000, 4000, false),
        ("Zeichen.png", 512, 512, true),
    ];
    for (name, width, height, alpha) in expected {
        let bytes = seed(name);
        let info = probe(&bytes, &limits).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((info.width, info.height, info.alpha), (width, height, alpha), "{name}");
        let (w, h, pixels) = decode(&bytes, &Want::fit(640, 400), &limits, &Serial)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(w <= 640 && h <= 400 && w * h > 0, "{name}: {w}x{h}");
        assert_eq!(pixels.len(), (w * h * 4) as usize, "{name}");
        let first = &pixels[..4];
        assert!(pixels.chunks_exact(4).any(|px| px != first), "{name} is one flat colour");
    }
}
