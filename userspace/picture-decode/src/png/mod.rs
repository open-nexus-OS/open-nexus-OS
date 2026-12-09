// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the PNG decoder (RFC-0123 §1): every colour type and bit depth of the standard,
//! interlaced or not. Chunks are walked with their CRC checked, the IDAT chunks feed the
//! inflater piece by piece, and scanlines are pulled as the scaler asks for them — the working
//! set is two scanlines and the inflater's window, whatever the picture's height. An
//! interlaced picture is the exception the contract names: its seven passes are placed into
//! one buffer of the whole picture, counted against the caller's limit.
//!
//! Nothing is inflated beyond the bytes the header's dimensions need; a stream that holds more
//! is refused when its end is checked (a whole-picture decode checks it, a region that ends
//! above the last row does not read that far).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/conformance.rs (the corpus, byte-equal), tests/reject.rs

mod rows;

use crate::budget::Budget;
use crate::checksum::crc32;
use crate::inflate::{Feed, Inflate};
use crate::scale::{ScalePlan, Scaler};
use crate::{Error, Format, Info, Limits, Rect, Step};
use alloc::vec::Vec;
use rows::{premul, unfilter, Expand};

pub(crate) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Native rows one step reads at most (the chunk a cancel waits for).
const ROWS_A_STEP: usize = 64;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u8,
    pub(crate) color: u8,
    pub(crate) interlaced: bool,
}

impl Header {
    const fn channels(&self) -> usize {
        match self.color {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        }
    }

    /// The bytes of a scanline of `width` pixels, without its filter byte.
    const fn row_bytes(&self, width: usize) -> usize {
        (width * self.channels() * self.depth as usize).div_ceil(8)
    }

    /// The filter's pixel distance in bytes.
    const fn unit(&self) -> usize {
        let bits = self.channels() * self.depth as usize;
        if bits < 8 {
            1
        } else {
            bits / 8
        }
    }
}

/// What `tRNS` makes transparent, where the colour type has no alpha of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trns {
    None,
    Gray(u16),
    Rgb(u16, u16, u16),
}

struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
}

/// The chunks of a file after its signature, each with its CRC checked.
#[derive(Clone)]
struct Chunks<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Chunks<'a> {
    fn next(&mut self) -> Result<Chunk<'a>, Error> {
        let head = self.bytes.get(self.pos..self.pos + 8).ok_or(Error::Truncated)?;
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len > 0x7FFF_FFFF {
            return Err(Error::Malformed("png: chunk length"));
        }
        let kind = [head[4], head[5], head[6], head[7]];
        let start = self.pos + 8;
        let end = start.checked_add(len).ok_or(Error::Truncated)?;
        let data = self.bytes.get(start..end).ok_or(Error::Truncated)?;
        let stored = self.bytes.get(end..end + 4).ok_or(Error::Truncated)?;
        let stored = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
        if crc32(&[&kind, data]) != stored {
            return Err(Error::BadChecksum);
        }
        self.pos = end + 4;
        Ok(Chunk { kind, data })
    }
}

/// The IDAT chunks as the inflater's input, and what follows them.
pub(crate) struct IdatFeed<'a> {
    chunks: Chunks<'a>,
    first: Option<&'a [u8]>,
    /// The chunk that ended the IDAT run, kept for the walk to IEND.
    after: Option<[u8; 4]>,
}

impl<'a> Feed<'a> for IdatFeed<'a> {
    fn next(&mut self) -> Result<Option<&'a [u8]>, Error> {
        if let Some(first) = self.first.take() {
            return Ok(Some(first));
        }
        if self.after.is_some() {
            return Ok(None);
        }
        let chunk = self.chunks.next()?;
        if &chunk.kind == b"IDAT" {
            return Ok(Some(chunk.data));
        }
        self.after = Some(chunk.kind);
        Ok(None)
    }
}

impl IdatFeed<'_> {
    /// The file must close with IEND; a second run of IDAT is a contradiction.
    fn close(&mut self) -> Result<(), Error> {
        let mut kind = match self.after {
            Some(kind) => kind,
            None => self.chunks.next()?.kind,
        };
        loop {
            match &kind {
                b"IEND" => return Ok(()),
                b"IDAT" => return Err(Error::Malformed("png: IDAT after other chunks")),
                _ => kind = self.chunks.next()?.kind,
            }
        }
    }
}

fn header<'a>(bytes: &'a [u8], limits: &Limits) -> Result<(Header, Chunks<'a>), Error> {
    if bytes.len() < 8 || bytes[..8] != SIGNATURE {
        return Err(Error::NotAPicture);
    }
    let mut chunks = Chunks { bytes, pos: 8 };
    let ihdr = chunks.next()?;
    if &ihdr.kind != b"IHDR" || ihdr.data.len() != 13 {
        return Err(Error::Malformed("png: IHDR"));
    }
    let d = ihdr.data;
    let header = Header {
        width: u32::from_be_bytes([d[0], d[1], d[2], d[3]]),
        height: u32::from_be_bytes([d[4], d[5], d[6], d[7]]),
        depth: d[8],
        color: d[9],
        interlaced: d[12] == 1,
    };
    let depths: &[u8] = match header.color {
        0 => &[1, 2, 4, 8, 16],
        3 => &[1, 2, 4, 8],
        2 | 4 | 6 => &[8, 16],
        _ => return Err(Error::Malformed("png: colour type")),
    };
    if !depths.contains(&header.depth) || d[10] != 0 || d[11] != 0 || d[12] > 1 {
        return Err(Error::Malformed("png: IHDR values"));
    }
    if header.width == 0
        || header.height == 0
        || header.width > 0x7FFF_FFFF
        || header.height > 0x7FFF_FFFF
    {
        return Err(Error::Malformed("png: dimensions"));
    }
    limits.admit(header.width, header.height)?;
    Ok((header, chunks))
}

/// The headers only.
pub(crate) fn probe(bytes: &[u8], limits: &Limits) -> Result<Info, Error> {
    let (header, mut chunks) = header(bytes, limits)?;
    let mut alpha = matches!(header.color, 4 | 6);
    // `tRNS` stands before the first IDAT; a file that ends before it has no picture.
    loop {
        let chunk = chunks.next()?;
        match &chunk.kind {
            b"tRNS" => alpha = true,
            b"IDAT" => break,
            b"IEND" => return Err(Error::Malformed("png: no IDAT")),
            _ => {}
        }
    }
    Ok(Info {
        format: Format::Png,
        width: header.width,
        height: header.height,
        alpha,
        orientation: 1,
        progressive: header.interlaced,
    })
}

/// Where the scanlines come from: the stream, or the placed passes of an interlaced picture.
struct Lines<'a> {
    header: Header,
    palette: [[u8; 4]; 256],
    entries: usize,
    trns: Trns,
    inflate: Inflate<'a, IdatFeed<'a>>,
    cur: Vec<u8>,
    prev: Vec<u8>,
    /// The next scanline the stream holds.
    next: usize,
    /// An interlaced picture, whole, as premultiplied BGRA (empty: not interlaced, or not yet
    /// placed).
    placed: Vec<u8>,
    /// The first column a native row yields.
    x0: usize,
    /// Scanlines read since the last step began.
    read: usize,
    closed: bool,
}

impl Lines<'_> {
    fn expand(&self) -> Expand<'_> {
        Expand {
            header: &self.header,
            palette: &self.palette,
            entries: self.entries,
            trns: self.trns,
        }
    }

    /// Reads the next scanline of a pass `width` pixels wide into `cur`.
    fn read_line(&mut self, width: usize) -> Result<(), Error> {
        let bytes = self.header.row_bytes(width);
        let raw = self.inflate.take(1 + bytes)?;
        core::mem::swap(&mut self.cur, &mut self.prev);
        self.cur[..bytes].copy_from_slice(&raw[1..]);
        let filter = raw[0];
        unfilter(filter, &mut self.cur[..bytes], &self.prev[..bytes], self.header.unit())?;
        self.read += 1;
        Ok(())
    }

    /// Scanline `row` from column `x0` on, as premultiplied BGRA.
    fn native(&mut self, row: usize, out: &mut [u8]) -> Result<(), Error> {
        let x0 = self.x0;
        if self.header.interlaced {
            let stride = self.header.width as usize * 4;
            let at = row * stride + x0 * 4;
            out.copy_from_slice(&self.placed[at..at + out.len()]);
            return Ok(());
        }
        let width = self.header.width as usize;
        while self.next <= row {
            self.read_line(width)?;
            self.next += 1;
        }
        let bytes = self.header.row_bytes(width);
        self.expand().run(&self.cur[..bytes], x0, out)
    }

    /// Places the seven passes of an interlaced picture (PNG §8.2).
    fn place(&mut self, budget: &mut Budget) -> Result<(), Error> {
        const START_X: [usize; 7] = [0, 4, 0, 2, 0, 1, 0];
        const START_Y: [usize; 7] = [0, 0, 4, 0, 2, 0, 1];
        const STEP_X: [usize; 7] = [8, 8, 4, 4, 2, 2, 1];
        const STEP_Y: [usize; 7] = [8, 8, 8, 4, 4, 2, 2];
        let (width, height) = (self.header.width as usize, self.header.height as usize);
        self.placed = budget.vec(width.checked_mul(height * 4).ok_or(Error::TooLarge)?)?;
        let mut line: Vec<u8> = budget.vec(width * 4)?;
        for pass in 0..7 {
            let pass_w = (width + STEP_X[pass] - 1 - START_X[pass].min(width)) / STEP_X[pass];
            let pass_h = (height + STEP_Y[pass] - 1 - START_Y[pass].min(height)) / STEP_Y[pass];
            if pass_w == 0 || pass_h == 0 || START_X[pass] >= width || START_Y[pass] >= height {
                continue;
            }
            let bytes = self.header.row_bytes(pass_w);
            self.cur[..bytes].fill(0);
            for r in 0..pass_h {
                self.read_line(pass_w)?;
                self.expand().run(&self.cur[..bytes], 0, &mut line[..pass_w * 4])?;
                let y = START_Y[pass] + r * STEP_Y[pass];
                let row = &mut self.placed[y * width * 4..(y + 1) * width * 4];
                for (i, px) in line[..pass_w * 4].as_chunks::<4>().0.iter().enumerate() {
                    let x = START_X[pass] + i * STEP_X[pass];
                    row[x * 4..x * 4 + 4].copy_from_slice(px);
                }
            }
        }
        budget.give(width * 4);
        Ok(())
    }

    /// The stream and the file must end where the picture does.
    fn close(&mut self) -> Result<(), Error> {
        if !self.closed {
            self.inflate.finish()?;
            self.inflate.feed_mut().close()?;
            self.closed = true;
        }
        Ok(())
    }
}

/// A PNG decode in progress.
pub(crate) struct Png<'a> {
    lines: Lines<'a>,
    plan: ScalePlan,
    scaler: Scaler,
    next_target: usize,
}

impl<'a> Png<'a> {
    /// The picture brought to `scaled`, of which `window` is decoded.
    pub(crate) fn new(
        bytes: &'a [u8],
        scaled: (u32, u32),
        window: Rect,
        limits: &Limits,
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let (header, mut chunks) = header(bytes, limits)?;
        let mut palette = [[0u8, 0, 0, 255]; 256];
        let mut entries = 0;
        let mut trns = Trns::None;
        let first = loop {
            let chunk = chunks.next()?;
            match &chunk.kind {
                b"PLTE" => {
                    if chunk.data.len() % 3 != 0 || chunk.data.len() > 768 || entries != 0 {
                        return Err(Error::Malformed("png: PLTE"));
                    }
                    entries = chunk.data.len() / 3;
                    for (entry, rgb) in palette.iter_mut().zip(chunk.data.as_chunks::<3>().0.iter())
                    {
                        *entry = [rgb[2], rgb[1], rgb[0], 255];
                    }
                }
                b"tRNS" => match header.color {
                    0 if chunk.data.len() == 2 => {
                        trns = Trns::Gray(u16::from_be_bytes([chunk.data[0], chunk.data[1]]));
                    }
                    2 if chunk.data.len() == 6 => {
                        let d = chunk.data;
                        trns = Trns::Rgb(
                            u16::from_be_bytes([d[0], d[1]]),
                            u16::from_be_bytes([d[2], d[3]]),
                            u16::from_be_bytes([d[4], d[5]]),
                        );
                    }
                    3 if chunk.data.len() <= entries => {
                        for (entry, &a) in palette.iter_mut().zip(chunk.data) {
                            *entry =
                                [premul(entry[0], a), premul(entry[1], a), premul(entry[2], a), a];
                        }
                    }
                    _ => return Err(Error::Malformed("png: tRNS")),
                },
                b"IDAT" => break chunk.data,
                b"IEND" => return Err(Error::Malformed("png: no IDAT")),
                // A chunk a decoder must understand, and this one does not.
                kind if kind[0] & 0x20 == 0 => {
                    return Err(Error::Unsupported("png: critical chunk"))
                }
                _ => {}
            }
        };
        if header.color == 3 && entries == 0 {
            return Err(Error::Malformed("png: palette missing"));
        }
        // 8-bit gray compares its `tRNS` key on the low byte it has.
        if let (Trns::Gray(key), true) = (trns, header.depth < 16) {
            trns = Trns::Gray(key & ((1u16 << header.depth) - 1));
        }
        if let (Trns::Rgb(r, g, b), 8) = (trns, header.depth) {
            trns = Trns::Rgb(r & 0xFF, g & 0xFF, b & 0xFF);
        }
        let width = header.width as usize;
        let line_bytes = header.row_bytes(width);
        let feed = IdatFeed { chunks, first: Some(first), after: None };
        let inflate = Inflate::new(feed, 1 + line_bytes, budget)?;
        let opaque = !matches!(header.color, 4 | 6)
            && trns == Trns::None
            && palette.iter().take(entries.max(1)).all(|e| e[3] == 255);
        let plan = ScalePlan::new(
            (width, header.height as usize),
            (scaled.0 as usize, scaled.1 as usize),
            window,
            opaque,
        )?;
        let scaler = Scaler::new(&plan)?;
        Ok(Self {
            lines: Lines {
                header,
                palette,
                entries,
                trns,
                inflate,
                cur: budget.vec(line_bytes)?,
                prev: budget.vec(line_bytes)?,
                next: 0,
                placed: Vec::new(),
                x0: plan.src_x0,
                read: 0,
                closed: false,
            },
            next_target: plan.win_y,
            plan,
            scaler,
        })
    }

    /// Decodes the next chunk of rows into `out`.
    pub(crate) fn step(
        &mut self,
        out: &mut [u8],
        stride: usize,
        budget: &mut Budget,
    ) -> Result<Step, Error> {
        let Self { lines, plan, scaler, next_target } = self;
        if lines.header.interlaced && lines.placed.is_empty() {
            lines.place(budget)?;
            return Ok(Step::More { rows: 0 });
        }
        lines.read = 0;
        let end = plan.win_y + plan.win_h;
        while *next_target < end && lines.read < ROWS_A_STEP {
            let row = &mut out[(*next_target - plan.win_y) * stride..];
            scaler.row(plan, *next_target, row, |n, native| lines.native(n, native))?;
            *next_target += 1;
            if lines.header.interlaced && *next_target % ROWS_A_STEP == 0 {
                break;
            }
        }
        if *next_target < end {
            return Ok(Step::More { rows: (*next_target - plan.win_y) as u32 });
        }
        // A decode that read the last scanline answers for the whole file.
        if lines.header.interlaced || lines.next == lines.header.height as usize {
            lines.close()?;
        }
        Ok(Step::Done)
    }
}
