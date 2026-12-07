// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the pictures of one app (RFC-0123 §3): per file its facts once they are known,
//! the pieces decoded so far, where the user moved it, and when it was last in a layout. The
//! table is bounded in pictures and in bytes; what no layout shows goes first, then tiles,
//! never the base of a picture on the screen. Naming a picture allocates nothing (`Table`).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::plan::Window;
use crate::row::Piece;

/// Pictures an app's table holds.
pub const MAX_PICTURES: usize = 1024;
/// Tiles one picture keeps.
pub const MAX_TILES: usize = 32;
/// The longest path a picture is named by, in bytes.
pub const PATH_MAX: usize = 255;

/// What is known of a picture once its headers were read.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Facts {
    pub width: u32,
    pub height: u32,
    pub alpha: bool,
}

/// How far a picture is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    /// Asked for; nothing to show yet.
    #[default]
    Waiting,
    /// At least its whole is there.
    Shown,
    /// Refused, with the reason's code (`0`: the file could not be read).
    Failed(u8),
}

/// What the painter reads of one picture.
#[derive(Clone)]
pub struct Snapshot {
    pub facts: Option<Facts>,
    pub pan: Option<(i32, i32)>,
    /// `None`: nothing decoded yet.
    pub pieces: Option<Arc<Vec<Piece>>>,
}

impl Snapshot {
    #[must_use]
    pub fn pieces(&self) -> &[Piece] {
        self.pieces.as_deref().map_or(&[], Vec::as_slice)
    }
}

/// One picture's place. All of it is zero while the place is free, and nothing of it lives
/// on the heap until a piece arrives: naming a picture allocates nothing (see [`Table`]).
struct Entry {
    /// `0`: free. Otherwise the serial above the place's index ([`Table::slot`]).
    id: u32,
    path: [u8; PATH_MAX],
    path_len: u8,
    /// `width == 0`: not known yet.
    facts: Facts,
    phase: Phase,
    panned: bool,
    pan: (i32, i32),
    pieces: Option<Arc<Vec<Piece>>>,
    seen: u32,
}

impl Entry {
    const FREE: Self = Self {
        id: 0,
        path: [0; PATH_MAX],
        path_len: 0,
        facts: Facts { width: 0, height: 0, alpha: false },
        phase: Phase::Waiting,
        panned: false,
        pan: (0, 0),
        pieces: None,
        seen: 0,
    };

    fn path(&self) -> &[u8] {
        &self.path[..usize::from(self.path_len)]
    }

    fn pieces(&self) -> &[Piece] {
        self.pieces.as_deref().map_or(&[], Vec::as_slice)
    }
}

/// The table: a fixed number of places, so that NAMING a picture ([`Table::intern`])
/// allocates nothing. A layout names its pictures while it is being built, and what an app
/// builds a frame in is not memory that lasts (its frame arena, ADR-0065) — a table that
/// grew there would be overwritten two frames later. Pieces arrive beside the frame and are
/// the only thing here on the heap.
pub struct Table {
    serial: u32,
    round: u32,
    /// Each place's path hash (`0`: free) — what a lookup by path scans.
    hashes: [u32; MAX_PICTURES],
    entries: [Entry; MAX_PICTURES],
}

/// FNV-1a over the path, never `0`.
fn hash(path: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for byte in path {
        h = (h ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }
    h.max(1)
}

impl Table {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            serial: 0,
            round: 0,
            hashes: [0; MAX_PICTURES],
            entries: [Entry::FREE; MAX_PICTURES],
        }
    }

    /// The place a number names (its low bits), if the number is still that place's.
    fn slot(&self, id: u32) -> Option<usize> {
        let slot = (id as usize) % MAX_PICTURES;
        (id != 0 && self.entries[slot].id == id).then_some(slot)
    }

    fn get(&self, id: u32) -> Option<&Entry> {
        self.slot(id).map(|slot| &self.entries[slot])
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut Entry> {
        self.slot(id).map(|slot| &mut self.entries[slot])
    }

    fn used(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.id != 0)
    }

    /// The number of the picture at `path`, made if it has none — without allocating.
    /// `None`: the path is empty or longer than [`PATH_MAX`], or the table is full of
    /// pictures the newest layout shows.
    pub fn intern(&mut self, path: &str) -> Option<u32> {
        let bytes = path.as_bytes();
        if bytes.is_empty() || bytes.len() > PATH_MAX {
            return None;
        }
        let (round, wanted) = (self.round, hash(bytes));
        for slot in 0..MAX_PICTURES {
            if self.hashes[slot] == wanted && self.entries[slot].path() == bytes {
                self.entries[slot].seen = round;
                return Some(self.entries[slot].id);
            }
        }
        let slot = match self.hashes.iter().position(|h| *h == 0) {
            Some(free) => free,
            // Full: the picture no layout has shown for the longest makes room.
            None => {
                let unseen = self.entries.iter().enumerate().filter(|(_, e)| e.seen != round);
                unseen.max_by_key(|(_, e)| round.wrapping_sub(e.seen))?.0
            }
        };
        // The serial sits above the place's index and is never zero there.
        self.serial = (self.serial + 1) % (u32::MAX / MAX_PICTURES as u32);
        let id = (self.serial.max(1)) * MAX_PICTURES as u32 + slot as u32;
        let entry = &mut self.entries[slot];
        *entry = Entry::FREE;
        entry.path[..bytes.len()].copy_from_slice(bytes);
        (entry.id, entry.path_len, entry.seen) = (id, bytes.len() as u8, round);
        self.hashes[slot] = wanted;
        Some(id)
    }

    /// A new layout begins: what it interns is seen, the rest is not.
    pub fn next_round(&mut self) {
        self.round = self.round.wrapping_add(1);
    }

    /// Whether the newest layout shows `id`.
    #[must_use]
    pub fn seen(&self, id: u32) -> bool {
        self.get(id).is_some_and(|e| e.seen == self.round)
    }

    #[must_use]
    pub fn path(&self, id: u32) -> Option<&str> {
        core::str::from_utf8(self.get(id)?.path()).ok()
    }

    #[must_use]
    pub fn facts(&self, id: u32) -> Option<Facts> {
        self.get(id).map(|e| e.facts).filter(|f| f.width != 0)
    }

    #[must_use]
    pub fn phase(&self, id: u32) -> Option<Phase> {
        self.get(id).map(|e| e.phase)
    }

    /// The picture's own size is known (a size of nothing is no size).
    pub fn set_facts(&mut self, id: u32, facts: Facts) {
        if let Some(entry) = self.get_mut(id).filter(|_| facts.width != 0 && facts.height != 0) {
            entry.facts = facts;
        }
    }

    pub fn fail(&mut self, id: u32, reason: u8) {
        if let Some(entry) = self.get_mut(id) {
            (entry.phase, entry.pieces) = (Phase::Failed(reason), None);
        }
    }

    #[must_use]
    pub fn pan(&self, id: u32) -> Option<(i32, i32)> {
        self.get(id).filter(|e| e.panned).map(|e| e.pan)
    }

    pub fn set_pan(&mut self, id: u32, pan: Option<(i32, i32)>) {
        if let Some(entry) = self.get_mut(id) {
            (entry.panned, entry.pan) = (pan.is_some(), pan.unwrap_or((0, 0)));
        }
    }

    /// Whether the whole or the tile `window` of the picture at `scaled` is there.
    #[must_use]
    pub fn has(&self, id: u32, scaled: (u32, u32), window: Window) -> bool {
        self.get(id)
            .is_some_and(|e| e.pieces().iter().any(|p| p.scaled == scaled && p.window == window))
    }

    /// Adds a piece. A whole replaces the whole there was; a tile at another size than the
    /// tiles there replaces them all (the zoom changed), and the oldest tile makes room past
    /// the bound.
    pub fn put(&mut self, id: u32, piece: Piece) {
        let Some(entry) = self.get_mut(id) else { return };
        let mut pieces: Vec<Piece> = entry.pieces().to_vec();
        if piece.whole() {
            pieces.retain(|p| !p.whole());
            entry.phase = Phase::Shown;
        } else {
            pieces.retain(|p| p.whole() || (p.scaled == piece.scaled && p.window != piece.window));
            let tiles = pieces.iter().filter(|p| !p.whole()).count();
            if tiles >= MAX_TILES {
                if let Some(oldest) = pieces.iter().position(|p| !p.whole()) {
                    pieces.remove(oldest);
                }
            }
        }
        pieces.push(piece);
        entry.pieces = Some(Arc::new(pieces));
    }

    /// Gives back a picture's tiles (its base stays).
    pub fn drop_tiles(&mut self, id: u32) {
        if let Some(entry) = self.get_mut(id) {
            if entry.pieces().iter().any(|p| !p.whole()) {
                let wholes = entry.pieces().iter().filter(|p| p.whole()).cloned().collect();
                entry.pieces = Some(Arc::new(wholes));
            }
        }
    }

    /// Takes a picture out of the table.
    pub fn forget(&mut self, id: u32) {
        if let Some(slot) = self.slot(id) {
            (self.entries[slot], self.hashes[slot]) = (Entry::FREE, 0);
        }
    }

    /// Gives memory back until the pieces take at most `budget` bytes: the pictures `keep`
    /// does not hold, longest unseen first. One the newest layouts still name loses its
    /// pieces and keeps its number (it is decoded again when it is scrolled to); an older
    /// one leaves the table. The bytes given back.
    pub fn trim(&mut self, budget: usize, keep: &dyn Fn(u32) -> bool) -> usize {
        let before = self.bytes();
        let mut now = before;
        for id in self.by_age() {
            if now <= budget {
                break;
            }
            let Some(slot) = self.slot(id).filter(|_| !keep(id)) else { continue };
            now -= self.entries[slot].pieces().iter().map(Piece::cost).sum::<usize>();
            if self.round.wrapping_sub(self.entries[slot].seen) > 1 {
                (self.entries[slot], self.hashes[slot]) = (Entry::FREE, 0);
            } else {
                let entry = &mut self.entries[slot];
                entry.pieces = None;
                if entry.phase == Phase::Shown {
                    entry.phase = Phase::Waiting;
                }
            }
        }
        before - now
    }

    #[must_use]
    pub fn snapshot(&self, id: u32) -> Option<Snapshot> {
        let entry = self.get(id)?;
        Some(Snapshot { facts: self.facts(id), pan: self.pan(id), pieces: entry.pieces.clone() })
    }

    /// Every picture's number, the ones the newest layout does not show first, longest
    /// unseen first.
    #[must_use]
    pub fn by_age(&self) -> Vec<u32> {
        let mut ids: Vec<(u32, u32)> =
            self.used().map(|e| (self.round.wrapping_sub(e.seen), e.id)).collect();
        ids.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// The bytes all pieces take.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.used().flat_map(|e| e.pieces().iter()).map(Piece::cost).sum()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.used().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used().next().is_none()
    }
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    fn piece(scaled: (u32, u32), window: Window) -> Piece {
        let bytes = alloc::vec![0u8; window.2 as usize * window.3 as usize * 4];
        Piece { scaled, window, stride: window.2 as usize * 4, pixels: Arc::new(bytes) }
    }

    #[test]
    fn a_path_has_one_number_and_a_picture_its_facts() {
        let mut table = Table::new();
        let a = table.intern("/Pictures/a.jpg").expect("a");
        assert_eq!(table.intern("/Pictures/a.jpg"), Some(a));
        assert_ne!(table.intern("/Pictures/b.jpg"), Some(a));
        assert_eq!(table.path(a), Some("/Pictures/a.jpg"));
        assert_eq!((table.facts(a), table.phase(a)), (None, Some(Phase::Waiting)));
        table.set_facts(a, Facts { width: 6000, height: 4000, alpha: false });
        assert_eq!(table.facts(a).map(|f| f.width), Some(6000));
        table.fail(a, 3);
        assert_eq!(table.phase(a), Some(Phase::Failed(3)));
    }

    #[test]
    fn a_whole_replaces_the_whole_and_tiles_of_another_size_go() {
        let mut table = Table::new();
        let id = table.intern("a").expect("id");
        table.put(id, piece((720, 480), (0, 0, 720, 480)));
        assert_eq!(table.phase(id), Some(Phase::Shown));
        table.put(id, piece((6000, 4000), (0, 0, 512, 512)));
        table.put(id, piece((6000, 4000), (512, 0, 512, 512)));
        assert!(table.has(id, (6000, 4000), (512, 0, 512, 512)));
        // Another zoom: its first tile takes the others' place; the base stays.
        table.put(id, piece((3000, 2000), (0, 0, 512, 512)));
        assert!(!table.has(id, (6000, 4000), (0, 0, 512, 512)));
        assert!(table.has(id, (720, 480), (0, 0, 720, 480)));
        // A window resize: the new whole replaces the old one.
        table.put(id, piece((600, 400), (0, 0, 600, 400)));
        assert!(!table.has(id, (720, 480), (0, 0, 720, 480)));
        assert!(table.has(id, (3000, 2000), (0, 0, 512, 512)));
        table.drop_tiles(id);
        assert_eq!(table.bytes(), 600 * 400 * 4);
    }

    #[test]
    fn tiles_and_pictures_are_bounded() {
        let mut table = Table::new();
        let id = table.intern("a").expect("id");
        for i in 0..(MAX_TILES as u32 + 5) {
            table.put(id, piece((60_000, 512), (i * 512, 0, 512, 512)));
        }
        assert_eq!(table.snapshot(id).map(|s| s.pieces().len()), Some(MAX_TILES));
        assert!(!table.has(id, (60_000, 512), (0, 0, 512, 512)), "the oldest went");

        let mut table = Table::new();
        let first = table.intern("0").expect("first");
        table.next_round();
        for i in 1..MAX_PICTURES {
            assert!(table.intern(&format!("{i}")).is_some());
        }
        // Full: the one no layout shows makes room; when all are shown, there is none.
        assert!(!table.seen(first));
        assert!(table.intern("one more").is_some());
        assert_eq!((table.len(), table.path(first)), (MAX_PICTURES, None));
        assert_eq!(table.intern("and another"), None);
    }

    #[test]
    fn memory_goes_back_oldest_first_and_never_from_what_is_kept() {
        let mut table = Table::new();
        let ids: Vec<u32> = (0..4).map(|i| table.intern(&format!("{i}")).expect("id")).collect();
        for id in &ids {
            table.put(*id, piece((100, 100), (0, 0, 100, 100)));
        }
        table.next_round();
        table.next_round();
        // Two layouts later only the last two are named again.
        let (old, kept, named) = (ids[0], ids[2], ids[3]);
        assert_eq!((table.intern("2"), table.intern("3")), (Some(kept), Some(named)));
        let one = 100 * 100 * 4;
        assert_eq!(table.trim(3 * one, &|id| id == kept), one, "the oldest goes first");
        assert_eq!(table.path(old), None, "out of the table: no layout names it");
        // Down to nothing: the kept one stays whole, the named one keeps its number only.
        assert_eq!(table.trim(0, &|id| id == kept), 2 * one);
        assert_eq!(table.phase(kept), Some(Phase::Shown));
        assert_eq!((table.phase(named), table.path(named)), (Some(Phase::Waiting), Some("3")));
        assert_eq!(table.bytes(), one);
    }

    #[test]
    fn what_no_layout_shows_is_the_first_to_go() {
        let mut table = Table::new();
        let (a, b) = (table.intern("a").expect("a"), table.intern("b").expect("b"));
        table.next_round();
        let c = table.intern("c").expect("c");
        assert_eq!(table.intern("b"), Some(b));
        table.next_round();
        assert_eq!(table.intern("c"), Some(c));
        assert_eq!(table.by_age(), [a, b, c]);
        assert!(table.seen(c) && !table.seen(b));
    }
}
