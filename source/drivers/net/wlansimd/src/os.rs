// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): makes the ring's memory, hands it to the stack, then every WiFi
//! driver's one loop (`wlan_driver::os::serve`). The modelled chip has no line: its endpoint is
//! declared and never bound, the deadline alone drives the air. With the radio off there is none.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `wlansimd: ready`, `net: simulated radio up`; the pass: tests/card.rs

use alloc::format;
use alloc::sync::Arc;

use nexus_abi::MappedMem;
use nexus_driverkit::netring::shell::{NetDriver, Passed, Wake};
use nexus_driverkit::netring::{object_bytes, Drained};
use nexus_driverkit::shared_ring::RingError;
use nexus_ipc::netdev::attach;
use nexus_service_topology::slots::wlansimd as slots;
use wlan_driver::desk::Desk;
use wlan_driver::os::{serve, Endpoints, Radio};
use wlan_driver::port::BUFFERS;

use crate::card::Card;

pub type Result<T> = core::result::Result<T, &'static str>;

const NAME: &str = "wlansimd";

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

struct Nic {
    card: Card<Arc<MappedMem>>,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
}

impl NetDriver for Nic {
    type Fault = RingError;
    const NAME: &'static str = NAME;
    const UP: &'static str = "net: simulated radio up";

    fn pass(
        &mut self,
        now: u64,
        _wake: Wake,
        _complete: &mut dyn FnMut(Drained),
    ) -> Option<core::result::Result<Passed, RingError>> {
        let passed = self.card.pass(now);
        for what in self.card.broken() {
            emit(&format!("wlansimd: FAIL (step=air why={what})"));
        }
        for what in self.card.said() {
            emit(&format!("wlansimd: {what}"));
        }
        Some(passed)
    }

    fn sleep_arm(&mut self) -> core::result::Result<bool, RingError> {
        self.card.sleep_arm()
    }

    fn next_deadline(&self) -> Option<u64> {
        self.card.next_deadline()
    }

    fn irq(&self) -> u32 {
        0
    }

    fn stack(&self) -> Option<u32> {
        self.stack
    }

    fn stack_state(&self) -> Option<u32> {
        Some(self.card.stack_state())
    }

    fn counts(&self) -> (u64, u64) {
        let stats = self.card.stats();
        (stats.resolved(), stats.rx)
    }

    fn running(&self) -> bool {
        self.card.running()
    }

    fn say_stats(&self, bad: u64) {
        let s = self.card.stats();
        emit(&format!(
            "wlansimd: stats (rx={} tx={} unsent={} drop_nobuf={} bad={bad})",
            s.rx, s.tx, s.unsent, s.drop_nobuf
        ));
    }

    fn say_fault(&self, fault: RingError) {
        emit(&format!("wlansimd: closed (the stack broke the ring: {fault:?})"));
    }
}

impl Radio for Nic {
    fn desk(&mut self) -> &mut Desk {
        self.card.desk()
    }
}

/// The ring in memory of its own: no device reads it, so it is no DMA object.
fn memory() -> Result<Arc<MappedMem>> {
    let bytes = object_bytes(BUFFERS).ok_or("ring")?;
    let object = nexus_abi::vmo_create(bytes).map_err(|_| "ring-memory")?;
    MappedMem::map(object, bytes).map(Arc::new).map_err(|_| "ring-map")
}

pub fn service_main_loop() -> Result<()> {
    let now = nexus_abi::nsec().map_err(|_| "clock")?;
    let mem = memory()?;
    let card = Card::new(mem.clone(), NAME, now).map_err(|_| "ring")?;
    let _ = nexus_service_entry::ready("wlansimd: ready");
    let stack = attach(slots::NETSTACKD.send, slots::REPLY, slots::RING_NOTIFY.send, &mem);
    let stack = match stack {
        Ok(stack) => Some(stack),
        Err(step) => {
            emit(&format!("wlansimd: FAIL (step=attach at={step})"));
            None
        }
    };
    let at = Endpoints {
        server: slots::SERVER,
        own_request: slots::OWN_REQUEST,
        stack: slots::NETSTACKD.send,
        chip: slots::IRQ_NOTIFY,
        ring: slots::RING_NOTIFY.recv,
        watch: slots::WATCH,
        reply: slots::REPLY,
        timer: slots::TIMER,
        settingsd: slots::SETTINGSD.send,
        keystored: slots::KEYSTORED.send,
        rngd: slots::RNGD.send,
    };
    serve(at, Nic { card, stack })
}
