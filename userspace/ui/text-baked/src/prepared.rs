// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The prepared texts of one layout host (RFC-0057 "Text preparation contract"): each
//! text is walked by the pen once, and from then on every width costs additions. An entry holds
//! the pen's two sums (`Pen::sums`) at every place a line may break, and `breaks.rs` makes the
//! lines of any width from them.
//!
//! Two phases, because a layout pass allocates from an arena that is reset two frames later
//! (ADR-0065): [`PreparedTexts::sync`] is the only place that stores anything and runs BEFORE the
//! layout generation opens; inside the pass the store is only read. A text that is missing there
//! is measured directly, on one line, and counted.
//!
//! What is typed into a field leaves the store as soon as the scene stops naming it, and every
//! entry's text is overwritten when it goes. A host that showed a secret as ordinary text asks for
//! the same of every text ([`PreparedTexts::keep_only_shown`]). The store has no `Debug`: it holds
//! what is on screen.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `src/prepared_tests.rs`, `tests/dsl_apps_conformance/tests/resize_layout.rs`

pub use crate::breaks::lines;
use crate::breaks::{split, Mark, Run, Word};
use crate::measure_text::BakedTextMeasure;
use crate::{FontSize, Tracking};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::Cell;
use core::ops::Range;
use nexus_layout_types::{
    FxPx, LayoutNode, LineLayout, LineMetrics, MeasureText, PreparedTextHandle, TextFit, TextStyle,
    WhiteSpace,
};

/// What the store keeps of texts the scene no longer names (a page left, the other side of a size
/// class), in bytes: above it the ones unseen for longest go. A scene larger than this is held
/// whole and retains nothing else.
pub const RETAIN_BYTES: usize = 256 * 1024;

/// An app's heap (ADR-0093): the retained texts are at most a 256th of it.
const APP_HEAP: usize = 64 * 1024 * 1024;
const _: () = assert!(RETAIN_BYTES <= APP_HEAP / 256);

// The handle packs an entry index beside the line box.
const _: () = assert!(usize::BITS == 64);

/// Bit 63 of a handle: measured inside the pass, not stored.
const DIRECT: usize = 1 << 63;
/// Where a stored handle carries the line box (12 bits above the 32-bit entry index).
const STORED_LINE_SHIFT: u32 = 32;
/// Where a direct handle carries the line box (12 bits above the 20-bit width).
const DIRECT_LINE_SHIFT: u32 = 20;
const LINE_MASK: usize = 0xFFF;
/// The widest run a handle can name.
const WIDTH_MASK: usize = 0xF_FFFF;

/// The stamp of an entry that is let go (the first sync is 1).
const GONE: u64 = 0;

/// A free place in the index table.
const FREE: u32 = u32::MAX;

/// What the store did since it was last asked, and what it holds now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Texts walked by the pen in a sync: new content, or a new face for it.
    pub prepared: u32,
    /// Texts a pass asked for that no sync had prepared (measured directly).
    pub walked: u32,
    /// Words wider than their line that the pen walked again to break them inside.
    pub walked_words: u32,
    /// Bytes allocated by the store.
    pub bytes: usize,
    pub entries: u32,
}

/// What an entry is found by, beside its text.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    face: FontSize,
    tracking: Tracking,
    white_space: WhiteSpace,
}

impl Key {
    fn of(style: &TextStyle) -> Self {
        Self {
            face: BakedTextMeasure::font(style),
            tracking: BakedTextMeasure::tracking(style),
            white_space: style.white_space,
        }
    }

    /// FNV-1a over the text and the key.
    fn hash(&self, text: &str) -> u64 {
        let [lo, hi] = self.tracking.milli_em.to_le_bytes();
        let key =
            [self.face as u8, lo, hi, u8::from(self.tracking.tabular), self.white_space as u8];
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in text.bytes().chain(key) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        h ^ (h >> 32)
    }
}

struct Entry {
    text: Box<str>,
    /// Empty when the whole text is one word: its end is `end`.
    words: Box<[Word]>,
    hash: u64,
    /// The last sync whose scene named it.
    stamp: u64,
    /// The end of the whole run, trailing gap included: its natural width.
    end: Mark,
    key: Key,
    /// The content of a text field: kept only while the scene names it.
    typed: bool,
}

impl Entry {
    fn bytes(&self) -> usize {
        core::mem::size_of::<Entry>() + self.text.len() + core::mem::size_of_val(&*self.words)
    }

    fn run(&self) -> Run<'_> {
        let Key { face, tracking, .. } = self.key;
        Run { text: &self.text, words: &self.words, end: self.end, face, tracking }
    }

    fn natural(&self) -> i32 {
        self.run().natural().min(WIDTH_MASK as i32)
    }

    /// Whether the text is broken at `limit`: a run that fits, one that may not wrap and one that
    /// may have a single line are one line.
    fn wraps(&self, limit: i32, max_lines: Option<u32>) -> bool {
        self.key.white_space == WhiteSpace::Normal && max_lines != Some(1) && self.natural() > limit
    }
}

/// The store (see the module doc).
pub struct PreparedTexts {
    entries: Vec<Entry>,
    /// Open-addressed: `hash & (len - 1)` and onwards to the first free place.
    index: Vec<u32>,
    stamp: u64,
    /// Nothing is retained: an entry goes with the first sync whose scene does not name it.
    only_shown: bool,
    prepared: Cell<u32>,
    walked: Cell<u32>,
    walked_words: Cell<u32>,
}

impl Default for PreparedTexts {
    fn default() -> Self {
        Self::new()
    }
}

impl PreparedTexts {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: Vec::new(),
            stamp: 0,
            only_shown: false,
            prepared: Cell::new(0),
            walked: Cell::new(0),
            walked_words: Cell::new(0),
        }
    }

    /// A store that has prepared `scene`: for one layout of one scene.
    #[must_use]
    pub fn of(scene: &LayoutNode) -> Self {
        let mut store = Self::new();
        store.sync(scene);
        store
    }

    /// Prepares every text of `scene` that is not in the store yet, then lets go of what the
    /// scene no longer names as far as [`RETAIN_BYTES`] asks for it. MUST run outside a layout
    /// generation: what it stores outlives the frame. Handles of an earlier pass end here.
    pub fn sync(&mut self, scene: &LayoutNode) {
        self.stamp += 1;
        self.visit(scene, None);
        self.let_go();
    }

    /// From here on the store holds what the scene names and nothing else. For a host that put a
    /// secret on the screen: the store cannot tell it from any other text, so it must not outlast
    /// its showing. There is no way back; the price is that a page left is prepared anew.
    pub fn keep_only_shown(&mut self) {
        self.only_shown = true;
    }

    /// What happened since the last call, and what the store holds.
    pub fn take_counts(&self) -> Counts {
        let held: usize =
            self.entries.iter().map(|e| e.bytes() - core::mem::size_of::<Entry>()).sum();
        Counts {
            prepared: self.prepared.take(),
            walked: self.walked.take(),
            walked_words: self.walked_words.take(),
            bytes: held
                + self.entries.capacity() * core::mem::size_of::<Entry>()
                + self.index.capacity() * core::mem::size_of::<u32>(),
            entries: self.entries.len() as u32,
        }
    }

    /// The line ends of `content` in a box `width` pixels wide, as byte offsets where the next
    /// line starts — read them with [`lines`]. Empty for a text that is one line. The answer is
    /// the one [`MeasureText::layout_lines`] gave the layout.
    pub fn line_ends(
        &self,
        content: &str,
        style: &TextStyle,
        width: FxPx,
        max_lines: Option<u32>,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        let key = Key::of(style);
        let Some(entry) = self.find(key.hash(content), &key, content) else { return };
        let entry = &self.entries[entry];
        let limit = width.0.max(1);
        if max_lines != Some(0) && entry.wraps(limit, max_lines) {
            entry.run().break_lines(limit, max_lines, |line| out.push(line.next));
        }
    }

    fn visit(&mut self, node: &LayoutNode, fit: Option<TextFit>) {
        match node {
            LayoutNode::Text(text, _) => self.name(text.content.as_str(), &text.style, fit, false),
            LayoutNode::TextInput(input, _) => {
                let content = input.content.as_str();
                if !content.is_empty() {
                    self.name(content, &input.style, fit, true);
                } else {
                    let placeholder = input.placeholder.as_ref().map_or("", |p| p.as_str());
                    self.name(placeholder, &input.style, fit, false);
                }
            }
            LayoutNode::Stack(stack, _, children) => {
                children.iter().for_each(|c| self.visit(c, stack.text_fit.or(fit)));
            }
            LayoutNode::Grid(_, _, children) => {
                children.iter().for_each(|c| self.visit(c, fit));
            }
            LayoutNode::Spacer(_) => {}
        }
    }

    /// The scene names `content` in `style`. Under a `.textFit` the layout may ask for every face
    /// between the fit's bounds (`textfit.rs` steps the size down until the run fits) and for the
    /// style's own.
    fn name(&mut self, content: &str, style: &TextStyle, fit: Option<TextFit>, typed: bool) {
        let mut key = Key::of(style);
        self.keep(content, key, typed);
        if let Some(fit) = fit {
            let weight = BakedTextMeasure::weight(style.font_weight);
            let (min, max) = (fit.min.0, fit.max.0.max(fit.min.0));
            let rungs = FontSize::ALL.into_iter().map(FontSize::px);
            for px in core::iter::once(min).chain(rungs.filter(|px| (min + 1..=max).contains(px))) {
                let face = FontSize::nearest(px, weight);
                if face != key.face {
                    key.face = face;
                    self.keep(content, key, typed);
                }
            }
        }
    }

    fn keep(&mut self, content: &str, key: Key, typed: bool) {
        self.keep_hashed(key.hash(content), content, key, typed);
    }

    /// Stamps the entry of `content`, or makes one.
    fn keep_hashed(&mut self, hash: u64, content: &str, key: Key, typed: bool) {
        if let Some(entry) = self.find(hash, &key, content) {
            let entry = &mut self.entries[entry];
            // Typed once, typed for good: naming it elsewhere does not make it public.
            entry.typed |= typed;
            entry.stamp = self.stamp;
            return;
        }
        let breaks = key.white_space == WhiteSpace::Normal;
        let (words, end) = split(content, key.face, key.tracking, breaks);
        self.prepared.set(self.prepared.get().saturating_add(1));
        self.entries.push(Entry {
            text: Box::from(content),
            words: words.into_boxed_slice(),
            hash,
            stamp: self.stamp,
            end,
            key,
            typed,
        });
        if self.entries.len() * 2 > self.index.len() {
            self.reindex();
        } else {
            place(&mut self.index, hash, self.entries.len() as u32 - 1);
        }
    }

    fn find(&self, hash: u64, key: &Key, content: &str) -> Option<usize> {
        let mask = self.index.len().checked_sub(1)?;
        let mut at = hash as usize & mask;
        // The table is at most half full: a free place ends every search.
        while let Some(&entry) = self.index.get(at).filter(|&&e| e != FREE) {
            if let Some(e) = self.entries.get(entry as usize) {
                if e.hash == hash && e.key == *key && *e.text == *content {
                    return Some(entry as usize);
                }
            }
            at = (at + 1) & mask;
        }
        None
    }

    fn reindex(&mut self) {
        let len = (self.entries.len() * 2).next_power_of_two().max(16);
        self.index.clear();
        self.index.shrink_to(len);
        self.index.resize(len, FREE);
        for (i, entry) in self.entries.iter().enumerate() {
            place(&mut self.index, entry.hash, i as u32);
        }
    }

    /// Drops typed texts the scene stopped naming (every text after
    /// [`keep_only_shown`](Self::keep_only_shown)), then the longest unseen while the store holds
    /// more than [`RETAIN_BYTES`]. An entry of this sync's scene never goes.
    fn let_go(&mut self) {
        let now = self.stamp;
        let mut bytes: usize = self.entries.iter().map(Entry::bytes).sum();
        let all = self.only_shown;
        for e in self.entries.iter_mut().filter(|e| (all || e.typed) && e.stamp != now) {
            bytes -= e.bytes();
            e.stamp = GONE;
        }
        if bytes > RETAIN_BYTES {
            let unseen = |e: &Entry| e.stamp != now && e.stamp != GONE;
            let mut order: Vec<(u64, usize)> = (self.entries.iter().enumerate())
                .filter(|(_, e)| unseen(e))
                .map(|(i, e)| (e.stamp, i))
                .collect();
            order.sort_unstable();
            for (_, i) in order {
                if bytes <= RETAIN_BYTES {
                    break;
                }
                bytes -= self.entries[i].bytes();
                self.entries[i].stamp = GONE;
            }
        }
        let goes = |e: &Entry| e.stamp == GONE;
        if !self.entries.iter().any(goes) {
            return;
        }
        self.entries.retain(|e| !goes(e));
        if self.entries.capacity() > self.entries.len() * 2 {
            self.entries.shrink_to_fit();
        }
        self.reindex();
    }
}

fn place(index: &mut [u32], hash: u64, entry: u32) {
    let mask = index.len() - 1;
    let mut at = hash as usize & mask;
    while index[at] != FREE {
        at = (at + 1) & mask;
    }
    index[at] = entry;
}

/// What was on screen — or typed — is overwritten before its memory is given back.
impl Drop for Entry {
    fn drop(&mut self) {
        let mut text = core::mem::take(&mut self.text).into_boxed_bytes();
        text.fill(0);
        core::hint::black_box(&text);
    }
}

impl MeasureText for PreparedTexts {
    fn prepare(
        &self,
        content: &nexus_layout_types::TextContent,
        style: &TextStyle,
    ) -> PreparedTextHandle {
        let (key, content) = (Key::of(style), content.as_str());
        let line_box = BakedTextMeasure::line_box(style) & LINE_MASK;
        if let Some(entry) = self.find(key.hash(content), &key, content) {
            return PreparedTextHandle((line_box << STORED_LINE_SHIFT) | entry);
        }
        // Not stored: this memory belongs to the pass (see the module doc).
        self.walked.set(self.walked.get().saturating_add(1));
        let width = crate::measure(content.chars(), key.face, key.tracking) as usize;
        PreparedTextHandle(DIRECT | (line_box << DIRECT_LINE_SHIFT) | width.min(WIDTH_MASK))
    }

    fn measure_width(&self, handle: &PreparedTextHandle) -> FxPx {
        FxPx::new(match self.entry(handle) {
            Some(entry) => entry.natural(),
            None if handle.0 & DIRECT != 0 => (handle.0 & WIDTH_MASK) as i32,
            None => 0,
        })
    }

    fn layout_lines(
        &self,
        handle: &PreparedTextHandle,
        width: FxPx,
        max_lines: Option<u32>,
    ) -> LineLayout {
        let height = Self::line_height(handle);
        let mut lines = Vec::new();
        self.each_line(handle, width, max_lines, |text_range, width| {
            lines.push(LineMetrics { text_range, width, baseline: height, height });
        });
        LineLayout { lines, natural_width: self.measure_width(handle) }
    }

    /// Without the list: the pass's memory is a bump that takes nothing back, and a text deep in a
    /// page is asked for again on every level above it.
    fn lines_size(
        &self,
        handle: &PreparedTextHandle,
        width: FxPx,
        max_lines: Option<u32>,
    ) -> (FxPx, FxPx) {
        let (mut widest, mut height) = (None, FxPx::ZERO);
        self.each_line(handle, width, max_lines, |_, line| {
            widest = widest.max(Some(line));
            height += Self::line_height(handle);
        });
        (widest.unwrap_or(width), height)
    }
}

impl PreparedTexts {
    /// The lines of a prepared text at `width`: what each draws, and how wide it is.
    fn each_line(
        &self,
        handle: &PreparedTextHandle,
        width: FxPx,
        max_lines: Option<u32>,
        mut line: impl FnMut(Range<usize>, FxPx),
    ) {
        let entry = self.entry(handle);
        let limit = width.max(FxPx::ONE);
        match entry {
            _ if max_lines == Some(0) => {}
            Some(entry) if entry.wraps(limit.0, max_lines) => {
                let walked = entry.run().break_lines(limit.0, max_lines, |l| {
                    line(l.start as usize..l.end as usize, FxPx::new(l.width).min(limit));
                });
                self.walked_words.set(self.walked_words.get().saturating_add(walked));
            }
            // A direct handle does not know the text's length: `0..usize::MAX` is all of it.
            _ => {
                let len = entry.map_or(usize::MAX, |e| e.text.len());
                line(0..len, self.measure_width(handle).min(limit));
            }
        }
    }

    fn line_height(handle: &PreparedTextHandle) -> FxPx {
        let shift = if handle.0 & DIRECT != 0 { DIRECT_LINE_SHIFT } else { STORED_LINE_SHIFT };
        FxPx::new(((handle.0 >> shift) & LINE_MASK) as i32)
    }

    fn entry(&self, handle: &PreparedTextHandle) -> Option<&Entry> {
        if handle.0 & DIRECT != 0 {
            return None;
        }
        self.entries.get(handle.0 & u32::MAX as usize)
    }
}

#[cfg(test)]
#[path = "prepared_tests.rs"]
mod tests;
