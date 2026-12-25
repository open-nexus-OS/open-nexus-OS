// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One operation of the SDIO transport and its completion (RFC-0135): the bytes in the ring, and the
//! check every operation passes before the host touches a register for it. Pure.

use super::{MAX_ADDR, MAX_BLOCKS};

/// An operation's bytes.
pub const OP_BYTES: usize = 32;
/// A completion's bytes.
pub const DONE_BYTES: usize = 16;

/// The last operation of its sequence.
pub const END: u16 = 1 << 0;
/// The address does not move with the bytes (a queue).
pub const FIXED: u16 = 1 << 1;
/// [`Kind::Rw8`] writes.
pub const WRITE: u16 = 1 << 2;
/// [`Kind::Rw8`] reads the register back after its write.
pub const READ_BACK: u16 = 1 << 3;

/// A completion that came with the card's interrupt.
pub const FROM_IRQ: u16 = 1 << 1;
/// The bus was tuned again before this operation.
pub const RETUNED: u16 = 1 << 2;

/// The most reads of one [`Kind::Until`].
pub const MAX_TRIES: u32 = 4096;
/// The longest gap between two of them, and the longest [`Kind::Delay`].
pub const MAX_GAP_US: u32 = 1000;
/// See [`MAX_GAP_US`].
pub const MAX_DELAY_US: u32 = 10_000;
/// The most operations held for the interrupt.
pub const MAX_HELD: u32 = 8;
/// Where a data operation may begin: a cache line, because the host maintains whole lines. The
/// line of its last byte is its own too.
pub const DATA_ALIGN: u32 = 64;
/// What a data operation's length is a multiple of: controllers count their descriptors in words.
pub const DATA_WORD: u32 = 4;

/// What an operation does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// CMD52: one byte.
    Rw8 = 1,
    /// Reads 1, 2 or 4 bytes; the value comes back.
    Rd = 2,
    /// Writes 1, 2 or 4 bytes of `a`.
    Wr = 3,
    /// Reads, clears `b`, sets `a`, writes back.
    Masked = 4,
    /// Reads until `value & a == b`, at most `c`'s tries with its gap between them.
    Until = 5,
    /// Waits `a` microseconds.
    Delay = 6,
    /// Reads `len` bytes into the data area at `a`.
    RdData = 7,
    /// Writes `len` bytes of the data area at `a`.
    WrData = 8,
    /// Holds the next `a` operations for the card's interrupt.
    OnIrq = 9,
    /// Drops what is held and masks the interrupt.
    IrqOff = 10,
}

impl Kind {
    const fn of(raw: u8) -> Option<Self> {
        Some(match raw {
            1 => Self::Rw8,
            2 => Self::Rd,
            3 => Self::Wr,
            4 => Self::Masked,
            5 => Self::Until,
            6 => Self::Delay,
            7 => Self::RdData,
            8 => Self::WrData,
            9 => Self::OnIrq,
            10 => Self::IrqOff,
            _ => return None,
        })
    }

    /// Whether it touches the function (and so names an address).
    const fn on_bus(self) -> bool {
        !matches!(self, Self::Delay | Self::OnIrq | Self::IrqOff)
    }

    /// Whether it can wait for the interrupt: one access or two, nothing that itself waits.
    pub const fn can_be_held(self) -> bool {
        self.on_bus() && !matches!(self, Self::Until | Self::WrData)
    }

    /// The flags it takes beside [`END`].
    const fn flags(self) -> u16 {
        match self {
            Self::Rw8 => WRITE | READ_BACK,
            Self::Rd | Self::Wr | Self::RdData | Self::WrData => FIXED,
            _ => 0,
        }
    }
}

/// One operation. The builder ([`super::seq::Seq`]) makes them; the host decodes and checks them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    pub kind: Kind,
    pub func: u8,
    pub flags: u16,
    pub addr: u32,
    pub len: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub tag: u32,
}

fn word(raw: &[u8; OP_BYTES], at: usize) -> u32 {
    u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]])
}

impl Op {
    /// An operation of `kind` with nothing else set.
    pub const fn new(kind: Kind) -> Self {
        Self { kind, func: 0, flags: 0, addr: 0, len: 0, a: 0, b: 0, c: 0, tag: 0 }
    }

    /// The slot's bytes.
    pub fn encode(&self) -> [u8; OP_BYTES] {
        let mut out = [0u8; OP_BYTES];
        out[0] = self.kind as u8;
        out[1] = self.func;
        out[2..4].copy_from_slice(&self.flags.to_le_bytes());
        let words = [self.addr, self.len, self.a, self.b, self.c, self.tag];
        for (slot, w) in out[4..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *slot = w.to_le_bytes();
        }
        out
    }

    /// The tries and the gap of [`Kind::Until`]'s `c`.
    pub const fn tries_and_gap(self) -> (u32, u32) {
        (self.c & 0xFFFF, self.c >> 16)
    }

    /// Whether the sequence ends with it.
    pub const fn ends(&self) -> bool {
        self.flags & END != 0
    }
}

/// An operation the host does not run: what it still needs to answer it and to know where the
/// sequence ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub tag: u32,
    pub ends: bool,
}

/// What the opened function allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub func: u8,
    pub block_bytes: u32,
    pub max_xfer: u32,
    pub data_bytes: u32,
}

impl Limits {
    /// A slot's bytes as an operation this function may run. The one gate between the client's
    /// memory and a register: what it returns is inside every bound.
    pub fn check(&self, raw: &[u8; OP_BYTES]) -> Result<Op, Refused> {
        let flags = u16::from_le_bytes([raw[2], raw[3]]);
        let refused = Refused { tag: word(raw, 24), ends: flags & END != 0 };
        let op = Op {
            kind: Kind::of(raw[0]).ok_or(refused)?,
            func: raw[1],
            flags,
            addr: word(raw, 4),
            len: word(raw, 8),
            a: word(raw, 12),
            b: word(raw, 16),
            c: word(raw, 20),
            tag: refused.tag,
        };
        let known = flags & !(END | op.kind.flags()) == 0 && word(raw, 28) == 0;
        if known && self.place_ok(&op) && self.shape_ok(&op) {
            Ok(op)
        } else {
            Err(refused)
        }
    }

    /// The function and the address range.
    fn place_ok(&self, op: &Op) -> bool {
        if !op.kind.on_bus() {
            return op.func == 0 && op.addr == 0;
        }
        let bytes = if op.flags & FIXED != 0 { 1 } else { op.len.max(1) };
        op.func == self.func
            && op.func != 0
            && op.addr <= MAX_ADDR
            && bytes - 1 <= MAX_ADDR - op.addr
    }

    /// The length and the operation's own numbers; what it does not use is zero.
    fn shape_ok(&self, op: &Op) -> bool {
        let small = matches!(op.len, 1 | 2 | 4);
        let unused = |words: &[u32]| words.iter().all(|w| *w == 0);
        match op.kind {
            Kind::Rw8 => op.len == 0 && op.a <= 0xFF && unused(&[op.b, op.c]),
            Kind::Rd => small && unused(&[op.a, op.b, op.c]),
            Kind::Wr => small && unused(&[op.b, op.c]),
            Kind::Masked => small && op.c == 0,
            Kind::Until => {
                let (tries, gap) = op.tries_and_gap();
                small && (1..=MAX_TRIES).contains(&tries) && gap <= MAX_GAP_US
            }
            Kind::Delay => op.len == 0 && op.a <= MAX_DELAY_US && unused(&[op.b, op.c]),
            Kind::RdData | Kind::WrData => {
                let blocks = op.len / self.block_bytes.max(1);
                let whole = op.len <= self.block_bytes || op.len.is_multiple_of(self.block_bytes);
                op.len >= DATA_WORD
                    && op.len.is_multiple_of(DATA_WORD)
                    && op.len <= self.max_xfer
                    && blocks <= MAX_BLOCKS
                    && whole
                    && op.a.is_multiple_of(DATA_ALIGN)
                    && op.a <= self.data_bytes
                    && op.len <= self.data_bytes - op.a
                    && unused(&[op.b, op.c])
            }
            Kind::OnIrq => op.len == 0 && (1..=MAX_HELD).contains(&op.a) && unused(&[op.b, op.c]),
            Kind::IrqOff => unused(&[op.len, op.a, op.b, op.c]),
        }
    }
}

/// How an operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Status {
    Ok = 0,
    /// [`Kind::Until`] ran out of tries.
    NotMet = 1,
    /// An operation before it in the sequence did not end well; this one did not run.
    Skipped = 2,
    Crc = 3,
    Timeout = 4,
    /// The card's response carried an error; `aux` = its flags.
    Card = 5,
    /// Outside the function's bounds; nothing was touched.
    Refused = 6,
    /// The bus or the card is gone.
    BusGone = 7,
}

impl Status {
    const fn of(raw: u16) -> Option<Self> {
        Some(match raw {
            0 => Self::Ok,
            1 => Self::NotMet,
            2 => Self::Skipped,
            3 => Self::Crc,
            4 => Self::Timeout,
            5 => Self::Card,
            6 => Self::Refused,
            7 => Self::BusGone,
            _ => return None,
        })
    }
}

/// One completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    pub tag: u32,
    pub status: Status,
    pub flags: u16,
    pub value: u32,
    pub aux: u32,
}

impl Done {
    /// The slot's bytes.
    pub fn encode(&self) -> [u8; DONE_BYTES] {
        let mut out = [0u8; DONE_BYTES];
        out[..4].copy_from_slice(&self.tag.to_le_bytes());
        out[4..6].copy_from_slice(&(self.status as u16).to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.value.to_le_bytes());
        out[12..].copy_from_slice(&self.aux.to_le_bytes());
        out
    }

    /// A slot's bytes; `None` for a status this version does not know.
    pub fn decode(raw: &[u8; DONE_BYTES]) -> Option<Self> {
        let at = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
        Some(Self {
            tag: at(0),
            status: Status::of(u16::from_le_bytes([raw[4], raw[5]]))?,
            flags: u16::from_le_bytes([raw[6], raw[7]]),
            value: at(8),
            aux: at(12),
        })
    }

    /// The last completion of its sequence, or of one interrupt's reads.
    pub const fn ends(&self) -> bool {
        self.flags & END != 0
    }

    /// It came with the card's interrupt.
    pub const fn from_irq(&self) -> bool {
        self.flags & FROM_IRQ != 0
    }
}
