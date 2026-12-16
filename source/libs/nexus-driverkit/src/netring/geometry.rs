// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What crosses the shared object as data: one ring slot and the device's declared geometry
//! (RFC-0105 §1), with the bounds both sides check before trusting either.

use super::{
    BUF_BYTES, MAX_BUFFERS, MAX_HEAD_ROOM, MAX_MTU, MAX_TAIL_ROOM, MIN_BUFFERS, MIN_FRAME, MIN_MTU,
    SLOT,
};

/// One ring slot: a buffer and the frame inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Descriptor {
    /// The buffer's index, below `buf_count`.
    pub buffer: u16,
    /// Where the frame starts inside the buffer.
    pub offset: u16,
    /// The frame's bytes.
    pub len: u16,
    /// Bit0 = [`super::FLAG_ERROR`]; every other bit 0.
    pub flags: u16,
}

impl Descriptor {
    /// The slot's bytes (four little-endian u16).
    pub fn encode(self) -> [u8; SLOT] {
        let ([b0, b1], [o0, o1]) = (self.buffer.to_le_bytes(), self.offset.to_le_bytes());
        let ([l0, l1], [f0, f1]) = (self.len.to_le_bytes(), self.flags.to_le_bytes());
        [b0, b1, o0, o1, l0, l1, f0, f1]
    }

    /// A private copy of a slot, parsed. Nothing in it is trusted yet.
    pub fn decode(raw: [u8; SLOT]) -> Self {
        let word = |i: usize| u16::from_le_bytes([raw[i], raw[i + 1]]);
        Self { buffer: word(0), offset: word(2), len: word(4), flags: word(6) }
    }
}

/// What the driver declares about its device and the stack reads once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetGeometry {
    /// Packet buffers, a power of two in `MIN_BUFFERS..=MAX_BUFFERS`.
    pub buf_count: u16,
    /// Bytes in front of every tx frame that belong to the driver (its device's header).
    pub head_room: u16,
    /// Bytes behind every frame that stay free.
    pub tail_room: u16,
    /// The link's MTU.
    pub mtu: u16,
    /// The device's MAC address.
    pub mac: [u8; 6],
}

impl NetGeometry {
    /// Whether every field is inside the contract's bounds.
    pub const fn valid(&self) -> bool {
        self.buf_count.is_power_of_two()
            && self.buf_count >= MIN_BUFFERS
            && self.buf_count <= MAX_BUFFERS
            && self.head_room <= MAX_HEAD_ROOM
            && self.tail_room <= MAX_TAIL_ROOM
            && self.mtu >= MIN_MTU
            && self.mtu <= MAX_MTU
    }

    /// Whether `d` is a frame inside its buffer: from `min_offset` on, before the tail room,
    /// at least an Ethernet header.
    pub(super) fn frame_ok(&self, d: &Descriptor, min_offset: u16) -> bool {
        let end = usize::from(d.offset) + usize::from(d.len);
        d.len >= MIN_FRAME
            && d.offset >= min_offset
            && end <= BUF_BYTES - usize::from(self.tail_room)
    }
}
