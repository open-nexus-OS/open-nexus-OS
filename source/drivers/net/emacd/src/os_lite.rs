// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): bind the MAC (`bind`), begin its reset, then the net drivers'
//! ONE loop (`nexus_ipc::netdev::serve` around `netring::shell`) over the request endpoint, the
//! line, the ring's doorbell and the `Device` deadline (the reset's holds, the MDIO steps, the PHY's
//! backoff, an up link's silence). The pass that reads the reset complete starts the device (`start`):
//! the MAC is claimed, its memory made, the device ring handed to the stack (RFC-0134's order); the
//! MAC is programmed at the first link up. This file is what is the MAC's own: its pass
//! (`Device::pass`) with the lines about it, its counters. Never polled: an idle up link wakes for
//! nothing (the idle gate: `empty == 0`, `wakes <= rx + 2*tx_batches + deadline`, read with
//! `OP_STATS`).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1/P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the pass is host-tested (tests/host/device.rs); board `emacd: ready (…)`,
//!   `net: emac up`, the stats line

mod bind;
mod start;

extern crate alloc;

use alloc::format;
use alloc::string::String;
use nexus_driverkit::netring::hops::{Hop, Hops};
use nexus_driverkit::netring::shell::{NetDriver, Passed, Wake};
use nexus_driverkit::netring::Drained;
use nexus_driverkit::MmioAt;
use nexus_ipc::netdev::{serve, Endpoints};
use nexus_service_topology::slots;

use crate::device::{Fault, Reset};
use crate::phy::Event;
use bind::{Emac, Wiring};

pub type Result<T> = core::result::Result<T, &'static str>;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

/// The MAC under its driver.
#[derive(Default)]
struct Mac {
    /// The MAC in its reset, until the reset was observed complete; then `dev` is made.
    reset: Option<(Reset<MmioAt>, Wiring)>,
    dev: Option<Emac>,
    irq: u32,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
    /// The data path's counters as last reported (`Orders`).
    orders: Orders,
    /// The device ring object, for its refused-maintenance count (`emacd: rings refused=`).
    object: Option<alloc::sync::Arc<nexus_abi::MappedMem>>,
    /// `emacd: FAIL (step=cache-range)` was said.
    cache_failed: bool,
}

/// The data path's counters, reported with the stats line each time one of them reaches the
/// next power of two (the first frame, the second, the fourth, …) — where a board's frames stop
/// (the stack sent nothing / the device took nothing / nothing came back / it stopped after N)
/// shows in one trace, without a timer and in a bounded number of lines (logs for insight;
/// numbers only, never a frame byte).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Orders {
    tx_batches: u32,
    tx: u32,
    rx: u32,
    rx_error: u32,
}

/// The bit length of `n`: 0 for 0, k for 2^(k-1) ..= 2^k - 1.
fn order(n: u64) -> u32 {
    u64::BITS - n.leading_zeros()
}

impl Orders {
    /// `true` = a counter reached its next power of two since the last report.
    fn advance(&mut self, s: &crate::device::Stats) -> bool {
        let now = Orders {
            tx_batches: order(s.tx_batches),
            tx: order(s.tx),
            rx: order(s.rx),
            rx_error: order(s.drops.rx_error),
        };
        core::mem::replace(self, now) != now
    }
}

impl Mac {
    /// The stats line: the idle gate's counters and the drops (numbers only).
    fn stats(&self, bad: u64) {
        let Some(dev) = self.dev.as_ref() else {
            emit("emacd: stats (no device)");
            return;
        };
        let s = dev.stats();
        let d = s.drops;
        emit(&format!(
            "emacd: stats (wakes={} irq={} ring={} deadline={} empty={} rx={} tx={} tx_batches={} \
             stuck={} rx_error={} rx_spanning={} rx_short={} rx_beyond={} bad={})",
            s.wakes,
            s.irq,
            s.ring,
            s.deadline,
            s.empty,
            s.rx,
            s.tx,
            s.tx_batches,
            s.stuck,
            d.rx_error,
            d.rx_spanning,
            d.rx_too_short,
            d.rx_beyond_buffer,
            bad
        ));
        if dev.programmed() {
            // Measurement: what the MAC itself counted, beside what the rings delivered (in
            // hardware order; the names come from the deltas). Three lines: the UART cuts long
            // ones.
            let p = dev.positions();
            emit(&format!(
                "emacd: rings tx_dma={:#010x} tx_head={:#010x} flight={} rx_dma={:#010x} \
                 rx_head={:#010x} armed={} status={:#010x} refused={}",
                p.tx_device,
                p.tx_head,
                p.tx_flight,
                p.rx_device,
                p.rx_head,
                p.rx_armed,
                p.status,
                self.refused()
            ));
            let c = dev.counters();
            emit(&format!(
                "emacd: mac counters tx={} missed={} stop_flush={}",
                joined(&c.tx),
                c.missed,
                c.stop_flush
            ));
            emit(&format!("emacd: mac counters rx0={}", joined(&c.rx[..13])));
            emit(&format!("emacd: mac counters rx13={}", joined(&c.rx[13..])));
        }
    }

    /// Cache maintenance the device ring object refused (a range outside the mapping).
    fn refused(&self) -> u32 {
        self.object.as_ref().map_or(0, |o| o.refused())
    }
}

/// The link edge, as one line (speed and duplex only).
fn link_line(event: Event) {
    match event {
        Event::Up { speed, full_duplex } => emit(&format!(
            "emacd: link up ({:?} {})",
            speed,
            if full_duplex { "full" } else { "half" }
        )),
        Event::Down => emit("emacd: link down"),
        Event::Gone { read: Some(v) } => emit(&format!("emacd: phy gone (read=0x{v:04x})")),
        Event::Gone { read: None } => emit("emacd: phy gone (mdio timeout)"),
    }
}

/// Counters as `a,b,c` (`busy` for one whose read did not complete).
fn joined(values: &[u32]) -> String {
    let mut out = String::new();
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match *v {
            crate::counters::BUSY => out.push_str("busy"),
            v => out.push_str(&format!("{v}")),
        }
    }
    out
}

impl NetDriver for Mac {
    type Fault = Fault;
    const NAME: &'static str = "emacd";
    const UP: &'static str = "net: emac up";

    fn start(&mut self, now: u64) -> Option<bool> {
        self.reset.is_some().then(|| self.step_reset(now))
    }

    fn pass(
        &mut self,
        now: u64,
        wake: Wake,
        complete: &mut dyn FnMut(Drained),
    ) -> Option<core::result::Result<Passed, Fault>> {
        let pass = match self.dev.as_mut()?.pass(now, wake, complete) {
            Ok(pass) => pass,
            Err(fault) => return Some(Err(fault)),
        };
        if pass.stuck != 0 {
            emit(&format!(
                "emacd: irq bit stuck (bits={:#x} held={:#x} enable={:#x} raw={:#010x})",
                pass.stuck, pass.held, pass.enabled, pass.raw
            ));
        }
        if pass.unmasked != 0 {
            emit(&format!(
                "emacd: irq bit enabled again at link up (bits={:#x} enable={:#x})",
                pass.unmasked, pass.enabled
            ));
        }
        if let Some(filter) = &pass.filter {
            start::filter_line(filter);
        }
        let link_up = matches!(pass.link, Some(Event::Up { .. }));
        // Every link edge carries the counters so far (a cable flap is a free snapshot).
        let report = pass.link.is_some();
        if let Some(event) = pass.link {
            link_line(event);
        }
        Some(Ok(Passed { notify: pass.notify, again: pass.again, link_up, report }))
    }

    fn sleep_arm(&mut self) -> core::result::Result<bool, Fault> {
        self.dev.as_mut().map_or(Ok(true), Emac::sleep_arm)
    }

    fn next_deadline(&self) -> Option<u64> {
        match &self.reset {
            Some((reset, _)) => Some(reset.deadline()),
            None => self.dev.as_ref().and_then(Emac::next_deadline),
        }
    }

    fn irq(&self) -> u32 {
        self.irq
    }

    fn stack(&self) -> Option<u32> {
        self.stack
    }

    fn stack_state(&self) -> Option<u32> {
        self.dev.as_ref().map(|dev| dev.rings().ring().stack_state())
    }

    fn counts(&self) -> (u64, u64) {
        let s = self.dev.as_ref().map(Emac::stats).unwrap_or_default();
        (s.tx.saturating_add(s.drops.tx_unsent), s.rx)
    }

    /// In its reset the MAC is not asked: it answers no read there.
    fn running(&self) -> bool {
        self.dev.as_ref().is_some_and(Emac::running)
    }

    fn window(&mut self, hops: &Hops) {
        if let Some(dev) = self.dev.as_mut() {
            dev.open_sums(hops);
        }
    }

    fn hop_detail(&self, hop: Hop, by: &'static str) -> String {
        let sum = self.dev.as_ref().and_then(|dev| dev.rings().frame_sum(hop)).unwrap_or(0);
        format!(" by={by} sum={sum:#010x}")
    }

    fn settled(&mut self) -> bool {
        // A refused maintenance range means the device and the CPU may read different bytes
        // (board 2026-12-15): said once, as a FAIL the board gate does not allow.
        if !self.cache_failed && self.refused() != 0 {
            self.cache_failed = true;
            emit(&format!("emacd: FAIL (step=cache-range refused={})", self.refused()));
        }
        let stats = self.dev.as_ref().map(Emac::stats);
        stats.is_some_and(|s| self.orders.advance(&s))
    }

    fn say_stats(&self, bad: u64) {
        self.stats(bad);
    }

    fn say_fault(&self, fault: Fault) {
        match fault {
            Fault::Rings(e) => emit(&format!("emacd: closed (the rings stopped: {e:?})")),
            Fault::Reset { held, left } => start::never_cleared("link-reset", held, left),
        }
    }
}

pub fn service_main_loop() -> Result<()> {
    let mut mac = Mac::default();
    match bind::bind() {
        Ok(bound) => {
            emit(&format!("emacd: device bound (irq={} buffers={})", bound.irq, bind::BUFFERS));
            // Where the address came from, never the address (RFC-0130 Security).
            emit(&format!("emacd: mac from {}", bound.mac_from));
            mac.irq = bound.irq;
            mac.reset = Some((Reset::begin(bound.regs, now()), bound.wiring));
        }
        Err(e) => start::failed(&e),
    }
    let at = Endpoints {
        server: slots::emacd::SERVER,
        irq: slots::emacd::IRQ_NOTIFY,
        ring: slots::emacd::RING_NOTIFY.recv,
        timer: Some(slots::emacd::TIMER),
    };
    serve(at, mac)
}
