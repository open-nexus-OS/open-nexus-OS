// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's DMA engine of the host model (architect 5.1). It walks both descriptor
//! rings in MEMORY, by bus address — never in the CPU's view — exactly as far as ownership
//! lets it: a transmit descriptor it owns is sent and returned, a frame from the wire is
//! written into the next receive descriptor it owns. Where it finds a descriptor that is not
//! its own it parks until the poll demand (the conservative reading of the fact sheet); a
//! frame that arrives then is lost and counted. Every descriptor and frame it takes is checked
//! against the driver's view (`Cache::dev_take`), every address against the declared runs.
//! The words are the fact sheet's layout, decoded here on the device's side of the contract.
//! OWNERS: @runtime @drivers

use std::collections::VecDeque;

use emacd::desc::{DESC_BYTES, OWN};
use emacd::rings::RING_DESCS;

use super::cache::Cache;

const BUF1_MASK: u32 = 0xfff;
const END_RING: u32 = 1 << 26;
const TX_FIRST: u32 = 1 << 29;
const TX_LAST: u32 = 1 << 30;
const TX_IRQ: u32 = 1 << 31;
const RX_CRC_ERROR: u32 = 1 << 20;
const RX_LAST: u32 = 1 << 29;
const RX_FIRST: u32 = 1 << 30;
/// The frame check sequence the MAC leaves behind a received frame.
const FCS: [u8; 4] = [0xfc; 4];

/// A frame on the wire toward the MAC.
pub struct Arrival {
    pub frame: Vec<u8>,
    /// The MAC sees a CRC error on it.
    pub error: bool,
}

/// The DMA engine.
pub struct Dma {
    tx_base: u64,
    rx_base: u64,
    tx_cur: usize,
    rx_cur: usize,
    tx_parked: bool,
    rx_parked: bool,
    /// The transmitter was reset without its clock: it takes nothing until the next reset.
    pub tx_dead: bool,
    /// Frames sent, in order.
    pub wire: VecDeque<Vec<u8>>,
    /// Frames arriving, in order.
    pub incoming: VecDeque<Arrival>,
    /// Frames lost for want of a receive descriptor, in order.
    pub missed: VecDeque<Vec<u8>>,
    /// Completion interrupts raised (a returned transmit descriptor that asked for one).
    pub tx_irqs: u64,
    /// Frames written into receive descriptors.
    pub rx_frames: u64,
}

impl Dma {
    /// The engine as the two ring base registers program it.
    pub fn new(tx_base: u32, rx_base: u32) -> Self {
        Dma {
            tx_base: tx_base.into(),
            rx_base: rx_base.into(),
            tx_cur: 0,
            rx_cur: 0,
            tx_parked: false,
            rx_parked: false,
            tx_dead: false,
            wire: VecDeque::new(),
            incoming: VecDeque::new(),
            missed: VecDeque::new(),
            tx_irqs: 0,
            rx_frames: 0,
        }
    }

    /// The TX poll demand register was written.
    pub fn poll_tx(&mut self) {
        self.tx_parked = false;
    }

    /// The RX poll demand register was written.
    pub fn poll_rx(&mut self) {
        self.rx_parked = false;
    }

    fn at(base: u64, index: usize) -> u64 {
        base + (index * DESC_BYTES) as u64
    }

    fn words(raw: [u8; DESC_BYTES]) -> [u32; 4] {
        let mut words = [0u32; 4];
        for (word, bytes) in words.iter_mut().zip(raw.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
        words
    }

    /// Whether memory says descriptor `index` is the device's.
    fn owns(cache: &Cache, base: u64, index: usize) -> bool {
        let mut raw = [0u8; 4];
        cache.dev_read(Self::at(base, index), &mut raw);
        u32::from_le_bytes(raw) & OWN != 0
    }

    /// The descriptor the device acts on.
    fn take(cache: &Cache, base: u64, index: usize, what: &str) -> [u32; 4] {
        let mut raw = [0u8; DESC_BYTES];
        cache.dev_take(Self::at(base, index), &mut raw, what);
        Self::words(raw)
    }

    /// Returns descriptor `index` with `status` (ownership clear) and moves on.
    fn give_back(cache: &mut Cache, base: u64, cur: &mut usize, w1: u32, status: u32) {
        cache.dev_write(Self::at(base, *cur), &(status & !OWN).to_le_bytes());
        if w1 & END_RING != 0 {
            *cur = 0;
        } else {
            *cur += 1;
            assert!(*cur < RING_DESCS, "the device ran off the ring: no wrap mark");
        }
    }

    /// Sends the next frame if its descriptor is the device's; whether one went out.
    pub fn tx_step(&mut self, cache: &mut Cache) -> bool {
        if self.tx_dead {
            return false;
        }
        if self.tx_parked || !Self::owns(cache, self.tx_base, self.tx_cur) {
            self.tx_parked = true;
            return false;
        }
        let w = Self::take(cache, self.tx_base, self.tx_cur, "transmit descriptor");
        assert_eq!(w[1] & (TX_FIRST | TX_LAST), TX_FIRST | TX_LAST, "one frame, one descriptor");
        let mut frame = vec![0u8; (w[1] & BUF1_MASK) as usize];
        cache.dev_take(w[2].into(), &mut frame, "transmit frame");
        self.wire.push_back(frame);
        self.tx_irqs += u64::from(w[1] & TX_IRQ != 0);
        Self::give_back(cache, self.tx_base, &mut self.tx_cur, w[1], 0);
        true
    }

    /// Receives the next frame from the wire: into descriptors the device owns (more than one
    /// when it does not fit the first), else it is lost; whether a frame left the wire.
    pub fn rx_step(&mut self, cache: &mut Cache) -> bool {
        let Some(Arrival { frame, error }) = self.incoming.pop_front() else { return false };
        if self.rx_parked || !Self::owns(cache, self.rx_base, self.rx_cur) {
            self.rx_parked = true;
            self.missed.push_back(frame);
            return true;
        }
        let mut data = frame;
        data.extend_from_slice(&FCS);
        let mut written = 0;
        while written < data.len() {
            if !Self::owns(cache, self.rx_base, self.rx_cur) {
                // Out of descriptors inside a frame: its end is lost.
                self.rx_parked = true;
                break;
            }
            let w = Self::take(cache, self.rx_base, self.rx_cur, "receive descriptor");
            let room = (w[1] & BUF1_MASK) as usize;
            assert!(room > 0, "a receive descriptor without a buffer");
            let n = room.min(data.len() - written);
            cache.dev_write(w[2].into(), &data[written..written + n]);
            let mut status = if written == 0 { RX_FIRST } else { 0 };
            written += n;
            if written == data.len() {
                status |= RX_LAST | data.len() as u32 | if error { RX_CRC_ERROR } else { 0 };
            }
            Self::give_back(cache, self.rx_base, &mut self.rx_cur, w[1], status);
        }
        self.rx_frames += 1;
        true
    }

    /// One unit of work, the direction `pick` chooses first; whether anything moved.
    pub fn step(&mut self, cache: &mut Cache, pick: u64) -> bool {
        let tx_first = pick & 1 == 0;
        (tx_first && self.tx_step(cache))
            || self.rx_step(cache)
            || (!tx_first && self.tx_step(cache))
    }

    /// Parked at a transmit descriptor that is its own: the driver owes a poll demand.
    pub fn tx_stalled(&self, cache: &Cache) -> bool {
        self.tx_parked && Self::owns(cache, self.tx_base, self.tx_cur)
    }

    /// Parked at a receive descriptor that is its own: the driver owes a poll demand.
    pub fn rx_stalled(&self, cache: &Cache) -> bool {
        self.rx_parked && Self::owns(cache, self.rx_base, self.rx_cur)
    }

    /// A device gone wrong: receive descriptor `index` — armed or not — is marked as a
    /// returned whole frame of `len` bytes.
    pub fn forge_rx_return(&self, cache: &mut Cache, index: usize, len: u32) {
        let status = RX_FIRST | RX_LAST | len;
        cache.dev_write(Self::at(self.rx_base, index), &status.to_le_bytes());
    }
}
