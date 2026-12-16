// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's 16-byte descriptors (four little-endian words; the fact sheet's layout):
//! what the driver writes to hand a buffer to the device, and what it accepts of what the
//! device writes back. Every device-written value is bounded here before anything uses it: a
//! receive length is at least an Ethernet header plus the FCS and at most the buffer the
//! descriptor was armed with, a frame spanning descriptors or carrying an error bit delivers
//! nothing. Pure: words in, words or a verdict out — the rings own the memory.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/desc.rs (`test_reject_rx_*`, `test_reject_tx_frame_over_mac_limit`)

/// Bytes of one descriptor.
pub const DESC_BYTES: usize = 16;
/// Descriptors per 64-byte block (the unit of the ring's cache discipline).
pub const DESC_PER_BLOCK: usize = 4;

/// Word 0 bit 31: the device owns the descriptor.
pub const OWN: u32 = 1 << 31;

// TX word 1.
const TX_BUF1_LEN_MASK: u32 = 0xfff;
const TX_END_RING: u32 = 1 << 26;
const TX_FIRST: u32 = 1 << 29;
const TX_LAST: u32 = 1 << 30;
const TX_IRQ_ON_COMPLETION: u32 = 1 << 31;

// RX word 0.
const RX_LEN_MASK: u32 = 0x3fff;
/// Align, runt, CRC, max-length, jabber and length errors.
const RX_ERROR_BITS: u32 = (1 << 14) | (1 << 15) | (1 << 20) | (1 << 21) | (1 << 22) | (1 << 23);
const RX_LAST: u32 = 1 << 29;
const RX_FIRST: u32 = 1 << 30;
// RX word 1.
const RX_BUF1_SIZE_MASK: u32 = 0xfff;
const RX_END_RING: u32 = 1 << 26;

/// The FCS the MAC leaves at the end of a received frame (it does not strip it).
pub const FCS_BYTES: usize = 4;
/// An Ethernet header: the shortest frame the stack is handed.
pub const ETH_HEADER: usize = 14;
/// The shortest frame on the wire without its FCS: shorter frames are padded with zeros.
pub const MIN_WIRE_FRAME: usize = 60;
/// The longest frame the driver sends (the stock max-frame register, 1518, minus the FCS).
pub const MAX_TX_FRAME: usize = 1514;
/// A buffer-size field holds at most this.
pub const MAX_BUFFER: usize = 0xfff;

/// The four words of one descriptor, as the CPU sees them.
pub type Words = [u32; 4];

/// A transmit descriptor for one frame in one buffer: first and last segment, the device's,
/// `irq` asking for the completion interrupt, `end` the last slot of the ring.
pub fn tx(bus: u32, len: usize, irq: bool, end: bool) -> Result<Words, DescError> {
    if len > MAX_TX_FRAME {
        return Err(DescError::TxTooLong);
    }
    if len < ETH_HEADER {
        return Err(DescError::TxTooShort);
    }
    let mut w1 = (len as u32 & TX_BUF1_LEN_MASK) | TX_FIRST | TX_LAST;
    if irq {
        w1 |= TX_IRQ_ON_COMPLETION;
    }
    if end {
        w1 |= TX_END_RING;
    }
    Ok([OWN, w1, bus, 0])
}

/// A receive descriptor armed with a buffer of `size` bytes at `bus`.
pub fn rx(bus: u32, size: usize, end: bool) -> Result<Words, DescError> {
    if !(ETH_HEADER + FCS_BYTES..=MAX_BUFFER).contains(&size) {
        return Err(DescError::RxBufferSize);
    }
    let mut w1 = size as u32 & RX_BUF1_SIZE_MASK;
    if end {
        w1 |= RX_END_RING;
    }
    Ok([OWN, w1, bus, 0])
}

/// An empty descriptor the CPU holds (`end` keeps the ring's wrap mark).
pub const fn idle(end: bool) -> Words {
    [0, if end { TX_END_RING } else { 0 }, 0, 0]
}

/// `true` while the device owns the descriptor.
pub const fn device_owned(words: &Words) -> bool {
    words[0] & OWN != 0
}

/// What a completed receive descriptor delivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    /// A whole frame of `len` bytes (FCS removed) in the descriptor's buffer.
    Frame { len: usize },
    /// Nothing for the stack; the buffer goes back to the ring. Counted by the reason.
    Dropped(RxDrop),
}

/// Why a completed receive descriptor delivers no frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxDrop {
    /// The device set an error bit.
    Error,
    /// The frame does not fit one descriptor (first and last segment not both set).
    Spanning,
    /// The length is shorter than a header and the FCS.
    TooShort,
    /// The length exceeds the buffer the descriptor was armed with.
    BeyondBuffer,
}

/// The verdict on a receive descriptor the device has returned (`OWN` clear), armed with a
/// buffer of `armed` bytes. The length the device wrote is never trusted past these bounds.
pub fn received(words: &Words, armed: usize) -> Received {
    let w0 = words[0];
    if w0 & RX_ERROR_BITS != 0 {
        return Received::Dropped(RxDrop::Error);
    }
    if w0 & (RX_FIRST | RX_LAST) != RX_FIRST | RX_LAST {
        return Received::Dropped(RxDrop::Spanning);
    }
    let len = (w0 & RX_LEN_MASK) as usize;
    if len > armed {
        return Received::Dropped(RxDrop::BeyondBuffer);
    }
    if len < ETH_HEADER + FCS_BYTES {
        return Received::Dropped(RxDrop::TooShort);
    }
    Received::Frame { len: len - FCS_BYTES }
}

/// A descriptor the driver refused to build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescError {
    TxTooLong,
    TxTooShort,
    RxBufferSize,
}
