// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): bind the MAC (`bind`), begin its reset, then ONE loop — the
//! request endpoint, the line's notify endpoint, the ring's doorbell, the `Device` deadline (the
//! reset's holds, the MDIO steps, the PHY's backoff, an up link's silence) and a drained hook.
//! The pass that reads the reset complete starts the device (`start`): the MAC is claimed, its
//! memory made, the device ring handed to the stack (RFC-0134's order); the MAC is programmed at
//! the first link up. The handlers only record that they fired; the hook runs the one pass per wake (`Device::pass`),
//! completes the line with the pass's proof, sends the stack at most one notify, and parks only
//! when `sleep_arm` says so. Never polled: an idle up
//! link wakes for nothing (the idle gate: `empty == 0`, `wakes <= rx + 2*tx_batches + deadline`,
//! read with `OP_STATS`).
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
use core::mem::take;

use nexus_driverkit::netring::control as wire;
use nexus_driverkit::netring::hops::{Hop, Hops};
use nexus_driverkit::netring::{Drained, STATE_ATTACHED, STATE_REFUSED};
use nexus_driverkit::MmioAt;
use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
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

/// What the stack said about the device, as far as it was reported.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attach {
    Waiting,
    Up,
    Refused,
}

struct State {
    /// The MAC in its reset, until the reset was observed complete; then `dev` is made.
    reset: Option<(Reset<MmioAt>, Wiring)>,
    dev: Option<Emac>,
    irq: u32,
    /// The handlers' records since the last pass (`Wake`).
    irq_pending: bool,
    ring_pending: bool,
    deadline_pending: bool,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
    attach: Attach,
    /// Request frames that were not one of the wire's.
    unknown: u64,
    /// The data path's counters as last reported (`Orders`).
    orders: Orders,
    /// The `net-lease` chain's driver hops (N3 sent, N4 received).
    hops: Hops,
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

impl State {
    /// The stats line: the idle gate's counters and the drops (numbers only).
    fn stats(&self) {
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
            self.unknown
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

    /// Ends this process as the harness asked, and says what it leaves running. In its reset the
    /// MAC is not asked: it answers no read there.
    fn crash(&self) -> ! {
        let running = self.dev.as_ref().is_some_and(Emac::running);
        let rx = self.dev.as_ref().map(Emac::stats).unwrap_or_default().rx;
        emit(&format!("emacd: selftest crash requested (running={} rx={rx})", u8::from(running)));
        nexus_abi::exit(wire::CRASH_EXIT)
    }

    /// Cache maintenance the device ring object refused (a range outside the mapping).
    fn refused(&self) -> u32 {
        self.object.as_ref().map_or(0, |o| o.refused())
    }

    /// The device is closed (`Device` stopped it): said once, with the counters; the line is
    /// never completed again, so it stays masked.
    fn fault(&mut self, fault: Fault) {
        match fault {
            Fault::Rings(e) => emit(&format!("emacd: closed (the rings stopped: {e:?})")),
            Fault::Reset { held, left } => start::never_cleared("link-reset", held, left),
        }
        self.stats();
        self.notify();
    }

    /// One notify to the stack (a full queue already holds a wake).
    fn notify(&self) {
        if let Some(stack) = self.stack {
            let _ = nexus_ipc::exchange::send_nonblocking(stack, &[1]);
        }
    }

    /// Reports the stack's verdict on the device once.
    fn watch_attach(&mut self) {
        let Some(dev) = self.dev.as_ref().filter(|_| self.attach == Attach::Waiting) else {
            return;
        };
        let state = dev.rings().ring().stack_state();
        if state & STATE_REFUSED != 0 {
            self.attach = Attach::Refused;
            emit(&format!("emacd: attach refused (state={state:#x})"));
        } else if state & STATE_ATTACHED != 0 {
            self.attach = Attach::Up;
            emit("net: emac up");
        }
    }
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    match wire::parse_request(request.frame) {
        Ok(wire::OP_STATS) => {
            state.stats();
            let _ = responder.reply(&wire::answer(wire::OP_STATS, wire::STATUS_OK));
        }
        // The proof harness ends the driver with its device running (RFC-0134's kill lane). No
        // register is written and the stack is not told: this is what a fault leaves behind.
        Ok(wire::OP_SELFTEST_CRASH) if wire::from_harness(request.sender_service_id) => {
            state.crash()
        }
        Ok(wire::OP_SELFTEST_CRASH) => {
            state.unknown = state.unknown.saturating_add(1);
            emit("emacd: crash denied (foreign sender)");
        }
        // Not answered: the responder closes a moved capability.
        _ => state.unknown = state.unknown.saturating_add(1),
    }
}

fn on_irq(state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {
    state.irq_pending = true;
}

fn on_ring(state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {
    state.ring_pending = true;
}

fn next_deadline(state: &State) -> Option<u64> {
    match &state.reset {
        Some((reset, _)) => Some(reset.deadline()),
        None => state.dev.as_ref().and_then(Emac::next_deadline),
    }
}

/// Only recorded: the pass in the drained hook of the same wake runs it.
fn on_deadline(state: &mut State, _now: u64) {
    state.deadline_pending = true;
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

/// What ran this pass, for the chain's driver hops: the wake's sources, `again` for a pass
/// the last one asked for.
fn woken_by(w: &crate::device::Wake) -> &'static str {
    match (w.irq, w.ring, w.deadline) {
        (false, false, false) => "again",
        (true, false, false) => "irq",
        (false, true, false) => "ring",
        (false, false, true) => "deadline",
        (true, true, false) => "irq+ring",
        (true, false, true) => "irq+deadline",
        (false, true, true) => "ring+deadline",
        (true, true, true) => "irq+ring+deadline",
    }
}

/// One pass per wake, last before the park decision.
fn drained(state: &mut State, now: u64) -> AfterDrain {
    if state.reset.is_some() {
        // What the line and the doorbell recorded meanwhile stays recorded for the first pass.
        state.deadline_pending = false;
        if !state.step_reset(now) {
            return AfterDrain::Park;
        }
        return AfterDrain::Again;
    }
    let wake = crate::device::Wake {
        irq: take(&mut state.irq_pending),
        ring: take(&mut state.ring_pending),
        deadline: take(&mut state.deadline_pending),
    };
    let by = woken_by(&wake);
    let irq = state.irq;
    let Some(dev) = state.dev.as_mut() else {
        return AfterDrain::Park;
    };
    let outcome = dev.pass(now, wake, |_: Drained| {
        let _ = nexus_abi::irq_complete(irq);
    });
    let pass = match outcome {
        Ok(pass) => pass,
        Err(fault) => {
            state.fault(fault);
            return AfterDrain::Park;
        }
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
    if let Some(event) = pass.link {
        if matches!(event, Event::Up { .. }) {
            state.hops.open();
            if let Some(dev) = state.dev.as_mut() {
                dev.open_sums(&state.hops);
            }
        }
        link_line(event);
        // Every link edge carries the counters so far (a cable flap is a free snapshot).
        state.stats();
    }
    if let Some(dev) = state.dev.as_ref() {
        let s = dev.stats();
        let t_us = now / 1000;
        state.hops.advance(s.tx.saturating_add(s.drops.tx_unsent), s.rx, |hop| {
            let sum = dev.rings().frame_sum(hop).unwrap_or(0);
            match hop {
                Hop::Tx(n) => {
                    emit(&format!("emacd: chain N3 tx n={n} by={by} sum={sum:#010x} t_us={t_us}"))
                }
                Hop::Rx(n) => {
                    emit(&format!("emacd: chain N4 rx n={n} by={by} sum={sum:#010x} t_us={t_us}"))
                }
            }
        });
        if state.orders.advance(&s) {
            state.stats();
        }
    }
    // A refused maintenance range means the device and the CPU may read different bytes
    // (board 2026-12-15): said once, as a FAIL the board gate does not allow.
    if !state.cache_failed && state.refused() != 0 {
        state.cache_failed = true;
        emit(&format!("emacd: FAIL (step=cache-range refused={})", state.refused()));
    }
    if pass.notify {
        state.notify();
    }
    state.watch_attach();
    if pass.again {
        return AfterDrain::Again;
    }
    let Some(dev) = state.dev.as_mut() else {
        return AfterDrain::Park;
    };
    match dev.sleep_arm() {
        Ok(true) => AfterDrain::Park,
        Ok(false) => AfterDrain::Again,
        Err(fault) => {
            state.fault(fault);
            AfterDrain::Park
        }
    }
}

pub fn service_main_loop() -> Result<()> {
    let mut state = State {
        reset: None,
        dev: None,
        irq: 0,
        irq_pending: false,
        ring_pending: false,
        deadline_pending: false,
        stack: None,
        attach: Attach::Waiting,
        unknown: 0,
        orders: Orders::default(),
        hops: Hops::default(),
        object: None,
        cache_failed: false,
    };
    match bind::bind() {
        Ok(bound) => {
            emit(&format!("emacd: device bound (irq={} buffers={})", bound.irq, bind::BUFFERS));
            // Where the address came from, never the address (RFC-0130 Security).
            emit(&format!("emacd: mac from {}", bound.mac_from));
            state.irq = bound.irq;
            state.reset = Some((Reset::begin(bound.regs, now()), bound.wiring));
        }
        Err(e) => start::failed(&e),
    }
    ServiceLoop::new("emacd", slots::emacd::SERVER, on_request)
        .with_notifies([
            NotifySource { recv_slot: slots::emacd::IRQ_NOTIFY, on_frame: on_irq },
            NotifySource { recv_slot: slots::emacd::RING_NOTIFY.recv, on_frame: on_ring },
        ])
        .with_deadlines(
            slots::emacd::TIMER,
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: next_deadline,
                run: on_deadline,
            }],
        )
        .on_drained(drained)
        .run(&mut state)
}
