// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Where a text breaks into lines, and how wide each line is — by arithmetic on what one
//! walk of the pen left (RFC-0057 "Text preparation contract"). [`split`] walks a text once and
//! keeps the pen's two sums at every place it may break; [`Run::break_lines`] adds words up for
//! any width. A line's width is the difference of the sums at its ends through the pen's own
//! formula (`Pen::width_of`), so it is what a fresh pen measures over exactly that line.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal (`lines` is what a painter reads line ends with)
//! TEST_COVERAGE: `src/prepared_tests.rs`

use crate::ladder::face;
use crate::pen::Pen;
use crate::{FontSize, Tracking};
use alloc::vec::Vec;

/// A place in a text: its byte, and the pen's sums there. For a glyph that starts something the
/// sums are taken after the kerning into it, so what follows counts as a fresh pen counts it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Mark {
    byte: u32,
    whole: i32,
    glyphs: u32,
}

/// What may not be split: from one break opportunity to the next, without the gap behind it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Word {
    start: Mark,
    end: Mark,
    /// A newline follows: the line ends here whatever still fits.
    forced: bool,
}

/// One line: `[start, end)` is what is drawn, `next` where the following line starts.
pub(crate) struct Line {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) next: u32,
    pub(crate) width: i32,
}

/// A text with what its one walk left.
pub(crate) struct Run<'a> {
    pub(crate) text: &'a str,
    /// Empty when the whole text is one word.
    pub(crate) words: &'a [Word],
    /// The end of the whole run, a trailing gap included.
    pub(crate) end: Mark,
    pub(crate) face: FontSize,
    pub(crate) tracking: Tracking,
}

impl Run<'_> {
    /// The width of the whole run on one line.
    pub(crate) fn natural(&self) -> i32 {
        self.span(Mark::default(), self.end)
    }

    fn span(&self, from: Mark, to: Mark) -> i32 {
        let (whole, glyphs) = (to.whole - from.whole, i64::from(to.glyphs - from.glyphs));
        Pen::width_of(face(self.face), self.tracking, whole, glyphs) as i32
    }

    /// The lines of the text at `limit` pixels, at most `max_lines` of them. When text remains
    /// behind the last allowed line, that line runs to the end of the text: a run wider than its
    /// box, which the painter cuts with the ellipsis. Returns the words broken inside.
    pub(crate) fn break_lines(
        &self,
        limit: i32,
        max_lines: Option<u32>,
        mut line: impl FnMut(Line),
    ) -> u32 {
        let whole = [Word { start: Mark::default(), end: self.end, forced: false }];
        let words = if self.words.is_empty() { &whole[..] } else { self.words };
        // Behind the last drawn glyph only gaps remain.
        let last = words.iter().rev().find(|w| w.end.byte > w.start.byte).map(|w| w.end);
        let len = self.text.len() as u32;
        let (mut w, mut start, mut n, mut walked) = (0, words[0].start, 0u32, 0u32);
        while w < words.len() {
            n += 1;
            let mut fit = None;
            for (i, word) in words.iter().enumerate().skip(w) {
                if self.span(start, word.end) > limit {
                    break;
                }
                fit = Some(i);
                if word.forced {
                    break;
                }
            }
            // Where the line ends, and what the next one starts with.
            let (end, width, next) = match fit {
                Some(i) => (words[i].end, self.span(start, words[i].end), (i + 1, None)),
                None => {
                    walked += u32::from(start.byte == words[w].start.byte);
                    let (end, width, cut) = self.break_inside(start, words[w].end, limit);
                    (end, width, if cut.is_some() { (w, cut) } else { (w + 1, None) })
                }
            };
            let resume = next.1.or_else(|| words.get(next.0).map(|word| word.start));
            let next_byte = resume.map_or(len, |mark| mark.byte);
            if resume.is_some() && max_lines == Some(n) {
                let last = last.filter(|last| last.byte > start.byte).unwrap_or(start);
                let width = self.span(start, last).min(limit);
                line(Line { start: start.byte, end: last.byte, next: len, width });
                break;
            }
            line(Line { start: start.byte, end: end.byte, next: next_byte, width });
            let Some(resume) = resume else { break };
            (w, start) = (next.0, resume);
        }
        walked
    }

    /// The part of the word from `from` to `to` that fits `limit`, at least one glyph: where it
    /// ends, its width, and where the rest starts.
    fn break_inside(&self, from: Mark, to: Mark, limit: i32) -> (Mark, i32, Option<Mark>) {
        let rest = self.text.get(from.byte as usize..to.byte as usize).unwrap_or("");
        let mut pen = Pen::new(face(self.face), self.tracking);
        let (mut end, mut width) = (from, 0);
        for (at, ch) in rest.char_indices() {
            let mark = start_of(&mut pen, ch, from.byte as usize + at);
            if at > 0 && pen.width() > limit {
                let (whole, glyphs) = (from.whole + mark.whole, from.glyphs + mark.glyphs);
                return (end, width, Some(Mark { byte: mark.byte, whole, glyphs }));
            }
            if !is_gap(ch) {
                end.byte = mark.byte + ch.len_utf8() as u32;
                width = pen.width().max(0);
            }
        }
        (end, width, None)
    }
}

/// Places `ch` and says where it starts: the sums before it, the kerning into it included.
fn start_of(pen: &mut Pen, ch: char, byte: usize) -> Mark {
    pen.place(ch);
    let (whole, glyphs) = pen.sums_at_glyph();
    Mark { byte: byte as u32, whole, glyphs: glyphs as u32 }
}

/// Where the pen stands behind the glyph that ends at `byte`.
fn end_at(pen: &Pen, byte: usize) -> Mark {
    let (whole, glyphs) = pen.sums();
    Mark { byte: byte as u32, whole, glyphs: glyphs as u32 }
}

/// What a line drops at its end: a run of spaces, a zero-width space, the newline that ended it.
pub(crate) fn is_gap(ch: char) -> bool {
    matches!(ch, ' ' | '\u{200B}' | '\n')
}

/// The words of `text` (none when it may not break, or is one word) and the pen's sums at its end.
/// The break places are the subset of UAX #14 the contract names: behind a run of spaces, behind a
/// hyphen between two letters, at U+200B, and always at a newline. U+00A0 is a glyph like any
/// other. Spaces a line starts with belong to its first word.
pub(crate) fn split(
    text: &str,
    size: FontSize,
    tracking: Tracking,
    breaks: bool,
) -> (Vec<Word>, Mark) {
    let mut pen = Pen::new(face(size), tracking);
    let mut words = Vec::new();
    let mut open: Option<Word> = None;
    let (mut inked, mut in_gap) = (false, false);
    let mut before = [' '; 2];
    for (at, ch) in text.char_indices() {
        let start = start_of(&mut pen, ch, at);
        if !breaks {
            continue;
        }
        let hyphen = before[1] == '-' && before[0].is_alphabetic() && ch.is_alphabetic();
        if hyphen || (in_gap && !is_gap(ch)) {
            words.extend(open.take());
        }
        let word = open.get_or_insert_with(|| {
            (inked, in_gap) = (false, false);
            Word { start, end: start, forced: false }
        });
        if !is_gap(ch) {
            inked = true;
            word.end = end_at(&pen, at + ch.len_utf8());
        } else if ch == '\n' {
            word.forced = true;
            words.extend(open.take());
        } else {
            in_gap = inked;
        }
        before = [before[1], ch];
    }
    words.extend(open);
    let end = end_at(&pen, text.len());
    // One word that is the whole text needs no table: its end is the run's.
    if words.len() == 1 && words[0].end.byte == end.byte {
        words.clear();
    }
    (words, end)
}

/// The lines of `content` as the painter draws them, from what `PreparedTexts::line_ends` said.
/// No ends: the text is one line and is drawn as it is.
pub fn lines<'a>(content: &'a str, ends: &'a [u32]) -> impl Iterator<Item = &'a str> + 'a {
    let whole = ends.is_empty().then_some(content);
    let mut start = 0;
    whole.into_iter().chain(ends.iter().map(move |&end| {
        let line = content.get(start..end as usize).unwrap_or("");
        start = end as usize;
        line.trim_end_matches(is_gap)
    }))
}
