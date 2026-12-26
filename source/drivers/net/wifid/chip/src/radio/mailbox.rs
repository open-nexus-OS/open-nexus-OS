// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the one message this driver sends)
//
// Derived from drivers/net/wireless/realtek/rtw89/{fw.c,fw.h,mac.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The firmware's second way for messages: four words each way and a byte that says they are there.
//! It works while the command channel is stopped, so this is how a transmit is held.

use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

const TAKEN_US: u32 = 5_000;
const ANSWER_US: u32 = 1_000_000;

/// Which queues may transmit, and its answer.
const MAY_TRANSMIT: u32 = 5;
const HELD: u32 = 4;

/// Every queue.
const QUEUES: u16 = 0xFFFF;

/// The messages each way so far: the firmware checks them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Mailbox {
    sent: u32,
    got: u32,
}

impl Mailbox {
    /// Holds every transmit; the queues that were open come back.
    pub(super) fn hold<H: Bus>(&mut self, io: &mut Io<H>) -> Result<u16, Error> {
        let open = io.rd32(CTN_TXEN)? as u16;
        self.may_transmit(io, 0)?;
        Ok(open)
    }

    /// Lets `queues` transmit, and no other. When it returns the firmware did it.
    pub(super) fn may_transmit<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        queues: u16,
    ) -> Result<(), Error> {
        io.wait32(H2CREG_CTRL, 0xFF, 0, TAKEN_US)?;
        let words = [u32::from(queues) << 16 | 2 << 8 | MAY_TRANSMIT, u32::from(QUEUES), 0, 0];
        for (reg, word) in (H2CREG_DATA0..).step_by(4).zip(words) {
            io.wr32(reg, word)?;
        }
        self.sent = (self.sent + 1) & 0xF;
        io.mask32(UDM1, UDM1_HALMAC_H2C_DEQ_CNT_MASK, self.sent << 8)?;
        io.mask32(H2CREG_CTRL, 0xFF, 1)?;

        io.wait32(C2HREG_CTRL, 1, 1, ANSWER_US)?;
        let answer = io.rd32(C2HREG_DATA0)?;
        io.clr32(C2HREG_CTRL, 0xFF)?;
        self.got = (self.got + 1) & 0xF;
        io.mask32(UDM1, UDM1_HALMAC_C2H_ENQ_CNT_MASK, self.got << 12)?;
        if answer & 0x7F != HELD {
            return Err(Error::Answer((answer & 0x7F) as u8));
        }
        Ok(())
    }
}
