// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Shared by the integration tests: the corpus and its manifest, a CRC-32, bands on threads.

#![allow(dead_code)]

use picture_decode::Bands;
use std::path::PathBuf;

pub struct Entry {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub crc: u32,
}

pub fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

pub fn manifest() -> Vec<Entry> {
    let text = std::fs::read_to_string(corpus_dir().join("manifest.txt")).expect("manifest");
    text.lines()
        .map(|line| {
            let mut parts = line.split(' ');
            Entry {
                name: parts.next().expect("name").to_string(),
                width: parts.next().expect("width").parse().expect("width"),
                height: parts.next().expect("height").parse().expect("height"),
                crc: u32::from_str_radix(parts.next().expect("crc"), 16).expect("crc"),
            }
        })
        .collect()
}

pub fn file(name: &str) -> Vec<u8> {
    std::fs::read(corpus_dir().join(name)).unwrap_or_else(|err| panic!("{name}: {err}"))
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &byte in data {
        c ^= u32::from(byte);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Bands on real threads, `threads` at a time, cut where the decoder says.
pub struct Threads(pub usize);

impl Bands for Threads {
    fn run(
        &self,
        rows: &mut [u8],
        stride: usize,
        band_rows: usize,
        band: &(dyn Fn(usize, &mut [u8]) + Sync),
    ) {
        let band_rows = band_rows.max(1);
        let mut chunks: Vec<(usize, &mut [u8])> = rows
            .chunks_mut(stride * band_rows)
            .enumerate()
            .map(|(i, chunk)| (i * band_rows, chunk))
            .collect();
        while !chunks.is_empty() {
            let take = chunks.len().min(self.0.max(1));
            let wave: Vec<(usize, &mut [u8])> = chunks.drain(..take).collect();
            std::thread::scope(|scope| {
                for (first, chunk) in wave {
                    scope.spawn(move || band(first, chunk));
                }
            });
        }
    }
}

/// The marker segments of a JPEG file: the marker, where its `FF` stands, and where the next
/// segment begins (a scan's entropy-coded data belongs to its header).
pub fn jpeg_segments(data: &[u8]) -> Vec<(u8, usize, usize)> {
    let mut segments = Vec::new();
    let mut pos = 0;
    while pos + 1 < data.len() {
        assert_eq!(data[pos], 0xFF, "marker at {pos}");
        let marker = data[pos + 1];
        let mut end = pos + 2;
        if !matches!(marker, 0xD0..=0xD9 | 0x01) {
            end += usize::from(u16::from_be_bytes([data[end], data[end + 1]]));
        }
        if marker == 0xDA {
            while end + 1 < data.len()
                && !(data[end] == 0xFF && !matches!(data[end + 1], 0 | 0xD0..=0xD7 | 0xFF))
            {
                end += 1;
            }
        }
        segments.push((marker, pos, end));
        pos = end;
    }
    segments
}

/// A PNG chunk with its length and checksum.
pub fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[4..]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

/// A PNG of 8-bit gray with the given compressed stream as its one `IDAT`.
pub fn png_gray(width: u32, height: u32, zlib: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = width.to_be_bytes().to_vec();
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 0, 0, 0, 0]);
    out.extend(png_chunk(b"IHDR", &header));
    out.extend(png_chunk(b"IDAT", zlib));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

/// A zlib stream of `data` in stored blocks.
pub fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(chunk) = chunks.next() {
        out.push(u8::from(chunks.peek().is_none()));
        out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}
