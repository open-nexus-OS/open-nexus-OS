// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The conformance corpus (RFC-0123 §1, "Fidelity"): every file decoded at full size is
//! byte-equal to its reference decode — for a PNG the pixels its encoder was given, for a JPEG
//! the reference decoder's (integer transform, triangle chroma upsampling). The manifest holds
//! each expected decode's size and CRC-32 (`tests/corpus/make.py` writes both).

mod common;

use common::{crc32, file, manifest, Threads};
use picture_decode::{decode, probe, Format, Limits, Serial, Want};

fn check(filter: impl Fn(&str) -> bool) -> usize {
    let limits = Limits::default();
    let mut failed = Vec::new();
    let mut count = 0;
    for entry in manifest().iter().filter(|e| filter(&e.name)) {
        count += 1;
        let bytes = file(&entry.name);
        let info = match probe(&bytes, &limits) {
            Ok(info) => info,
            Err(err) => {
                failed.push(format!("{}: probe: {err}", entry.name));
                continue;
            }
        };
        if (info.width, info.height) != (entry.width, entry.height) {
            failed.push(format!("{}: size {}x{}", entry.name, info.width, info.height));
            continue;
        }
        let png = entry.name.ends_with(".png");
        assert_eq!(info.format == Format::Png, png, "{}", entry.name);
        match decode(&bytes, &Want::fit(u32::MAX, u32::MAX), &limits, &Serial) {
            Ok((w, h, out)) => {
                if (w, h) != (entry.width, entry.height) || crc32(&out) != entry.crc {
                    if let Ok(dir) = std::env::var("PICTURE_DUMP") {
                        std::fs::write(format!("{dir}/{}.bgra", entry.name), &out).expect("dump");
                    }
                    failed.push(format!("{}: decode differs from its reference", entry.name));
                }
            }
            Err(err) => failed.push(format!("{}: {err}", entry.name)),
        }
    }
    assert!(failed.is_empty(), "{} of {count} differ:\n{}", failed.len(), failed.join("\n"));
    count
}

#[test]
fn every_png_of_the_corpus_decodes_to_the_pixels_its_encoder_was_given() {
    assert!(check(|name| name.ends_with(".png")) >= 49);
}

#[test]
fn every_jpeg_of_the_corpus_decodes_byte_equal_to_the_reference_decoder() {
    assert!(check(|name| name.ends_with(".jpg")) >= 100);
}

/// At a half, a quarter and an eighth a block is the mean of the full block's samples: the
/// reference's reduced transforms, byte for byte (`scaled.txt`).
#[test]
fn every_jpeg_decodes_byte_equal_to_the_reference_at_reduced_sizes() {
    let limits = Limits::default();
    let text = std::fs::read_to_string(common::corpus_dir().join("scaled.txt")).expect("scaled");
    let mut failed = Vec::new();
    let mut count = 0;
    let lines: Vec<Vec<&str>> = text.lines().map(|line| line.split(' ').collect()).collect();
    for (i, parts) in lines.iter().enumerate() {
        let (name, denom) = (parts[0], parts[1]);
        let (w, h): (u32, u32) = (parts[2].parse().expect("w"), parts[3].parse().expect("h"));
        let crc = u32::from_str_radix(parts[4], 16).expect("crc");
        // A picture so small that a coarser scale has the same size is decoded at the coarser
        // one (the next line of the same file): the size alone does not name the scale.
        if lines.get(i + 1).is_some_and(|next| next[0] == name && next[2..4] == parts[2..4]) {
            continue;
        }
        count += 1;
        match decode(&file(name), &Want::exact(w, h), &limits, &Threads(3)) {
            Ok((dw, dh, out)) if (dw, dh) == (w, h) && crc32(&out) == crc => {}
            Ok(_) => failed.push(format!("{name} at 1/{denom}: differs from its reference")),
            Err(err) => failed.push(format!("{name} at 1/{denom}: {err}")),
        }
    }
    assert!(count >= 240, "{count} reduced decodes");
    assert!(failed.is_empty(), "{} of {count} differ:\n{}", failed.len(), failed.join("\n"));
}

#[test]
fn a_decode_is_the_same_bytes_on_one_thread_and_on_many() {
    let limits = Limits::default();
    for entry in manifest() {
        let bytes = file(&entry.name);
        let want = Want::fit(u32::MAX, u32::MAX);
        let serial = decode(&bytes, &want, &limits, &Serial).expect(&entry.name);
        for threads in [2, 3, 8] {
            let banded = decode(&bytes, &want, &limits, &Threads(threads)).expect(&entry.name);
            assert_eq!(serial, banded, "{} on {threads} threads", entry.name);
        }
    }
}
