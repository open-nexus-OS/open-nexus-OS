// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The board's display controller: its window, its version (the register map is the measured
//! version's; another is refused), the pipeline programmed from TASK-0250's model over the
//! window, the proof that it scans — the output's line counter moves — and the switch of the
//! scanned plane (the reveal, TASK-0251 P2a step 2).

use nexus_abi::{MmioWindow, Quiesced};
use nexus_driverkit::Mmio;
use nexus_gfx::backend::dc::{
    self, regs, CursorPlane, CursorRect, Mode, Plane, RegWriter, Sequence,
};
use nexus_hal::Bus;
use nexus_service_topology::slots::gpud as topo;

/// The RDMA channel the plane is read through — the one the stock system used at 1080p60
/// (`0x560 = 0x00040002`, the model's golden).
const RDMA: u32 = 1;
/// Reads of the line counter before the scan is declared stuck (bus reads, no clock: one line
/// lasts ~15 µs at 1080p60, so a scanning output moves within a few reads).
const SCAN_POLL_READS: usize = 100_000;

/// How long the line counter is watched for a pipeline a driver before this one left running: the
/// vertical blank, in which the counter of a scanning output stands still, lasts 0.7 ms at
/// 1080p60 and 720p60.
const STOPPED_NS: u64 = 2_000_000;

/// Proof that the pipeline scans nothing: with the pixel clock on, the output's line counter
/// stood still for longer than a vertical blank. The controller is not reset for its driver, so
/// this observation is what it is claimed with (RFC-0134); it only reads memory, and a stopped
/// pipeline reads none until this driver starts it on its own planes.
pub(super) struct PipelineStopped(());

impl Quiesced for PipelineStopped {}

/// Why the controller did not come up.
#[derive(Clone, Copy, Debug)]
pub(super) enum ControllerError {
    /// The granted window is missing or shorter than the register map.
    Window,
    /// A version the register map was not measured on.
    Version(u32),
}

impl core::fmt::Display for ControllerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ControllerError::Window => f.write_str("no window"),
            ControllerError::Version(v) => {
                write!(f, "version=0x{v:08x}, the register map is 0x{:08x}'s", regs::KNOWN_VERSION)
            }
        }
    }
}

pub(super) struct Controller {
    regs: Mmio,
}

/// The model's writer over the window, recording what it wrote (for the read-back).
struct Writer<'a> {
    bus: &'a Mmio,
    written: Sequence,
}

impl RegWriter for Writer<'_> {
    fn write(&mut self, offset: u32, value: u32) {
        self.bus.write(offset as usize, value);
        self.written.write(offset, value);
    }
}

/// How the scan showed itself: the output's line counter moved (two reads apart), or the
/// pipeline's raw vsync was raised — either is the timing generator running.
#[derive(Clone, Copy, Debug)]
pub(super) struct Scan {
    pub lines: Option<(u32, u32)>,
    pub vsync: bool,
}

/// What a plane switch did: its words read back, and whether the controller took the
/// configuration — it clears config-ready when it latches the shadowed words at a frame boundary
/// (the interrupt the stock driver unmasks is named `cfg_rdy_clr`). Observed, not yet a gate: the
/// first switch on the board measures it (TASK-0251 P2a step 2).
pub(super) struct Flip {
    pub readback: Readback,
    /// Reads of config-ready until it read 0, or `None` when it stayed set within the bound.
    pub latched_after: Option<usize>,
}

/// The words the bring-up wrote that read back otherwise (`offset`, wrote, read), and how many
/// were compared — the latch and start words (`CFG_READY`, `SW_START`) are commands, not state.
pub(super) struct Readback {
    pub compared: usize,
    pub differ: [(u32, u32, u32); 8],
    pub ndiffer: usize,
}

impl Controller {
    /// Map the controller's window and check its version.
    pub(super) fn map() -> Result<Self, ControllerError> {
        let mut info = nexus_abi::CapQuery::default();
        nexus_abi::cap_query(topo::DISPLAY_CONTROLLER, &mut info)
            .map_err(|_| ControllerError::Window)?;
        let len = usize::try_from(info.len).map_err(|_| ControllerError::Window)?;
        if info.kind_tag != 2 || len < regs::WINDOW_LEN as usize {
            return Err(ControllerError::Window);
        }
        let window = MmioWindow::map(topo::DISPLAY_CONTROLLER, 0, len)
            .map_err(|_| ControllerError::Window)?;
        let regs_bus = Mmio::new(window);
        let version = regs_bus.read(regs::TOP_VERSION as usize);
        if version != regs::KNOWN_VERSION {
            return Err(ControllerError::Version(version));
        }
        Ok(Controller { regs: regs_bus })
    }

    /// Program the pipeline for `mode`, scanning `plane`; returns what was written.
    pub(super) fn program(&self, mode: &Mode, plane: &Plane) -> Sequence {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::bring_up(&mut w, mode, plane, RDMA);
        w.written
    }

    /// Arm the flip's interrupt (RFC-0101 §8, TASK-0342) — while a flip is latched.
    pub(super) fn flip_irq_arm(&self) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::flip_irq_arm(&mut w);
    }

    /// No interrupt source enabled: the idle display wakes nobody.
    pub(super) fn flip_irq_disarm(&self) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::flip_irq_disarm(&mut w);
    }

    /// The interrupt sources raised now: the pipeline's raw word and the output control's.
    pub(super) fn irq_raised(&self) -> (u32, u32) {
        let out = (regs::outctrl_base(regs::PIPELINE) + regs::OUTCTRL_INT_RAW) as usize;
        (
            self.regs.read(regs::INT_RAW_ONL2 as usize) & regs::INT_ALL,
            self.regs.read(out) & regs::OUTCTRL_INT_ALL,
        )
    }

    /// Acknowledge a wake at the controller: exactly the sources it saw raised cleared.
    pub(super) fn irq_clear(&self, (onl2, out): (u32, u32)) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::irq_clear(&mut w, onl2, out);
    }

    /// The output's line counter now (the scan line a flip was written on).
    pub(super) fn line(&self) -> u32 {
        self.regs.read((regs::outctrl_base(regs::PIPELINE) + regs::OUTCTRL_LINE_COUNT) as usize)
            & 0xffff
    }

    /// A ring flip to `plane` at any line (TASK-0342): the address, the stride, the latch — bus
    /// writes only; the controller takes it at its next frame boundary.
    pub(super) fn flip_latched(&self, plane: &Plane) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::flip_latched(&mut w, RDMA, plane);
    }

    /// Whether the latch still holds configuration the controller has not taken.
    pub(super) fn latch_pending(&self) -> bool {
        self.regs.read(regs::CTL2_CFG_READY as usize) & 1 != 0
    }

    /// Switch the scan to `plane` (the same mode): its address and stride, then the latch.
    pub(super) fn flip(&self, plane: &Plane) -> Flip {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::flip(&mut w, RDMA, plane);
        let readback = self.read_back(&w.written);
        let latched_after =
            (0..SCAN_POLL_READS).find(|_| self.regs.read(regs::CTL2_CFG_READY as usize) & 1 == 0);
        Flip { readback, latched_after }
    }

    /// Put the pointer's layer on the composer, reading `cursor` at `rect` (TASK-0251 P2a step
    /// 3c): the stock pointer channel's words, the layer's rectangle, blend and alpha, the
    /// pipeline's enable word with the pointer's channel — read back.
    pub(super) fn cursor_on(&self, cursor: &CursorPlane, rect: &CursorRect) -> Readback {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::cursor_layer_on(&mut w, cursor, RDMA, rect);
        self.read_back(&w.written)
    }

    /// Move the pointer's layer to `rect`: the channel's crop, the rectangle, the latch — bus
    /// writes only, nothing read back (a move per pointer event).
    pub(super) fn cursor_move(&self, rect: &CursorRect) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::cursor_move(&mut w, rect);
    }

    /// Take the pointer's layer off the composer (the sprite is wholly off screen).
    pub(super) fn cursor_off(&self) {
        let mut w = Writer { bus: &self.regs, written: Sequence::new() };
        dc::cursor_layer_off(&mut w, RDMA);
    }

    /// Read every word `written` names back (the last value per offset).
    pub(super) fn read_back(&self, written: &Sequence) -> Readback {
        let mut rb = Readback { compared: 0, differ: [(0, 0, 0); 8], ndiffer: 0 };
        for (i, w) in written.as_slice().iter().enumerate() {
            let command = w.offset == regs::CTL2_CFG_READY || w.offset == regs::CTL2_SW_START;
            let later = written.as_slice()[i + 1..].iter().any(|n| n.offset == w.offset);
            if command || later {
                continue;
            }
            rb.compared += 1;
            let read = self.regs.read(w.offset as usize);
            if read != w.value {
                if rb.ndiffer < rb.differ.len() {
                    rb.differ[rb.ndiffer] = (w.offset, w.value, read);
                }
                rb.ndiffer += 1;
            }
        }
        rb
    }

    /// The live words of the regions first light touches — the top, the control words, the
    /// clock gates, the interrupts, the DMA top, the plane's channel, composer and output control
    /// of the pipeline — for a failed scan to be judged by.
    pub(super) fn census(&self) {
        let regions = [
            (0x000, 0x100),
            (regs::DPU_CTL_BASE, 0x100),
            (0x700, 0x100),
            (0x900, 0x100),
            (regs::DMA_TOP_BASE, 0x80),
            (regs::rdma_base(RDMA), regs::RDMA_STRIDE),
            (regs::cmps_base(regs::PIPELINE), regs::CMPS_STRIDE),
            (regs::outctrl_base(regs::PIPELINE), 0x100),
        ];
        for (base, len) in regions {
            super::census(&self.regs, "controller", base, len);
        }
    }

    /// Observes the pipeline before anything is programmed: stopped, or the two counter values
    /// that say it scans a plane this driver did not make.
    pub(super) fn stopped(&self) -> Result<PipelineStopped, (u32, u32)> {
        let counter = (regs::outctrl_base(regs::PIPELINE) + regs::OUTCTRL_LINE_COUNT) as usize;
        let now = || nexus_abi::nsec().unwrap_or(0);
        let first = self.regs.read(counter);
        let end = now().saturating_add(STOPPED_NS);
        // Bounded by reads too (a bus read lasts over 100 ns: longer than the blank without a
        // clock).
        for _ in 0..SCAN_POLL_READS {
            let line = self.regs.read(counter);
            if line != first {
                return Err((first, line));
            }
            if now() >= end {
                break;
            }
        }
        Ok(PipelineStopped(()))
    }

    /// Whether the pipeline scans: the output's line counter moving or the raw vsync raised,
    /// polled within the bound. `Err` names the counter's value and the raw interrupt word.
    pub(super) fn scanning(&self) -> Result<Scan, (u32, u32)> {
        let counter = (regs::outctrl_base(regs::PIPELINE) + regs::OUTCTRL_LINE_COUNT) as usize;
        let raw = regs::INT_RAW_ONL2 as usize;
        let first = self.regs.read(counter);
        for _ in 0..SCAN_POLL_READS {
            let now = self.regs.read(counter);
            let vsync = self.regs.read(raw) & regs::INT_VSYNC != 0;
            if now != first || vsync {
                let lines = (now != first).then_some((first, now));
                return Ok(Scan { lines, vsync });
            }
        }
        Err((first, self.regs.read(raw)))
    }
}
