// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: How the model controller moves a transfer's bytes. The ADMA2 engine follows the
//! descriptors through DRAM (an END before the block count or a count before END is a length
//! mismatch); without it the driver reads and writes the data port word by word.
//! OWNERS: @runtime @drivers

use storage_sdhci::adma::{ATTR_END, ATTR_TRAN, ATTR_VALID, DESC_BYTES};
use storage_sdhci::regs::*;

use super::super::{io, Machine};

/// Where the bytes of a write go.
#[derive(Clone, Copy)]
pub(super) enum Dest {
    Sectors(u32),
    Io(io::Target),
}

/// A PIO write: where the blocks go, what the driver wrote so far, how many blocks the card
/// takes and how many the command asked for.
pub(super) struct PioWrite {
    pub(super) dest: Dest,
    pub(super) bytes: Vec<u8>,
    pub(super) pos: usize,
    pub(super) blocks: u16,
    pub(super) count: u16,
}

impl Machine {
    /// Follow the descriptors: move `len` bytes between `bytes` and DRAM.
    pub(super) fn adma(&mut self, read: bool, bytes: &mut [u8], len: usize) {
        assert_eq!(self.ctrl.host_ctrl & HC1_DMA_MASK, HC1_ADMA2_32, "ADMA2 selected");
        let mut at = u64::from(self.ctrl.adma_addr);
        let mut done = 0usize;
        let fault = std::mem::take(&mut self.faults.adma_error);
        loop {
            let mut d = [0u8; DESC_BYTES];
            if fault || self.mem.read(at, &mut d).is_none() {
                return self.adma_fail(1);
            }
            let attr = u16::from_le_bytes([d[0], d[1]]);
            let piece = match u16::from_le_bytes([d[2], d[3]]) {
                0 => 65_536,
                n => usize::from(n),
            };
            let addr = u64::from(u32::from_le_bytes([d[4], d[5], d[6], d[7]]));
            if attr & ATTR_VALID == 0 || attr & 0x30 != ATTR_TRAN {
                return self.adma_fail(1);
            }
            if addr % 4 != 0 || piece % 4 != 0 {
                return self.adma_fail(1);
            }
            let take = piece.min(len - done);
            let moved = if read {
                self.mem.write(addr, &bytes[done..done + take])
            } else {
                self.mem.read(addr, &mut bytes[done..done + take])
            };
            if moved.is_none() {
                return self.adma_fail(1);
            }
            done += take;
            let end = attr & ATTR_END != 0;
            if done == len {
                if len < bytes.len() {
                    return; // the card stopped early: a short transfer, not a table error
                }
                if end && take == piece {
                    return;
                }
                return self.adma_fail(2); // the count ran out before END
            }
            if end {
                return self.adma_fail(2); // END before the count ran out
            }
            at += DESC_BYTES as u64;
        }
    }

    fn adma_fail(&mut self, state: u32) {
        self.ctrl.adma_error = state;
        self.latch(ERR_ADMA);
    }

    pub(super) fn pio_write(&mut self, word: u32) {
        // A block that is no multiple of a word ends with the word that holds its last byte.
        let size = self.ctrl.block_size().next_multiple_of(4);
        let write =
            self.ctrl.pio_write.as_mut().expect("data port write without a PIO write transfer");
        write.bytes[write.pos..write.pos + 4].copy_from_slice(&word.to_le_bytes());
        write.pos += 4;
        if !write.pos.is_multiple_of(size) {
            return;
        }
        if write.pos / size < usize::from(write.blocks) {
            self.latch(INT_BUF_WRITE);
            return;
        }
        let done = self.ctrl.pio_write.take().expect("the write in progress");
        match done.dest {
            Dest::Sectors(lba) => {
                for (i, sector) in done.bytes.as_chunks::<512>().0.iter().enumerate() {
                    self.card.written.insert(lba + i as u32, *sector);
                }
            }
            Dest::Io(target) => {
                let len = self.ctrl.block_size() * usize::from(done.blocks);
                self.io.as_mut().expect("the function").store(target, &done.bytes[..len]);
            }
        }
        self.finish(done.count - done.blocks);
    }

    pub(super) fn pio_read(&mut self) -> u32 {
        let (bytes, pos, blocks) =
            self.ctrl.pio.as_mut().expect("data port read without a PIO transfer");
        let word = u32::from_le_bytes(bytes[*pos..*pos + 4].try_into().unwrap());
        *pos += 4;
        let size = ((self.ctrl.block & 0xFFF) as usize).next_multiple_of(4);
        if pos.is_multiple_of(size) {
            let (read, blocks) = (*pos / size, usize::from(*blocks));
            let count = bytes.len() / size;
            if read == blocks {
                self.ctrl.pio = None;
                self.finish((count - blocks) as u16);
            } else {
                self.latch(INT_BUF_READ);
            }
        }
        word
    }
}
