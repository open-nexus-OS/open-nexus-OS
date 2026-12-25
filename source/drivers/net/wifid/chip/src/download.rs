// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the SDIO side, packets in
// batches)
//
// Derived from drivers/net/wireless/realtek/rtw89/{mac.c,fw.c,fw.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The firmware's way into the chip: the buffers and the flow control a download needs, the chip's
//! processor stopped and started in download mode, the header, the packets, "ready".

use crate::bus::{Bus, Io};
use crate::channel::{put, PAGE, PLACE, PLACES};
use crate::image::{Image, MAX_HEADER, PACKET_BYTES};
use crate::regs::*;
use crate::wire::{self, Acks, Command, Tx};
use crate::{buffers, Error};

/// The bus interface's own control. Bit 3 is set before the first transmit, as recorded; what it
/// selects is not documented.
const LOCAL_CTRL: u32 = 0x1000;
const LOCAL_CTRL_TRANSMIT: u32 = 1 << 3;

/// The packets of a batch: half of the chip's free pages, so the next batch is on its way while it
/// takes this one.
const BATCH: usize = 16;
const _: () = assert!(BATCH <= PLACES);
const _: () = assert!(wire::bus_len(wire::TX_HEAD + PACKET_BYTES) <= PLACE);

/// How long the chip may take: for the way of the header, for a batch, for its own start.
const PATH_US: u32 = 40_000;
const DRAIN_US: u32 = 20_000;
const START_US: u32 = 400_000;

/// What the chip says about the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Initial,
    Ongoing,
    ChecksumFail,
    SecurityFail,
    AnotherCut,
    /// Taken, not started yet.
    Taken,
    Ready,
    Unknown(u8),
}

impl State {
    /// From the firmware control register.
    pub fn of(control: u32) -> Self {
        match (control & FWDL_STS_MASK) >> FWDL_STS_SHIFT {
            0 => Self::Initial,
            1 => Self::Ongoing,
            2 => Self::ChecksumFail,
            3 => Self::SecurityFail,
            4 => Self::AnotherCut,
            6 => Self::Taken,
            7 => Self::Ready,
            other => Self::Unknown(other as u8),
        }
    }
}

/// The buffers, the flow control and the processor, up to where it waits for a header.
pub fn prepare<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.wr32(crate::power::LOCAL_INT_MASK, 0)?;
    io.set32(HCI_FUNC_EN, HCI_TXDMA_EN | HCI_RXDMA_EN)?;
    io.wr32(DMAC_FUNC_EN, MAC_FUNC_EN | DMAC_FUNC_EN_BIT | DISPATCHER_EN | PKT_BUF_EN)?;
    io.wr32(DMAC_CLK_EN, DISPATCHER_CLK_EN)?;
    buffers::split(io, &buffers::LOADING)?;
    buffers::flow_control(io)?;
    io.set32(HCI_OPT_CTRL, WAKE_CTRL)?;
    io.set32(LOCAL_CTRL, LOCAL_CTRL_TRANSMIT)?;
    stop_processor(io)?;
    start_processor(io)
}

fn stop_processor<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.clr32(PLATFORM_ENABLE, WCPU_EN)?;
    io.clr32(WCPU_FW_CTRL, WCPU_FWDL_EN | H2C_PATH_RDY | FWDL_PATH_RDY)?;
    io.clr32(SYS_CLK_CTRL, CPU_CLK_EN)?;
    // Its watchdog ends with the bus wrapper it hangs on.
    io.clr32(PLATFORM_ENABLE, APB_WRAP_EN)?;
    io.set32(PLATFORM_ENABLE, APB_WRAP_EN)?;
    io.clr32(PLATFORM_ENABLE, PLATFORM_EN)?;
    io.set32(PLATFORM_ENABLE, PLATFORM_EN)
}

fn start_processor<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    // The source takes size 2 here; both images were measured with 1 on this chip.
    io.mask32(SEC_CTRL, SEC_IDMEM_SIZE_CONFIG_MASK, 1 << 16)?;
    for clean in [LDM, HALT_H2C_CTRL, HALT_C2H_CTRL, HALT_H2C, HALT_C2H] {
        io.wr32(clean, 0)?;
    }
    // Written back: what an earlier life left is seen.
    io.mask32(HISR0, 0, 0)?;
    io.set32(SYS_CLK_CTRL, CPU_CLK_EN)?;
    let left = WCPU_FWDL_EN | H2C_PATH_RDY | FWDL_PATH_RDY | FWDL_STS_MASK;
    io.mask32(WCPU_FW_CTRL, left, WCPU_FWDL_EN)?;
    io.mask16(BOOT_REASON, BOOT_REASON_MASK, 0)?;
    io.set32(PLATFORM_ENABLE, WCPU_EN)?;
    io.wr32(UDM1, 0)
}

/// Loads `image` and waits until it runs.
pub fn run<B: Bus>(io: &mut Io<B>, image: &Image<'_>) -> Result<(), Error> {
    if io.bus().data_bytes() < BATCH * PLACE {
        return Err(Error::NoRoom);
    }
    io.wait32(WCPU_FW_CTRL, H2C_PATH_RDY, H2C_PATH_RDY, PATH_US)?;
    let mut header = [0; MAX_HEADER];
    let header = image.header(&mut header);
    let command = Command::FIRMWARE_HEADER.head(0, header.len(), Acks::NONE);
    put(io, 0, Tx::command(), &[&command, header])?;
    io.wait32(WCPU_FW_CTRL, FWDL_PATH_RDY, FWDL_PATH_RDY, PATH_US)?;
    io.wr32(HALT_H2C_CTRL, 0)?;
    io.wr32(HALT_C2H_CTRL, 0)?;

    // The header still lies in the first place: it goes out with the first packets.
    let mut next = 1;
    for packet in image.packets() {
        if next == BATCH {
            // It runs what lies in the places: they are free again, and the chip has pages.
            io.wait_pages((BATCH * PLACE) as u32 / PAGE, DRAIN_US)?;
            next = 0;
        }
        put(io, next, Tx::firmware(), &[packet])?;
        next += 1;
    }
    match io.wait32(WCPU_FW_CTRL, FWDL_STS_MASK, FWDL_STS_MASK, START_US).and_then(|()| io.flush())
    {
        Err(Error::NotReached { reg: WCPU_FW_CTRL, value }) => {
            Err(Error::Firmware(State::of(value)))
        }
        other => other,
    }
}
