// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the worker's picture jobs on the host, over the decoder's own corpus — what a
//! job answers for a picture, for a request the picture cannot serve, for an object too
//! small and for a cancel between two chunks.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file

use std::cell::Cell;
use std::path::PathBuf;

use picture_decode::{Serial, Want};
use pinched::protocol::{
    picture_flags as flags, picture_reason as reason, PictureDecode, STATUS_BAD_INPUT,
    STATUS_CANCELLED, STATUS_MALFORMED, STATUS_OK,
};
use pinched_worker::jobs::{decode, probe, LIMITS};

fn corpus(name: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../userspace/picture-decode/tests/corpus");
    std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("corpus file {name}: {e}"))
}

/// A baseline and a progressive JPEG and a PNG of the corpus.
fn pictures() -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../userspace/picture-decode/tests/corpus");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the corpus")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".jpg") || n.ends_with(".png"))
        .collect();
    names.sort();
    names.into_iter().map(|n| (n.clone(), corpus(&n))).collect()
}

#[test]
fn a_probe_answers_the_headers() {
    let pictures = pictures();
    assert!(pictures.len() >= 100);
    for (name, file) in &pictures {
        let info = picture_decode::probe(file, &LIMITS).expect(name);
        let header = probe(file);
        assert_eq!(
            (header.status, header.a, header.b),
            (STATUS_OK, info.width, info.height),
            "{name}"
        );
        let format = if name.ends_with(".png") { flags::FORMAT_PNG } else { flags::FORMAT_JPEG };
        assert_eq!(header.c & flags::FORMAT_MASK, format, "{name}");
        assert_eq!(header.c & flags::ALPHA != 0, info.alpha, "{name}");
        assert_eq!(
            header.c >> flags::ORIENTATION_SHIFT & 0xF,
            u32::from(info.orientation),
            "{name}"
        );
    }
}

#[test]
fn a_decode_job_writes_what_the_decoder_decodes() {
    for (name, file) in pictures().iter().step_by(7) {
        let info = picture_decode::probe(file, &LIMITS).expect(name);
        for (ask, want) in [
            (PictureDecode { width: 64, height: 48, ..Default::default() }, Want::fit(64, 48)),
            (
                PictureDecode {
                    width: info.width,
                    height: info.height,
                    exact: true,
                    ..Default::default()
                },
                Want::exact(info.width, info.height),
            ),
        ] {
            let (w, h, expected) =
                picture_decode::decode(file, &want, &LIMITS, &Serial).expect(name);
            let mut pixels = vec![0xEEu8; expected.len() + 64];
            let header = decode(file, &ask.encode(), &mut pixels, &|| false, &Serial);
            assert_eq!((header.status, header.a, header.b), (STATUS_OK, w, h), "{name}");
            assert_eq!(header.c, info.width | info.height << 16, "{name}");
            assert_eq!(&pixels[..expected.len()], &expected[..], "{name}");
            assert!(
                pixels[expected.len()..].iter().all(|b| *b == 0xEE),
                "{name}: wrote past the picture"
            );
        }
    }
}

#[test]
fn test_reject_what_a_picture_cannot_serve() {
    let (name, file) = &pictures()[0];
    let info = picture_decode::probe(file, &LIMITS).expect(name);
    let mut pixels = vec![0u8; info.width as usize * info.height as usize * 4];
    let refused = |ask: PictureDecode, pixels: &mut [u8]| {
        let header = decode(file, &ask.encode(), pixels, &|| false, &Serial);
        (header.status, header.a)
    };
    // A window outside the scaled picture.
    let outside = PictureDecode {
        width: info.width,
        height: info.height,
        exact: true,
        window: Some((info.width, 0, 1, 1)),
        ..Default::default()
    };
    assert_eq!(refused(outside, &mut pixels), (STATUS_BAD_INPUT, reason::BAD_REQUEST));
    // A size larger than the picture is the picture's own: the decoder never enlarges.
    let enlarged = PictureDecode {
        width: info.width * 2,
        height: info.height * 2,
        exact: true,
        ..Default::default()
    };
    let header = decode(file, &enlarged.encode(), &mut pixels, &|| false, &Serial);
    assert_eq!((header.status, header.a, header.b), (STATUS_OK, info.width, info.height));
    // An object smaller than the pixels asked for: nothing is written.
    let whole =
        PictureDecode { width: info.width, height: info.height, exact: true, ..Default::default() };
    let mut short = vec![0x11u8; pixels.len() - 4];
    assert_eq!(refused(whole, &mut short), (STATUS_BAD_INPUT, reason::NO_ROOM));
    assert!(short.iter().all(|b| *b == 0x11));
    // Parameters of another shape; bytes that are no picture; a picture cut short.
    assert_eq!(decode(file, &[0u8; 8], &mut pixels, &|| false, &Serial).status, STATUS_MALFORMED);
    assert_eq!(refused(whole, &mut pixels).0, STATUS_OK);
    let header = decode(b"not a picture at all", &whole.encode(), &mut pixels, &|| false, &Serial);
    assert_eq!((header.status, header.a), (STATUS_BAD_INPUT, reason::NOT_A_PICTURE));
    let header = decode(&file[..file.len() / 2], &whole.encode(), &mut pixels, &|| false, &Serial);
    assert_eq!((header.status, header.a), (STATUS_BAD_INPUT, reason::MALFORMED));
    assert_eq!(probe(b"\x89PNG\r\n\x1a\n").status, STATUS_BAD_INPUT);
    assert_eq!(probe(&corpus("refused/arithmetic.jpg")).a, reason::UNSUPPORTED);
}

#[test]
fn a_cancel_stops_the_job_at_its_next_chunk() {
    // The tallest picture of the corpus takes several chunks.
    let (name, file, info) = pictures()
        .into_iter()
        .filter_map(|(name, file)| {
            let info = picture_decode::probe(&file, &LIMITS).ok()?;
            Some((name, file, info))
        })
        .max_by_key(|(_, _, info)| info.height)
        .expect("a picture");
    let whole =
        PictureDecode { width: info.width, height: info.height, exact: true, ..Default::default() };
    let mut pixels = vec![0u8; info.width as usize * info.height as usize * 4];
    let asked = Cell::new(0u32);
    let after = |n: u32| {
        asked.set(0);
        let asked = &asked;
        move || {
            asked.set(asked.get() + 1);
            asked.get() > n
        }
    };
    // Cancelled before the first chunk: nothing is decoded.
    let header = decode(&file, &whole.encode(), &mut pixels, &after(0), &Serial);
    assert_eq!(header.status, STATUS_CANCELLED, "{name}");
    assert!(pixels.iter().all(|b| *b == 0));
    // Cancelled after one chunk: the job stops at the next question, not at its end.
    let header = decode(&file, &whole.encode(), &mut pixels, &after(1), &Serial);
    assert_eq!(header.status, STATUS_CANCELLED, "{name}");
    assert_eq!(asked.get(), 2);
    let header = decode(&file, &whole.encode(), &mut pixels, &|| false, &Serial);
    assert_eq!(header.status, STATUS_OK, "{name}");
}

/// The pictures the running system's proof decodes (`pinched::proof`), decoded here by the
/// same job function: their sizes and the digests the device compares against.
#[test]
fn the_proof_pictures_decode_to_their_pinned_digests() {
    use pinched::broker::fnv1a;
    use pinched::proof;
    let whole = |file: &[u8], (w, h): (u32, u32), window: Option<(u32, u32, u32, u32)>| {
        let ask = PictureDecode { source: 1, width: w, height: h, exact: true, window };
        let (ow, oh) = window.map_or((w, h), |(_, _, ww, wh)| (ww, wh));
        let mut pixels = vec![0u8; (ow * oh * 4) as usize];
        let header = decode(file, &ask.encode(), &mut pixels, &|| false, &Serial);
        assert_eq!((header.status, header.a, header.b), (STATUS_OK, ow, oh));
        fnv1a(&pixels)
    };
    let png = probe(proof::PNG);
    assert_eq!((png.status, png.a, png.b), (STATUS_OK, proof::PNG_SIZE.0, proof::PNG_SIZE.1));
    assert!(png.c & flags::ALPHA != 0, "the proof PNG has alpha");
    let jpeg = probe(proof::JPEG);
    assert_eq!((jpeg.status, jpeg.a, jpeg.b), (STATUS_OK, proof::JPEG_SIZE.0, proof::JPEG_SIZE.1));
    let got = (
        whole(proof::PNG, proof::PNG_SIZE, None),
        whole(proof::JPEG, proof::JPEG_SIZE, None),
        whole(proof::JPEG, proof::JPEG_SIZE, Some(proof::JPEG_TILE)),
    );
    let pinned = (proof::PNG_DIGEST, proof::JPEG_DIGEST, proof::JPEG_TILE_DIGEST);
    assert_eq!(got, pinned, "pin: {:#018x} {:#018x} {:#018x}", got.0, got.1, got.2);
}
