// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the split recorded on the board)
//
// Derived from drivers/net/wireless/realtek/rtw89/mac.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! How the chip's memory is shared out between its users, and how many of its pages the host may
//! fill. Set twice: for the image, and once more for operation.

use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

/// Pages of the payload's buffer and (register, least, most) of each user.
pub struct Split {
    pages: u32,
    quota: [(u32, u32, u32); 11],
}

/// The transmit side's descriptors: pages of 64 bytes, (register, least, most) of each user.
const WDE_QUOTA: [(u32, u32, u32); 4] = [
    (0x00, 112, 112), // the host
    (0x04, 8, 8),     // the processor
    (0x0C, 0, 0),     // packets in
    (0x10, 6, 6),     // its own port
];
const WDE_PAGES: u32 = 126;

/// While an image comes in; pages of 128 bytes.
pub const LOADING: Split = Split {
    pages: 688,
    quota: [
        (0x00, 320, 320), // transmit of the first air side
        (0x04, 0, 0),     // of the second, which this chip has not
        (0x08, 16, 123),  // events
        (0x0C, 16, 16),   // commands
        (0x10, 26, 133),  // the processor
        (0x14, 0, 0),
        (0x18, 178, 285), // receive of the first air side
        (0x1C, 0, 0),
        (0x20, 16, 123), // reports
        (0x24, 1, 1),
        (0x28, 8, 24),
    ],
};

/// While it runs: the same users, the memory the image does not need any more.
pub const RUNNING: Split = Split {
    pages: 1456,
    quota: [
        (0x00, 836, 836),
        (0x04, 0, 0),
        (0x08, 16, 375),
        (0x0C, 16, 16),
        (0x10, 26, 385),
        (0x14, 0, 0),
        (0x18, 178, 537),
        (0x1C, 0, 0),
        (0x20, 16, 375),
        (0x24, 1, 1),
        (0x28, 8, 24),
    ],
};

/// Pages a channel may take, and all together: the descriptors' share of the host.
const CHANNEL_PAGES: u32 = 102 << 16 | 2;
const HOST_PAGES: u32 = 112;
/// Before a command: 40 pages; before a frame: 1.
const PRECHECK: u32 = 40 << 16 | 1;
/// The mode of the flow control for this split.
const FC_MODE: u32 = 2 << HCI_FC_MODE_SHIFT;

/// Shares the memory out.
pub fn split<B: Bus>(io: &mut Io<B>, split: &Split) -> Result<(), Error> {
    let config = DLE_FREE_PAGE_NUM_MASK | DLE_START_BOUND_MASK | DLE_PAGE_SEL_MASK;
    io.clr32(DMAC_FUNC_EN, DLE_WDE_EN | DLE_PLE_EN)?;
    io.set32(DMAC_CLK_EN, DLE_WDE_CLK_EN | DLE_PLE_CLK_EN)?;
    io.mask32(WDE_PKTBUF_CFG, config, WDE_PAGES << 16)?;
    // It begins behind the descriptors' 8 KiB; its pages are twice as long.
    io.mask32(PLE_PKTBUF_CFG, config, split.pages << 16 | 1 << 8 | 1)?;
    for (at, least, most) in WDE_QUOTA {
        io.wr32(WDE_QTA0_CFG + at, most << 16 | least)?;
    }
    for (at, least, most) in split.quota {
        io.wr32(PLE_QTA0_CFG + at, most << 16 | least)?;
    }
    io.set32(DMAC_FUNC_EN, DLE_WDE_EN | DLE_PLE_EN)?;
    io.wait32(WDE_INI_STATUS, DLE_INI_RDY, DLE_INI_RDY, 2_000)?;
    io.wait32(PLE_INI_STATUS, DLE_INI_RDY, DLE_INI_RDY, 2_000)
}

/// The host's share of the pages, by channel.
pub fn flow_control<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.clr32(HCI_FC_CTRL, HCI_FC_EN | HCI_FC_CH12_EN)?;
    for channel in 0..4 {
        io.wr32(ACH0_PAGE_CTRL + 4 * channel, CHANNEL_PAGES)?;
    }
    for channel in 0..2 {
        io.wr32(CH8_PAGE_CTRL + 4 * channel, CHANNEL_PAGES)?;
    }
    io.wr32(PUB_PAGE_CTRL1, HOST_PAGES)?;
    io.wr32(WP_PAGE_CTRL2, 0)?;
    io.wr32(CH_PAGE_CTRL, PRECHECK)?;
    io.wr32(PUB_PAGE_CTRL2, HOST_PAGES)?;
    io.wr32(WP_PAGE_CTRL1, 0)?;
    io.mask32(HCI_FC_CTRL, HCI_FC_MIX_MASK, FC_MODE)?;
    io.set32(HCI_FC_CTRL, HCI_FC_EN | HCI_FC_CH12_EN)
}
