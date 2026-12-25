// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): bind the card, announce readiness, hand the device ring
//! to the stack, then the net drivers' ONE loop (`nexus_ipc::netdev::serve` around
//! `netring::shell`) over the request endpoint, the interrupt and the ring's doorbell. No deadline
//! source, no timer: the driver runs when the device or the stack has something for it and parks
//! otherwise. This file is what is the card's own.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `virtionetd: ready`, `net: virtio-net up`; the pass: tests/device.rs

mod device;

use alloc::format;

use nexus_driverkit::netring::shell::{NetDriver, Passed, Wake};
use nexus_driverkit::netring::Drained;
use nexus_ipc::netdev::{attach, serve, Endpoints};
use nexus_service_topology::slots;

use crate::device::Fault;
use device::Card;

pub type Result<T> = core::result::Result<T, &'static str>;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

/// The card under its driver.
#[derive(Default)]
struct Nic {
    card: Option<Card>,
    irq: u32,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
}

impl NetDriver for Nic {
    type Fault = Fault;
    const NAME: &'static str = "virtionetd";
    const UP: &'static str = "net: virtio-net up";

    fn pass(
        &mut self,
        _now: u64,
        wake: Wake,
        complete: &mut dyn FnMut(Drained),
    ) -> Option<core::result::Result<Passed, Fault>> {
        let pass = match self.card.as_mut()?.pass(wake.irq) {
            Ok(pass) => pass,
            Err(fault) => return Some(Err(fault)),
        };
        if let Some(drained) = pass.irq {
            complete(drained);
        }
        Some(Ok(Passed { notify: pass.notify, ..Passed::default() }))
    }

    fn sleep_arm(&mut self) -> core::result::Result<bool, Fault> {
        self.card.as_mut().map_or(Ok(true), Card::sleep_arm)
    }

    fn irq(&self) -> u32 {
        self.irq
    }

    fn stack(&self) -> Option<u32> {
        self.stack
    }

    fn stack_state(&self) -> Option<u32> {
        self.card.as_ref().map(Card::stack_state)
    }

    fn counts(&self) -> (u64, u64) {
        let s = self.card.as_ref().map(Card::stats).unwrap_or_default();
        (s.tx, s.rx)
    }

    fn running(&self) -> bool {
        self.card.as_ref().is_some_and(Card::running)
    }

    fn say_stats(&self, bad: u64) {
        let s = self.card.as_ref().map(Card::stats).unwrap_or_default();
        emit(&format!(
            "virtionetd: stats (rx={} tx={} drop_nobuf={} bad={})",
            s.rx,
            s.tx,
            s.drop_nobuf,
            s.bad.saturating_add(bad)
        ));
    }

    fn say_fault(&self, fault: Fault) {
        match fault {
            Fault::Ring(e) => {
                emit(&format!("virtionetd: closed (the stack broke the ring: {e:?})"))
            }
            Fault::UsedIndex => emit("virtionetd: closed (the device broke a used ring)"),
        }
    }
}

pub fn service_main_loop() -> Result<()> {
    let mut nic = Nic::default();
    match device::bind() {
        Ok(bound) => {
            emit(&format!("virtionetd: device up (queues=2x64 irq={})", bound.irq));
            nic.irq = bound.irq;
            nic.card = Some(bound.card);
            // The device is at DRIVER_OK and this process serves from here on.
            let _ = nexus_service_entry::ready("virtionetd: ready");
            let attached = attach(
                slots::virtionetd::NETSTACKD.send,
                slots::virtionetd::REPLY,
                slots::virtionetd::RING_NOTIFY.send,
                &bound.object,
            );
            match attached {
                Ok(stack) => nic.stack = Some(stack),
                Err(step) => emit(&format!("virtionetd: FAIL (step=attach at={step})")),
            }
        }
        Err(e) => match e.start {
            Some(start) => emit(&format!("virtionetd: FAIL (step={} {start:?})", e.step)),
            None => emit(&format!("virtionetd: FAIL (step={})", e.step)),
        },
    }
    let at = Endpoints {
        server: slots::virtionetd::SERVER,
        irq: slots::virtionetd::IRQ_NOTIFY,
        ring: slots::virtionetd::RING_NOTIFY.recv,
        timer: None,
    };
    serve(at, nic)
}
