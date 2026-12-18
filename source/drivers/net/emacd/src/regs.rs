// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's register map (offsets from the node's window) and the words the driver
//! writes, from the fact sheet (`docs/board/measurements/2026-12-14-ethernet-entropy-clock/`,
//! two-hands rule: written from the sheet and the measured words, no reference code opened).
//! Pure: offsets, bit positions and the functions that build a word — no bus access here.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/regs.rs (the measured idle words reproduced)

// ---- DMA block ----
/// Soft reset, burst length, 64-bit mode.
pub const DMA_CONFIG: usize = 0x000;
/// Bit 0 TX DMA run, bit 1 RX DMA run.
pub const DMA_CONTROL: usize = 0x004;
/// Interrupt status (bits below) and the DMA state fields 18:16, 23:20.
pub const DMA_STATUS: usize = 0x008;
/// Per-source enable, same positions as the status.
pub const DMA_IRQ_ENABLE: usize = 0x00c;
/// Write any value: the TX DMA re-reads its ring.
pub const TX_POLL_DEMAND: usize = 0x014;
/// Write any value: the RX DMA re-reads its ring.
pub const RX_POLL_DEMAND: usize = 0x018;
pub const TX_RING_BASE: usize = 0x01c;
pub const RX_RING_BASE: usize = 0x020;
/// Frames the MAC dropped for want of a receive descriptor (read-only counter).
pub const MISSED_FRAMES: usize = 0x024;
/// RX interrupt mitigation: frames 7:0, timeout 27:8, bit 31 enable.
pub const RX_MITIGATION: usize = 0x02c;
/// The DMA's current descriptor pointers (read-only; never used as an index).
pub const TX_CURRENT_DESC: usize = 0x030;
pub const RX_CURRENT_DESC: usize = 0x038;

// DMA_CONFIG bits.
pub const DMA_CONFIG_SOFT_RESET: u32 = 1 << 0;
/// One-hot burst length; bit 5 = 16 words (the stock value).
pub const DMA_CONFIG_BURST_16: u32 = 1 << 5;
pub const DMA_CONFIG_STRICT_BURST: u32 = 1 << 17;
pub const DMA_CONFIG_64BIT: u32 = 1 << 18;
/// The stock DMA configuration word (measured idle 0x00060020).
pub const DMA_CONFIG_RUN: u32 = DMA_CONFIG_STRICT_BURST | DMA_CONFIG_64BIT | DMA_CONFIG_BURST_16;

pub const DMA_CONTROL_TX_RUN: u32 = 1 << 0;
pub const DMA_CONTROL_RX_RUN: u32 = 1 << 1;

// DMA_STATUS / DMA_IRQ_ENABLE bits.
pub const IRQ_TX_DONE: u32 = 1 << 0;
pub const IRQ_TX_UNAVAILABLE: u32 = 1 << 1;
pub const IRQ_TX_STOPPED: u32 = 1 << 2;
pub const IRQ_RX_DONE: u32 = 1 << 4;
pub const IRQ_RX_UNAVAILABLE: u32 = 1 << 5;
pub const IRQ_RX_STOPPED: u32 = 1 << 6;
pub const IRQ_RX_MISSED: u32 = 1 << 7;
pub const IRQ_MAC: u32 = 1 << 8;
/// Every interrupt status bit (the state fields 16..23 are not events).
pub const IRQ_ALL: u32 = IRQ_TX_DONE
    | IRQ_TX_UNAVAILABLE
    | IRQ_TX_STOPPED
    | IRQ_RX_DONE
    | IRQ_RX_UNAVAILABLE
    | IRQ_RX_STOPPED
    | IRQ_RX_MISSED
    | IRQ_MAC;
/// The sources the driver enables (stock 0xd5: TX done, TX stopped, RX done, RX stopped, RX
/// missed) plus RX unavailable, after which the driver writes the RX poll demand.
pub const IRQ_ENABLED: u32 = IRQ_TX_DONE
    | IRQ_TX_STOPPED
    | IRQ_RX_DONE
    | IRQ_RX_UNAVAILABLE
    | IRQ_RX_STOPPED
    | IRQ_RX_MISSED;

/// The mitigation word the driver writes: the stock word (measured 0x80924040 — enabled, 64
/// frames, timeout 0x09240; the stock system's `ethtool -c` reads `rx-frames 64`, `rx-usecs 120`,
/// so the timeout counts 312 per microsecond): a lone frame raises receive done at the latest
/// 120 us after it. The word 0 (no mitigation, frame count 0) holds receive done set from its
/// write on, and no acknowledge clears it (board 2026-12-16: a trace of the status after each
/// start step read it set right after this write): every frame then waited for the silence
/// deadline.
pub const RX_MITIGATION_STOCK: u32 = 0x8092_4040;

// ---- MAC block ----
/// Speed 1:0 (0 = 10, 1 = 100, 2 = 1000 Mbit/s), bit 2 full duplex.
pub const MAC_GLOBAL_CONTROL: usize = 0x100;
pub const MAC_TX_CONTROL: usize = 0x104;
pub const MAC_RX_CONTROL: usize = 0x108;
pub const MAX_FRAME_SIZE: usize = 0x10c;
pub const TX_JABBER_SIZE: usize = 0x110;
pub const RX_JABBER_SIZE: usize = 0x114;
/// Bit 0..3 enable address filter 1..4; bit 8 promiscuous.
pub const MAC_ADDRESS_CONTROL: usize = 0x118;
/// The first address filter: HIGH (bytes 0,1), MED (2,3), LOW (4,5), byte n+1 in bits 15:8.
pub const MAC_ADDRESS1_HIGH: usize = 0x120;
pub const MAC_ADDRESS1_MED: usize = 0x124;
pub const MAC_ADDRESS1_LOW: usize = 0x128;
/// Four 16-bit words of the 64-bit multicast hash.
pub const MULTICAST_HASH: [usize; 4] = [0x150, 0x154, 0x158, 0x15c];
/// A hash word that passes every group address (16 bits; the bits above are not written).
pub const MULTICAST_HASH_ALL: u32 = 0xffff;
pub const MDIO_CONTROL: usize = 0x1a0;
pub const MDIO_DATA: usize = 0x1a4;
pub const TX_FIFO_ALMOST_FULL: usize = 0x1c0;
pub const TX_START_THRESHOLD: usize = 0x1c4;
pub const RX_START_THRESHOLD: usize = 0x1c8;
pub const MAC_IRQ_ENABLE: usize = 0x1e4;

pub const MAC_TX_ENABLE: u32 = 1 << 0;
pub const MAC_TX_AUTO_RETRY: u32 = 1 << 3;
pub const MAC_RX_ENABLE: u32 = 1 << 0;
pub const MAC_RX_STORE_FORWARD: u32 = 1 << 3;
pub const MAC_ADDRESS_FILTER1: u32 = 1 << 0;

/// The stock frame limits (measured: max frame 0x5ee = 1518, jabber 0x600 both ways).
pub const MAX_FRAME_STOCK: u32 = 0x5ee;
pub const JABBER_STOCK: u32 = 0x600;
/// The stock FIFO thresholds (measured 0x1f8, 0x5ee, 0xc).
pub const TX_FIFO_ALMOST_FULL_STOCK: u32 = 0x1f8;
pub const TX_START_STOCK: u32 = 0x5ee;
pub const RX_START_STOCK: u32 = 0xc;

// MDIO_CONTROL fields.
pub const MDIO_PHY_SHIFT: u32 = 0;
pub const MDIO_REG_SHIFT: u32 = 5;
pub const MDIO_READ: u32 = 1 << 10;
pub const MDIO_START: u32 = 1 << 15;

/// A link's speed as the MAC's global control encodes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Mbit10,
    Mbit100,
    Mbit1000,
}

impl Speed {
    pub const fn mbit(self) -> u32 {
        match self {
            Speed::Mbit10 => 10,
            Speed::Mbit100 => 100,
            Speed::Mbit1000 => 1000,
        }
    }

    const fn field(self) -> u32 {
        match self {
            Speed::Mbit10 => 0,
            Speed::Mbit100 => 1,
            Speed::Mbit1000 => 2,
        }
    }
}

/// The global control word for a link: the speed field and the duplex bit set, every other bit
/// of `current` kept (the link handler writes speed and duplex and nothing else).
pub const fn global_control(current: u32, speed: Speed, full_duplex: bool) -> u32 {
    let base = current & !0b111;
    base | speed.field() | if full_duplex { 1 << 2 } else { 0 }
}

/// The three address-filter words of `mac` (HIGH, MED, LOW).
pub const fn address_words(mac: [u8; 6]) -> [u32; 3] {
    [
        (mac[0] as u32) | (mac[1] as u32) << 8,
        (mac[2] as u32) | (mac[3] as u32) << 8,
        (mac[4] as u32) | (mac[5] as u32) << 8,
    ]
}

/// The MDIO control word that starts a transaction on `phy`'s register `reg` (both 5 bits).
pub const fn mdio_command(phy: u8, reg: u8, read: bool) -> u32 {
    ((phy as u32 & 0x1f) << MDIO_PHY_SHIFT)
        | ((reg as u32 & 0x1f) << MDIO_REG_SHIFT)
        | if read { MDIO_READ } else { 0 }
        | MDIO_START
}
