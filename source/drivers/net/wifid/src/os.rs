// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): the function opened at the SD host service, the chip started,
//! its ring handed to the stack, then every WiFi driver's one loop (`wlan_driver::os::serve`). What
//! wakes it for the chip is the host's doorbell. While the chip starts it sleeps on that alone:
//! requests wait the half second that takes.
//!
//! The doorbell's SEND half goes to the host service with the open. Its end is the end of that
//! service, and of this process.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board `wifid: ready (`

use alloc::format;
use alloc::sync::Arc;

use nexus_abi::{CapQuery, MappedMem};
use nexus_driverkit::netring::shell::{NetDriver, Passed, Wake};
use nexus_driverkit::netring::{self, Drained};
use nexus_driverkit::sdio::client::{BusError, ClientSide, Host};
use nexus_driverkit::sdio::control::{parse_answer, Frame, Status, ANSWER_LEN, OP_OPEN, OP_WAKE};
use nexus_driverkit::sdio::{object_bytes, MAX_DATA};
use nexus_ipc::exchange;
use nexus_ipc::netdev::attach;
use nexus_service_topology::slots;
use nexus_service_topology::ServiceId;
use wlan_driver::desk::Desk;
use wlan_driver::os::{serve, Endpoints, Radio};
use wlan_driver::port::BUFFERS;

use crate::control::host_returned;
use crate::driver::{Driver, Process, Stop};

pub type Result<T> = core::result::Result<T, &'static str>;

/// The chip's one I/O function and its block, 512 bytes.
const FUNCTION: Frame = Frame::Open { func: 1, block_log2: 9 };
/// The process ends for its supervisor to start the next one.
const STOPPED_EXIT: i32 = 1;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

fn failed(step: &'static str) -> &'static str {
    emit(&format!("wifid: FAIL (step={step})"));
    step
}

fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

fn to_host(frame: Frame) -> bool {
    let (bytes, len) = frame.encode();
    exchange::send_request(slots::wifid::SDHOSTD.send, &bytes[..len]).is_ok()
}

/// The endpoints.
struct Os {
    /// The SEND half of the host's doorbell.
    doorbell: u32,
}

impl Host for Os {
    fn notify(&mut self) {
        // A full queue already holds a wake; the host's death ends the next sleep.
        let _ = exchange::send_nonblocking(self.doorbell, &[]);
    }

    fn sleep(&mut self) -> core::result::Result<(), BusError> {
        let mut frame = [0u8; ANSWER_LEN];
        match exchange::recv_reply(slots::wifid::BUS_NOTIFY.recv, &mut frame) {
            Ok(_) => Ok(()),
            Err(_) => Err(BusError::Gone),
        }
    }
}

impl Process for Os {
    fn now_ns(&self) -> u64 {
        now_ns()
    }

    fn line(&mut self, line: &str) {
        emit(line);
    }

    fn ready(&mut self, line: &str) {
        let _ = nexus_service_entry::ready(line);
        // What the start cost on the bus, in the host's own line.
        let _ = to_host(Frame::Stats);
    }
}

/// The chip, and the stack it is handed to.
struct Nic {
    chip: Driver<Arc<MappedMem>, Os>,
    /// The SEND half of the stack's `DEVICE_NOTIFY`.
    stack: Option<u32>,
}

/// Every error ends the process: nothing here is a fault the loop could go on behind.
impl NetDriver for Nic {
    type Fault = core::convert::Infallible;
    const NAME: &'static str = "wifid";
    const UP: &'static str = "net: wifid up";

    fn pass(
        &mut self,
        _now: u64,
        _wake: Wake,
        _complete: &mut dyn FnMut(Drained),
    ) -> Option<core::result::Result<Passed, Self::Fault>> {
        Some(Ok(self.chip.pass().unwrap_or_else(|why| stop(why))))
    }

    fn sleep_arm(&mut self) -> core::result::Result<bool, Self::Fault> {
        Ok(self.chip.sleep_arm().unwrap_or_else(|why| stop(why)))
    }

    fn next_deadline(&self) -> Option<u64> {
        self.chip.next_deadline()
    }

    /// The chip has no line of its own: its interrupt comes with the host's doorbell.
    fn irq(&self) -> u32 {
        0
    }

    fn stack(&self) -> Option<u32> {
        self.stack
    }

    fn stack_state(&self) -> Option<u32> {
        Some(self.chip.stack_state())
    }

    fn counts(&self) -> (u64, u64) {
        let port = self.chip.stats().port;
        (port.resolved(), port.rx)
    }

    fn running(&self) -> bool {
        self.chip.is_ready()
    }

    fn say_stats(&self, bad: u64) {
        let s = self.chip.stats();
        emit(&format!(
            "wifid: stats (ready={} irqs={} reads={} bytes={} events={} unknown={} others={} bad={} frames={} unreported={} bus_us={} bus_max_us={} foreign={bad})",
            u8::from(self.chip.is_ready()),
            s.irqs,
            s.reads,
            s.bytes,
            s.events,
            s.unknown,
            s.others,
            s.bad,
            s.frames,
            s.unreported,
            s.bus_ns / 1_000,
            s.bus_max_ns / 1_000
        ));
        emit(&format!(
            "wifid: packets (tx={} rx={} batches={} looks={} unsent={} drop_nobuf={} closed={} repeats={} late={} missing={} dropped={} refused={} lost={})",
            s.port.tx,
            s.port.rx,
            s.batches,
            s.looks,
            s.port.unsent,
            s.port.drop_nobuf,
            s.lost.closed,
            s.lost.repeats,
            s.lost.late,
            s.lost.missing,
            s.lost.dropped,
            s.lost.refused,
            s.lost.unsent
        ));
    }

    fn say_fault(&self, fault: Self::Fault) {
        match fault {}
    }
}

impl Radio for Nic {
    fn desk(&mut self) -> &mut Desk {
        self.chip.desk()
    }

    fn chip_gone(&mut self) {
        stop(Stop::BusGone);
    }

    fn chip_frame(&mut self, frame: &[u8], sender: u64) -> bool {
        let host = nexus_abi::service_id_from_name(ServiceId::Sdhostd.name().as_bytes());
        match host_returned(frame, sender, host, self.chip.epoch()) {
            Some(true) => stop(Stop::BusGone),
            Some(false) => true,
            None => false,
        }
    }

    fn answered(&self) -> bool {
        self.chip.is_ready()
    }
}

/// The host's answer to `op`: the capability it grants. A host that dies before it answers ends the
/// receive, and this process with it.
fn granted(op: u8) -> core::result::Result<u32, Option<Status>> {
    let mut answer = [0u8; ANSWER_LEN];
    let (len, cap) = exchange::recv_reply_with_cap(slots::wifid::BUS_NOTIFY.recv, &mut answer)
        .unwrap_or_else(|_| stop(Stop::BusGone));
    let status = answer.get(..len).and_then(|frame| parse_answer(frame, op).ok()).flatten();
    match (status, cap) {
        (Some(Status::Ok), Some(cap)) => Ok(cap),
        (status, cap) => {
            if let Some(cap) = cap {
                let _ = nexus_abi::cap_close(cap);
            }
            Err(status)
        }
    }
}

/// Opens the function: the shared object, then the host's doorbell.
fn open() -> Result<(ClientSide<Arc<MappedMem>>, Os)> {
    let refused = |step: &'static str| {
        move |status: Option<Status>| {
            emit(&format!("wifid: FAIL (step={step} status={status:?})"));
            step
        }
    };
    let (frame, len) = FUNCTION.encode();
    let (host, notify) = (slots::wifid::SDHOSTD.send, slots::wifid::BUS_NOTIFY.send);
    if exchange::send_with_cap(host, &frame[..len], notify).is_err() {
        // Back before the host service is: init starts this one again, after its own backoff.
        stop(Stop::BusGone);
    }
    let object = granted(OP_OPEN).map_err(refused("open"))?;
    let mut info = CapQuery::default();
    nexus_abi::cap_query(object, &mut info).map_err(|_| failed("object"))?;
    let bytes = usize::try_from(info.len)
        .ok()
        .filter(|len| object_bytes(MAX_DATA).is_some_and(|most| *len <= most))
        .ok_or_else(|| failed("object"))?;
    let mem = MappedMem::map(object, bytes).map_err(|_| failed("map"))?;
    let client = ClientSide::attach(Arc::new(mem)).map_err(|_| failed("attach"))?;
    if !to_host(Frame::Wake) {
        stop(Stop::BusGone);
    }
    let doorbell = granted(OP_WAKE).map_err(refused("wake"))?;
    Ok((client, Os { doorbell }))
}

/// The driver's end: one line, then the process's.
fn stop(why: Stop) -> ! {
    match why {
        Stop::BusGone => emit("wifid: ends (the bus is gone)"),
        why => emit(&format!("wifid: FAIL (step=chip why={why:?})")),
    }
    nexus_abi::exit(STOPPED_EXIT)
}

/// The stack's ring in memory of its own: no device reads it, so it is no DMA object.
fn ring() -> Result<Arc<MappedMem>> {
    let bytes = netring::object_bytes(BUFFERS).ok_or_else(|| failed("ring"))?;
    let object = nexus_abi::vmo_create(bytes).map_err(|_| failed("ring-memory"))?;
    MappedMem::map(object, bytes).map(Arc::new).map_err(|_| failed("ring-map"))
}

pub fn service_main_loop() -> Result<()> {
    let began = now_ns();
    let (client, process) = open()?;
    let ring = ring()?;
    let chip = Driver::start(client, process, ring.clone(), began);
    let chip = chip.unwrap_or_else(|why| stop(why));
    let slots = Endpoints {
        server: slots::wifid::SERVER,
        own_request: slots::wifid::OWN_REQUEST,
        stack: slots::wifid::NETSTACKD.send,
        chip: slots::wifid::BUS_NOTIFY.recv,
        ring: slots::wifid::RING_NOTIFY.recv,
        watch: slots::wifid::WATCH,
        reply: slots::wifid::REPLY,
        timer: slots::wifid::TIMER,
        settingsd: slots::wifid::SETTINGSD.send,
        keystored: slots::wifid::KEYSTORED.send,
        rngd: slots::wifid::RNGD.send,
    };
    let stack = match attach(slots.stack, slots.reply, slots::wifid::RING_NOTIFY.send, &ring) {
        Ok(stack) => Some(stack),
        Err(step) => {
            emit(&format!("wifid: FAIL (step=attach at={step})"));
            None
        }
    };
    serve(slots, Nic { chip, stack })
}
