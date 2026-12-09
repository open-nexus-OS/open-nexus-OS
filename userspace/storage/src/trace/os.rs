// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The boot trace's OS writer (RFC-0107 Phase 2, TASK-0327B P2): the block owner
//! appends the kernel console's text to the OS region of this boot's slot — the slot the loader
//! took and handed over in `/chosen/nexus,trace` — text first, header last. It never takes a
//! slot over: the slot's header must already be this boot's record (magic, CRC, the handed-over
//! sequence number, the slot the ring rule gives that number), and the loader's region and flags
//! stay as the loader left them. Appending allocates nothing (it is a periodic path):
//! whole sectors go straight from the caller's text, a partial last sector through one sector
//! kept here. Past the region's end the text goes round its ring (`OS_HEAD` stays: the boot), so
//! the record keeps its first and its newest text; the header says how much went past, and the
//! reader names the gap. Text lost there, or dropped by the kernel ring before it got here, sets
//! `OS_OVERFLOW`. A wrapped append torn before its header shows up to that append's bytes of
//! newer text where the oldest of the ring was.
//! OWNERS: @runtime @devx
//! STATUS: Functional
//! API_STABILITY: Internal (the record is RFC-0107's contract)
//! TEST_COVERAGE: unit tests below

use alloc::vec::Vec;

use super::{
    slot_lba, Header, TraceError, OS_AT, OS_HEAD, OS_OVERFLOW, OS_REGION, OS_RESCUED, OS_RING,
    SECTOR, SLOTS,
};
use crate::gpt::Partition;
use crate::BlockDevice;

/// Where byte `total` of the text lies in the region.
const fn place(total: usize) -> usize {
    if total < OS_HEAD {
        total
    } else {
        OS_HEAD + (total - OS_HEAD) % OS_RING
    }
}

/// The text of a region read as it lies: itself, or — once it wrapped — the head, a line that
/// names the gap, and the ring from its oldest whole sector on.
pub(super) fn unwrap(header: &Header, region: Vec<u8>) -> Vec<u8> {
    let total = header.os_total();
    if header.os_wrapped == 0 || region.len() != OS_REGION {
        return region;
    }
    // The sector the text ends in holds nothing of the oldest text any more.
    let oldest = total.next_multiple_of(SECTOR) - OS_RING;
    let mut text = region[..OS_HEAD].to_vec();
    let gap = oldest - OS_HEAD;
    text.extend_from_slice(alloc::format!("\n[trace: {gap} bytes not kept]\n").as_bytes());
    let (from, to) = (place(oldest), place(total));
    if from < to {
        text.extend_from_slice(&region[from..to]);
    } else {
        text.extend_from_slice(&region[from..]);
        text.extend_from_slice(&region[OS_HEAD..to]);
    }
    text
}

/// The OS writer: one slot, its OS region, the header last.
pub struct OsTrace {
    lba: u64,
    header: Header,
    /// The OS region's last sector as it is on the disk, while it is partial.
    tail: [u8; SECTOR],
}

impl OsTrace {
    /// This boot's slot in the `trace` partition `part` of `dev`, as the loader handed it over:
    /// boot `seq` at `lba`. The slot is the one the ring rule gives `seq`, at that slot's place in
    /// the partition — a handed-over address anywhere else means the loader and the OS disagree
    /// about the disk, and nothing is written — and its header is already that boot's record.
    pub fn open<D: BlockDevice>(
        dev: &D,
        part: &Partition,
        lba: u64,
        seq: u64,
    ) -> Result<Self, TraceError> {
        if seq == 0 {
            return Err(TraceError::NotThisBoot);
        }
        let slot = ((seq - 1) % u64::from(SLOTS)) as u32;
        if slot_lba(part, slot)? != lba {
            return Err(TraceError::NotThisBoot);
        }
        let mut sector = [0u8; SECTOR];
        dev.read_block(lba, &mut sector).map_err(|_| TraceError::Io)?;
        let header = Header::decode(&sector).ok_or(TraceError::NotThisBoot)?;
        if header.seq != seq || header.slot != slot {
            return Err(TraceError::NotThisBoot);
        }
        let mut tail = [0u8; SECTOR];
        let used = header.os_total();
        if used % SECTOR != 0 {
            let at = lba + OS_AT + (place(used) / SECTOR) as u64;
            dev.read_block(at, &mut tail).map_err(|_| TraceError::Io)?;
        }
        Ok(Self { lba, header, tail })
    }

    /// Bytes of OS text written so far, what the ring overwrote included.
    pub fn len(&self) -> usize {
        self.header.os_total()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Appends `text`, then writes the header. `lost` says text was dropped before it reached
    /// here. Returns the bytes taken: all of them, until the header's counts are full (4 GiB).
    pub fn append<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        text: &[u8],
        lost: bool,
    ) -> Result<usize, TraceError> {
        self.append_flagged(dev, text, lost, 0)
    }

    /// The next boot's loader appends what it found of this boot's ring in RAM — the tail the
    /// block owner never wrote, or all of it (RFC-0107 Phase 3): the record says so.
    pub fn rescue<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        text: &[u8],
        lost: bool,
    ) -> Result<usize, TraceError> {
        self.append_flagged(dev, text, lost, OS_RESCUED)
    }

    fn append_flagged<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        text: &[u8],
        lost: bool,
        extra: u32,
    ) -> Result<usize, TraceError> {
        let io = |_| TraceError::Io;
        let used = self.len();
        let n = text.len().min(u32::MAX as usize - used);
        let mut header = self.header;
        header.flags |= extra;
        if lost || n < text.len() || used + n > OS_REGION {
            header.flags |= OS_OVERFLOW;
        }
        if n == 0 && header == self.header {
            return Ok(0);
        }
        let mut pos = used;
        let mut rest = &text[..n];
        let sector_of = |pos: usize| self.lba + OS_AT + (place(pos) / SECTOR) as u64;
        // The partial sector first: what is on the disk, then the new bytes.
        if !pos.is_multiple_of(SECTOR) && !rest.is_empty() {
            let off = pos % SECTOR;
            let take = rest.len().min(SECTOR - off);
            self.tail[off..off + take].copy_from_slice(&rest[..take]);
            dev.write_block(sector_of(pos), &self.tail).map_err(io)?;
            pos += take;
            rest = &rest[take..];
        }
        // Whole sectors straight from the text, up to the region's end at a time.
        while rest.len() >= SECTOR {
            let whole = (rest.len() / SECTOR * SECTOR).min(OS_REGION - place(pos));
            dev.write_blocks(sector_of(pos), &rest[..whole]).map_err(io)?;
            pos += whole;
            rest = &rest[whole..];
        }
        // A new partial sector: kept here for the next append.
        if !rest.is_empty() {
            self.tail = [0u8; SECTOR];
            self.tail[..rest.len()].copy_from_slice(rest);
            dev.write_block(sector_of(pos), &self.tail).map_err(io)?;
            pos += rest.len();
        }
        header.os_len = pos.min(OS_REGION) as u32;
        header.os_wrapped = (pos - header.os_len as usize) as u32;
        dev.write_block(self.lba, &header.encode()).map_err(io)?;
        dev.sync().map_err(io)?;
        self.header = header;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testdisk::{disk, part_of, Torn};
    use super::super::{records, LoaderTrace, LOADER_COMPLETE, OS_COMPLETE};
    use super::*;
    use alloc::vec::Vec;

    /// A boot as the loader leaves it: its slot, its text, complete.
    fn booted(dev: &mut crate::MemBlockDevice, text: &[u8]) -> (u64, u64) {
        let mut t = LoaderTrace::open(dev).expect("loader");
        t.write(dev, text, false, true).expect("loader text");
        (t.slot_lba(), t.seq())
    }

    fn stream(len: usize) -> Vec<u8> {
        (0..len).map(|i| b'a' + (i % 26) as u8).collect()
    }

    #[test]
    fn the_os_text_follows_the_loaders_across_sectors_and_a_reopen() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"nxboot: jump slot=a\n");
        let text = stream(3000);
        let mut os = OsTrace::open(&dev, &part_of(&dev), lba, seq).expect("this boot");
        assert_eq!(os.append(&mut dev, &text[..3], false), Ok(3));
        assert_eq!(os.append(&mut dev, &text[3..700], false), Ok(697));
        // The block owner restarted: a new writer continues where the region ends.
        let mut os = OsTrace::open(&dev, &part_of(&dev), lba, seq).expect("reopen");
        assert_eq!(os.len(), 700);
        assert_eq!(os.append(&mut dev, &text[700..], false), Ok(2300));
        let got = records(&dev, &part_of(&dev)).expect("records").pop().expect("record");
        assert_eq!(got.loader, b"nxboot: jump slot=a\n", "the loader's region as it was");
        assert_eq!(got.os, text);
        assert_eq!(got.header.flags, LOADER_COMPLETE, "the loader's flags kept, no OS flag");
    }

    #[test]
    fn the_next_loader_rescues_the_tail_the_block_owner_never_wrote() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"nxboot: jump slot=a\n");
        let text = stream(2000);
        let part = part_of(&dev);
        let mut os = OsTrace::open(&dev, &part, lba, seq).expect("this boot");
        os.append(&mut dev, &text[..700], false).expect("what the owner kept");
        // The next boot: its loader names the previous slot and finds the ring's rest.
        let next = LoaderTrace::open(&dev).expect("next boot");
        assert_eq!(next.previous(), Some((lba, seq)));
        let mut prev = OsTrace::open(&dev, next.partition(), lba, seq).expect("previous boot");
        assert_eq!(prev.len(), 700, "the loader continues where the owner stopped");
        assert_eq!(prev.rescue(&mut dev, &text[700..], false), Ok(1300));
        let got = records(&dev, &part).expect("records");
        let rec = got.iter().find(|r| r.header.seq == seq).expect("the previous boot");
        assert_eq!(rec.os, text);
        assert_eq!(rec.header.flags & (OS_RESCUED | OS_OVERFLOW), OS_RESCUED);
        // A gap the ring had already overwritten is flagged too.
        let mut prev = OsTrace::open(&dev, &part, lba, seq).expect("again");
        prev.rescue(&mut dev, b"late\n", true).expect("gap");
        let got = records(&dev, &part).expect("records");
        let rec = got.iter().find(|r| r.header.seq == seq).expect("the previous boot");
        assert_eq!(rec.header.flags & OS_OVERFLOW, OS_OVERFLOW);
        // The first boot has no previous one.
        let mut fresh = disk();
        assert_eq!(LoaderTrace::open(&fresh).expect("first").previous(), None);
        let _ = booted(&mut fresh, b"x\n");
    }

    #[test]
    fn test_reject_a_slot_that_does_not_hold_this_boot() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"one\n");
        let part = part_of(&dev);
        let reject =
            |dev: &crate::MemBlockDevice, lba, seq| OsTrace::open(dev, &part, lba, seq).err();
        assert_eq!(reject(&dev, lba, seq + 1), Some(TraceError::NotThisBoot), "another boot's seq");
        assert_eq!(reject(&dev, lba, 0), Some(TraceError::NotThisBoot), "no boot");
        // Slot 1 is empty: no record, nothing to append to.
        let next = lba + (crate::trace::SLOT_BYTES / SECTOR) as u64;
        assert_eq!(reject(&dev, next, seq + 1), Some(TraceError::NotThisBoot), "an empty slot");
        // The loader's record copied to slot 1's place: not where boot `seq` lives, and not the
        // record of the boot slot 1 belongs to.
        let mut sector = [0u8; SECTOR];
        dev.read_block(lba, &mut sector).expect("header");
        let mut dev = dev;
        dev.write_block(next, &sector).expect("copy");
        assert_eq!(reject(&dev, next, seq), Some(TraceError::NotThisBoot), "another slot's place");
        assert_eq!(reject(&dev, next, seq + 1), Some(TraceError::NotThisBoot), "a stray record");
        // An address outside the partition.
        assert_eq!(reject(&dev, 7, seq), Some(TraceError::NotThisBoot), "not a slot at all");
    }

    /// A long run in the block owner's chunks, read back at every wrap position that matters: the
    /// boot and the newest text are there byte for byte, and the gap between them is named.
    #[test]
    fn a_long_run_keeps_its_boot_and_its_newest_text() {
        for extra in [1, 511, 512, 513, OS_RING - 1, OS_RING, OS_RING + 700, 3 * OS_RING + 77] {
            let mut dev = disk();
            let (lba, seq) = booted(&mut dev, b"b\n");
            let part = part_of(&dev);
            let text = stream(OS_REGION + extra);
            let mut os = OsTrace::open(&dev, &part, lba, seq).expect("open");
            for (i, chunk) in text.chunks(4096 - 13).enumerate() {
                assert_eq!(os.append(&mut dev, chunk, false), Ok(chunk.len()));
                // The block owner restarts now and then: it goes on where the text ends.
                if i % 97 == 0 {
                    os = OsTrace::open(&dev, &part, lba, seq).expect("reopen");
                }
            }
            assert_eq!(os.len(), text.len());
            let got = records(&dev, &part).expect("records").pop().expect("record");
            assert_eq!(got.header.flags & OS_OVERFLOW, OS_OVERFLOW);
            let oldest = text.len().next_multiple_of(SECTOR) - OS_RING;
            let mut want = text[..OS_HEAD].to_vec();
            let gap = oldest - OS_HEAD;
            want.extend_from_slice(alloc::format!("\n[trace: {gap} bytes not kept]\n").as_bytes());
            want.extend_from_slice(&text[oldest..]);
            assert!(got.os == want, "extra={extra}");
        }
    }

    #[test]
    fn a_run_that_just_fills_the_region_lost_nothing() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"b\n");
        let mut os = OsTrace::open(&dev, &part_of(&dev), lba, seq).expect("open");
        let text = stream(OS_REGION);
        assert_eq!(os.append(&mut dev, &text, false), Ok(OS_REGION));
        let got = records(&dev, &part_of(&dev)).expect("records").pop().expect("record");
        assert!(got.os == text);
        assert_eq!(got.header.flags & (OS_COMPLETE | OS_OVERFLOW), 0);
    }

    #[test]
    fn test_reject_a_header_that_wrapped_a_region_it_did_not_fill() {
        let wrapped = |os_len: u32| Header {
            slot: 0,
            seq: 1,
            loader_len: 0,
            os_len,
            flags: 0,
            os_wrapped: 9,
        };
        assert!(Header::decode(&wrapped(OS_REGION as u32).encode()).is_some());
        assert!(Header::decode(&wrapped(OS_REGION as u32 - 1).encode()).is_none());
    }

    #[test]
    fn test_reject_text_the_ring_lost() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"b\n");
        let mut os = OsTrace::open(&dev, &part_of(&dev), lba, seq).expect("open");
        assert_eq!(os.append(&mut dev, b"after a gap\n", true), Ok(12));
        let got = records(&dev, &part_of(&dev)).expect("records").pop().expect("record");
        assert_eq!(
            (got.os.as_slice(), got.header.flags & OS_OVERFLOW),
            (&b"after a gap\n"[..], OS_OVERFLOW)
        );
    }

    #[test]
    fn test_reject_an_append_torn_before_its_header_it_stays_invisible() {
        let mut dev = disk();
        let (lba, seq) = booted(&mut dev, b"l\n");
        let mut os = OsTrace::open(&dev, &part_of(&dev), lba, seq).expect("open");
        os.append(&mut dev, b"kept\n", false).expect("first");
        // The power goes at the header write: the text is on the disk, the header is not.
        let mut torn = Torn { dev, fails: |at, _: &[u8]| at == lba };
        assert_eq!(os.append(&mut torn, b"lost in the cut\n", false), Err(TraceError::Io));
        let got = records(&torn.dev, &part_of(&torn.dev)).expect("records").pop().expect("record");
        assert_eq!(got.os, b"kept\n", "only what a header claims is shown");
    }
}
