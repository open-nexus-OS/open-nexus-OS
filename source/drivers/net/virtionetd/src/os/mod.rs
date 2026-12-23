// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): bind the card, announce readiness, hand the device ring
//! to the stack, then ONE loop — the request endpoint, the interrupt's notify endpoint, the
//! ring's doorbell and a drained hook. No deadline source, no timer: the driver runs when the
//! device or the stack has something for it and parks otherwise.
//!
//! The two notify handlers only record that they fired; the hook does the one pass per wake
//! (`Net::pass`), completes the interrupt with the pass's proof, sends the stack at most one
//! notify, and parks only when `sleep_arm` says the rings are empty.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `virtionetd: ready`, `net: virtio-net up`; the pass: tests/device.rs

mod device;

use alloc::format;

use nexus_driverkit::netring::hops::{Hop, Hops};
use nexus_driverkit::netring::{STATE_ATTACHED, STATE_REFUSED};
use nexus_ipc::service_loop::{AfterDrain, NotifySource, Request, Responder, ServiceLoop};
use nexus_service_topology::slots;

use crate::device::Fault;
use device::Card;
use nexus_driverkit::netring::control as wire;

pub type Result<T> = core::result::Result<T, &'static str>;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

/// What the stack said about the device, as far as it was reported.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attach {
    Waiting,
    Up,
    Refused,
}

struct State {
    card: Option<Card>,
    irq: u32,
    /// The line fired and is not completed yet.
    irq_pending: bool,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
    attach: Attach,
    /// Request frames that were not one of the wire's.
    unknown: u64,
    /// The `net-lease` chain's driver hops (N3 sent, N4 received), one window from bind.
    hops: Hops,
}

impl State {
    fn stats(&self) {
        let s = self.card.as_ref().map(Card::stats).unwrap_or_default();
        emit(&format!(
            "virtionetd: stats (rx={} tx={} drop_nobuf={} bad={})",
            s.rx,
            s.tx,
            s.drop_nobuf,
            s.bad.saturating_add(self.unknown)
        ));
    }

    /// Ends this process as the harness asked, and says what it leaves running.
    fn crash(&self) -> ! {
        let running = self.card.as_ref().is_some_and(Card::running);
        let rx = self.card.as_ref().map(Card::stats).unwrap_or_default().rx;
        emit(&format!(
            "virtionetd: selftest crash requested (running={} rx={rx})",
            u8::from(running)
        ));
        nexus_abi::exit(wire::CRASH_EXIT)
    }

    /// The device is closed (`Net` reset it): said once, with the counters. The line is
    /// never completed again, so it stays masked.
    fn fault(&mut self, fault: Fault) {
        match fault {
            Fault::Ring(e) => {
                emit(&format!("virtionetd: closed (the stack broke the ring: {e:?})"))
            }
            Fault::UsedIndex => emit("virtionetd: closed (the device broke a used ring)"),
        }
        self.stats();
        if let Some(stack) = self.stack {
            // The link word is 0 now: the stack reads it on this notify.
            let _ = nexus_ipc::exchange::send_nonblocking(stack, &[1]);
        }
    }

    /// Reports the stack's verdict on the device once.
    fn watch_attach(&mut self) {
        let Some(card) = self.card.as_ref().filter(|_| self.attach == Attach::Waiting) else {
            return;
        };
        let state = card.stack_state();
        // By mask (RFC-0105 §1 amendment 2026-12-14): bit1 (admin-down) may join bit0 later.
        if state & STATE_REFUSED != 0 {
            self.attach = Attach::Refused;
            emit(&format!("virtionetd: attach refused (state={state:#x})"));
        } else if state & STATE_ATTACHED != 0 {
            self.attach = Attach::Up;
            emit("net: virtio-net up");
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
            emit("virtionetd: crash denied (foreign sender)");
        }
        // Not answered: the responder closes a moved capability.
        _ => state.unknown = state.unknown.saturating_add(1),
    }
}

fn on_irq(state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {
    state.irq_pending = true;
}

/// The stack's doorbell carries no data: the hook reads the rings.
fn on_ring(_state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// One pass per wake, last before the park decision.
fn drained(state: &mut State, now: u64) -> AfterDrain {
    let Some(card) = state.card.as_mut() else {
        return AfterDrain::Park;
    };
    let irq = core::mem::take(&mut state.irq_pending);
    let outcome = card.pass(irq).and_then(|pass| {
        if let Some(drained) = pass.irq {
            device::complete(state.irq, drained);
        }
        if let (true, Some(stack)) = (pass.notify, state.stack) {
            // A full queue already holds a wake for the stack.
            let _ = nexus_ipc::exchange::send_nonblocking(stack, &[1]);
        }
        card.sleep_arm()
    });
    match outcome {
        Ok(park) => {
            if let Some(s) = state.card.as_ref().map(Card::stats) {
                let t_us = now / 1000;
                state.hops.advance(s.tx, s.rx, |hop| match hop {
                    Hop::Tx(n) => emit(&format!("virtionetd: chain N3 tx n={n} t_us={t_us}")),
                    Hop::Rx(n) => emit(&format!("virtionetd: chain N4 rx n={n} t_us={t_us}")),
                });
            }
            state.watch_attach();
            if park {
                AfterDrain::Park
            } else {
                AfterDrain::Again
            }
        }
        Err(fault) => {
            state.fault(fault);
            AfterDrain::Park
        }
    }
}

pub fn service_main_loop() -> Result<()> {
    let mut state = State {
        card: None,
        irq: 0,
        irq_pending: false,
        stack: None,
        attach: Attach::Waiting,
        unknown: 0,
        hops: Hops::default(),
    };
    match device::bind() {
        Ok(bound) => {
            emit(&format!("virtionetd: device up (queues=2x64 irq={})", bound.irq));
            state.irq = bound.irq;
            state.card = Some(bound.card);
            state.hops.open();
            // The device is at DRIVER_OK and this process serves from here on.
            let _ = nexus_service_entry::ready("virtionetd: ready");
            let attached = nexus_ipc::netdev::attach(
                slots::virtionetd::NETSTACKD.send,
                slots::virtionetd::REPLY,
                slots::virtionetd::RING_NOTIFY.send,
                &bound.object,
            );
            match attached {
                Ok(stack) => state.stack = Some(stack),
                Err(step) => emit(&format!("virtionetd: FAIL (step=attach at={step})")),
            }
        }
        Err(e) => match e.start {
            Some(start) => emit(&format!("virtionetd: FAIL (step={} {start:?})", e.step)),
            None => emit(&format!("virtionetd: FAIL (step={})", e.step)),
        },
    }
    ServiceLoop::new("virtionetd", slots::virtionetd::SERVER, on_request)
        .with_notifies([
            NotifySource { recv_slot: slots::virtionetd::IRQ_NOTIFY, on_frame: on_irq },
            NotifySource { recv_slot: slots::virtionetd::RING_NOTIFY.recv, on_frame: on_ring },
        ])
        .on_drained(drained)
        .run(&mut state)
}
