// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What the decoders refuse (RFC-0123, "Invariants"): a file beyond a limit, a stream that
//! inflates past its picture, a file cut short, a checksum that is wrong, tables and scans that
//! contradict themselves, a decode that would take more memory than its caller gives. Each is
//! refused whole, by an error — never by a panic, never by a picture.

mod common;

use common::{corpus_dir, crc32, file, jpeg_segments, manifest, png_chunk, png_gray, zlib_stored};
use picture_decode::{decode, probe, Error, Limits, Serial, Want};

fn whole(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    decode(bytes, &Want::fit(u32::MAX, u32::MAX), &Limits::default(), &Serial)
}

/// Bits least significant first, Huffman codes most significant bit first (RFC 1951 §3.1.1).
#[derive(Default)]
struct DeflateBits {
    out: Vec<u8>,
    used: u32,
}

impl DeflateBits {
    fn bit(&mut self, bit: u32) {
        if self.used % 8 == 0 {
            self.out.push(0);
        }
        *self.out.last_mut().expect("byte") |= (bit as u8) << (self.used % 8);
        self.used += 1;
    }

    fn code(&mut self, code: u32, len: u32) {
        for i in (0..len).rev() {
            self.bit(code >> i & 1);
        }
    }
}

#[test]
fn test_reject_decompression_bomb() {
    // A 16x16 picture needs 272 bytes; this stream inflates to four megabytes of zeroes from
    // 26 kilobytes: one literal and matches of 258 bytes at distance one, fixed codes.
    const INFLATED: u32 = 4 << 20;
    let mut bits = DeflateBits::default();
    bits.bit(1);
    bits.bit(1);
    bits.bit(0);
    bits.code(0x30, 8);
    for _ in 0..(INFLATED - 1) / 258 {
        bits.code(0xC5, 8);
        bits.code(0, 5);
    }
    bits.code(0, 7);
    let inflated = 1 + (INFLATED - 1) / 258 * 258;
    let mut zlib = vec![0x78, 0x01];
    zlib.extend(bits.out);
    zlib.extend_from_slice(&(((inflated % 65521) << 16) | 1).to_be_bytes());
    assert!(zlib.len() < 30_000);
    let bomb = png_gray(16, 16, &zlib);
    assert_eq!(probe(&bomb, &Limits::default()).map(|info| info.width), Ok(16));
    assert_eq!(whole(&bomb), Err(Error::Malformed("inflate: data after the picture")));

    // The same stream under a header that claims the four megabytes is a picture, decoded.
    let honest = png_gray(2047, 2048, &zlib);
    assert!(whole(&honest).is_err(), "its last scanline is short");
}

#[test]
fn test_reject_oversized_picture() {
    // What the header claims is bounded before anything is allocated for it.
    let huge = png_gray(40_000, 10, &zlib_stored(&[]));
    assert_eq!(probe(&huge, &Limits::default()), Err(Error::TooLarge));
    assert_eq!(whole(&huge), Err(Error::TooLarge));
    let many = png_gray(20_000, 20_000, &zlib_stored(&[]));
    assert_eq!(probe(&many, &Limits::default()), Err(Error::TooLarge));

    // A JPEG whose frame header is edited to the largest size it can state.
    let mut jpeg = file("b420_64x48.jpg");
    let &(_, frame, _) = jpeg_segments(&jpeg).iter().find(|s| s.0 == 0xC0).expect("frame header");
    jpeg[frame + 5..frame + 9].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(probe(&jpeg, &Limits::default()), Err(Error::TooLarge));

    // The caller's own limits hold for a picture that is small.
    let small = Limits { max_pixels: 1000, ..Limits::default() };
    assert_eq!(probe(&file("b420_64x48.jpg"), &small), Err(Error::TooLarge));
    let narrow = Limits { max_dim: 32, ..Limits::default() };
    assert_eq!(probe(&file("rgb8n.png"), &narrow), Err(Error::TooLarge));
}

#[test]
fn test_reject_truncated_file() {
    for entry in manifest() {
        let bytes = file(&entry.name);
        // A JPEG that lacks only its end marker holds all of its picture.
        let last = if entry.name.ends_with(".jpg") { bytes.len() - 3 } else { bytes.len() - 1 };
        let mut cuts: Vec<usize> = (0..40).map(|i| i * last / 40).collect();
        cuts.extend(last.saturating_sub(12)..=last);
        for cut in cuts {
            assert!(
                whole(&bytes[..cut]).is_err(),
                "{} cut at {cut} of {}",
                entry.name,
                bytes.len()
            );
        }
    }
}

#[test]
fn test_reject_bad_checksum() {
    let good = file("rgb8n.png");
    assert!(whole(&good).is_ok());
    let idat = good.windows(4).position(|w| w == b"IDAT").expect("IDAT");
    // A byte of the stream changed: the chunk's checksum catches it.
    let mut flipped = good.clone();
    flipped[idat + 20] ^= 0x10;
    assert_eq!(whole(&flipped), Err(Error::BadChecksum));
    // The stream's own checksum changed, the chunk's made right again.
    let len = u32::from_be_bytes(good[idat - 4..idat].try_into().expect("len")) as usize;
    let mut data = good[idat + 4..idat + 4 + len].to_vec();
    *data.last_mut().expect("adler") ^= 1;
    let mut patched = good[..idat - 4].to_vec();
    patched.extend(png_chunk(b"IDAT", &data));
    patched.extend_from_slice(&good[idat + 8 + len..]);
    assert_eq!(whole(&patched), Err(Error::BadChecksum));
    // The header's checksum.
    let mut header = good.clone();
    header[30] ^= 0xFF;
    assert_eq!(probe(&header, &Limits::default()), Err(Error::BadChecksum));
    assert_ne!(crc32(&good), crc32(&flipped));
}

#[test]
fn test_reject_bad_huffman_table() {
    let good = file("b420_64x48.jpg");
    let &(_, table, _) = jpeg_segments(&good).iter().find(|s| s.0 == 0xC4).expect("table");
    // Three codes of one bit.
    let mut over = good.clone();
    over[table + 5] = 3;
    assert!(matches!(whole(&over), Err(Error::Malformed(_))));
    // A table class that does not exist.
    let mut class = good.clone();
    class[table + 4] = 0x20;
    assert!(matches!(whole(&class), Err(Error::Malformed(_))));
    // No table at all: the scan names one that was never sent.
    let mut none = good[..table].to_vec();
    let after = jpeg_segments(&good).iter().rposition(|s| s.0 == 0xC4).expect("last table");
    none.extend_from_slice(&good[jpeg_segments(&good)[after].2..]);
    assert_eq!(whole(&none), Err(Error::Malformed("jpeg: huffman table missing")));
}

#[test]
fn test_reject_scan_out_of_order() {
    let good = file("p420.jpg");
    let segments = jpeg_segments(&good);
    let scans: Vec<&(u8, usize, usize)> = segments.iter().filter(|s| s.0 == 0xDA).collect();
    assert!(scans.len() >= 4);
    let without = |skip: usize| {
        let mut out = good[..scans[skip].1].to_vec();
        out.extend_from_slice(&good[scans[skip].2..]);
        out
    };
    // Without its first scan the picture's AC coefficients come before any DC.
    assert_eq!(whole(&without(0)), Err(Error::Malformed("jpeg: scan out of order")));
    // A scan sent twice: a first pass over coefficients that had one.
    let mut twice = good[..scans[1].2].to_vec();
    twice.extend_from_slice(&good[scans[1].1..]);
    assert_eq!(whole(&twice), Err(Error::Malformed("jpeg: scan out of order")));
    // A sequential picture whose component comes twice.
    let seq = file("b_scans.jpg");
    let seq_scans: Vec<(u8, usize, usize)> =
        jpeg_segments(&seq).into_iter().filter(|s| s.0 == 0xDA).collect();
    let mut again = seq[..seq_scans[0].2].to_vec();
    again.extend_from_slice(&seq[seq_scans[0].1..]);
    assert_eq!(whole(&again), Err(Error::Malformed("jpeg: scan out of order")));
    // And one whose last component never comes.
    let mut short = seq[..seq_scans[2].1].to_vec();
    short.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(whole(&short), Err(Error::Malformed("jpeg: a component has no scan")));
}

/// A progressive picture of one 8x8 block per component, flat gray, with `ac_scans` scans of
/// one coefficient each after its first.
fn many_scans(ac_scans: usize) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let mut segment = |marker: u8, payload: &[u8]| {
        out.extend_from_slice(&[0xFF, marker]);
        out.extend_from_slice(&(payload.len() as u16 + 2).to_be_bytes());
        out.extend_from_slice(payload);
    };
    let mut quant = vec![0u8];
    quant.extend_from_slice(&[1; 64]);
    segment(0xDB, &quant);
    segment(0xC2, &[8, 0, 8, 0, 8, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    // One code of one bit each: a DC difference of no bits, an end of band.
    for class in [0x00, 0x10] {
        let mut table = vec![class, 1];
        table.extend_from_slice(&[0; 15]);
        table.push(0);
        segment(0xC4, &table);
    }
    segment(0xDA, &[3, 1, 0, 2, 0, 3, 0, 0, 0, 0]);
    out.push(0x1F);
    let mut scans = 0;
    'all: for comp in 1..=3u8 {
        for k in 1..64u8 {
            if scans == ac_scans {
                break 'all;
            }
            out.extend_from_slice(&[0xFF, 0xDA, 0, 8, 1, comp, 0, k, k, 0, 0x7F]);
            scans += 1;
        }
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

#[test]
fn test_reject_too_many_scans() {
    // Each scan is a pass over the picture's blocks: a file may not order them without end.
    let (w, h, pixels) = whole(&many_scans(100)).expect("a hundred scans are a picture");
    assert_eq!((w, h), (8, 8));
    assert!(pixels.chunks_exact(4).all(|px| px == [128, 128, 128, 255]));
    assert_eq!(whole(&many_scans(189)), Err(Error::Unsupported("jpeg: more than 128 scans")));
}

#[test]
fn test_reject_work_memory_over_budget() {
    // A progressive JPEG and an interlaced PNG keep more than rows; both are counted.
    let tight = Limits { max_work_bytes: 64 << 10, ..Limits::default() };
    let want = Want::fit(u32::MAX, u32::MAX);
    assert_eq!(decode(&file("big422p.jpg"), &want, &tight, &Serial), Err(Error::TooLarge));
    assert!(decode(
        &file("big420.jpg"),
        &want,
        &Limits { max_work_bytes: 1 << 20, ..tight },
        &Serial
    )
    .is_ok());
    assert_eq!(
        decode(&file("z_best.png"), &want, &Limits { max_work_bytes: 1 << 10, ..tight }, &Serial),
        Err(Error::TooLarge)
    );
    let roomy = Limits { max_work_bytes: 96 << 10, ..Limits::default() };
    assert!(decode(&file("rgba8n.png"), &want, &roomy, &Serial).is_ok());
    assert_eq!(
        decode(&file("rgba8i.png"), &want, &Limits { max_work_bytes: 34 << 10, ..roomy }, &Serial),
        Err(Error::TooLarge)
    );
}

#[test]
fn test_reject_unsupported_variants_by_name() {
    let refused =
        |name: &str| whole(&std::fs::read(corpus_dir().join("refused").join(name)).expect(name));
    assert_eq!(refused("arithmetic.jpg"), Err(Error::Unsupported("jpeg: arithmetic coding")));
    assert_eq!(refused("four_components.jpg"), Err(Error::Unsupported("jpeg: four components")));
    assert_eq!(refused("sampling_3x1.jpg"), Err(Error::Unsupported("jpeg: sampling factors")));
    assert_eq!(whole(b"GIF89a not a picture this decoder reads"), Err(Error::NotAPicture));
    assert_eq!(whole(&[]), Err(Error::NotAPicture));
}

#[test]
fn test_reject_a_request_outside_the_picture() {
    use picture_decode::Rect;
    let bytes = file("b420_64x48.jpg");
    let limits = Limits::default();
    let outside = Want::tile(64, 48, Rect { x: 60, y: 0, w: 8, h: 8 });
    assert_eq!(decode(&bytes, &outside, &limits, &Serial).err(), Some(Error::BadRequest));
    let empty = Want::tile(64, 48, Rect { x: 0, y: 0, w: 0, h: 8 });
    assert_eq!(decode(&bytes, &empty, &limits, &Serial).err(), Some(Error::BadRequest));
    assert_eq!(decode(&bytes, &Want::fit(0, 10), &limits, &Serial).err(), Some(Error::BadRequest));
    let wrapping = Want::tile(64, 48, Rect { x: u32::MAX, y: 0, w: 2, h: 2 });
    assert_eq!(decode(&bytes, &wrapping, &limits, &Serial).err(), Some(Error::BadRequest));
}
