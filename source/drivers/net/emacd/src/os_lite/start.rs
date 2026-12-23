// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's start on the OS, in the order RFC-0134 asks of every driver: the MAC's reset
//! read back complete, the claim, the memory made for it, the hand-over of the device ring to
//! the stack, the PHY probed (a later pass programs the MAC, at the first link up). It runs in the
//! pass that observed the reset; the hand-over waits for the stack's answer there, without a clock
//! (the stack answers or dies, and its death ends the wait), and the stack asks this driver nothing
//! in between.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0377 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the reset and the start are host-tested (tests/host/reset.rs, device.rs);
//!   board `emacd: found (`, `emacd: reset done (`, `emacd: ready`

use alloc::format;

use nexus_abi::Tenure;
use nexus_driverkit::MmioAt;
use nexus_service_topology::slots;

use super::bind::{self, BindError, Wiring};
use super::{emit, now, State};
use crate::device::{Device, Found, ResetDone, RxFilter, Step};

/// The DMA side as a line's words: never an address.
fn dma_side(found: Found) -> alloc::string::String {
    let word = |set| if set { "set" } else { "zero" };
    let (current, bases) = (word(found.current), word(found.bases));
    format!("running={} current={current} bases={bases}", u8::from(found.running))
}

/// `emacd: FAIL (step=..)`.
pub(super) fn failed(e: &BindError) {
    match e.code {
        Some(code) => emit(&format!("emacd: FAIL (step={} cc={code})", e.step)),
        None => emit(&format!("emacd: FAIL (step={})", e.step)),
    }
}

/// A reset that never read complete, at `step`.
pub(super) fn never_cleared(step: &str, held: bool, left: Found) {
    emit(&format!("emacd: FAIL (step={step} bit={} {})", u8::from(held), dma_side(left)));
}

/// The group filter the MAC runs with, read back from it, not echoed.
pub(super) fn filter_line(f: &RxFilter) {
    let words = |w: [u16; 4]| format!("{:04x}.{:04x}.{:04x}.{:04x}", w[0], w[1], w[2], w[3]);
    emit(&format!(
        "emacd: rx filter (groups={} hash={} control={:#x} reset={})",
        if f.all_groups() { "all" } else { "hash" },
        words(f.hash),
        f.control,
        words(f.reset)
    ));
}

impl State {
    /// The reset's due step; `true` = the MAC runs now and wants its first pass.
    pub(super) fn step_reset(&mut self, now: u64) -> bool {
        let Some((reset, wiring)) = self.reset.take() else {
            return false;
        };
        match reset.step(now) {
            Step::Waiting(reset) => self.reset = Some((reset, wiring)),
            Step::Found(reset, found) => {
                emit(&format!("emacd: found ({})", dma_side(found)));
                self.reset = Some((reset, wiring));
            }
            Step::Complete(done) => match self.start(done, &wiring) {
                Ok(()) => return true,
                Err(e) => failed(&e),
            },
            Step::NeverCleared { held, left } => never_cleared("reset", held, left),
        }
        false
    }

    fn start(&mut self, done: ResetDone<MmioAt>, wiring: &Wiring) -> Result<(), BindError> {
        emit("emacd: reset done (control=0 current=zero bases=zero)");
        let at = |step| BindError { step, code: None };
        let tenure = Tenure::claim(slots::emacd::MMIO, &done).map_err(|_| at("claim"))?;
        let (rings, object) = bind::memory(&tenure, wiring)?;
        let attached = nexus_ipc::netdev::attach(
            slots::emacd::NETSTACKD.send,
            slots::emacd::REPLY,
            slots::emacd::RING_NOTIFY.send,
            &object,
        );
        match attached {
            Ok(stack) => self.stack = Some(stack),
            Err(step) => emit(&format!("emacd: FAIL (step=attach at={step})")),
        }
        self.object = Some(object);
        // The clock again: the hand-over waited for the stack.
        let mut dev = Device::start(done, rings, wiring.mac, wiring.phy_addr, now());
        self.hops.open();
        dev.open_sums(&self.hops);
        self.dev = Some(dev);
        let _ = nexus_service_entry::ready("emacd: ready");
        Ok(())
    }
}
