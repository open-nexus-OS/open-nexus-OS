// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): the function opened at the SD host service, the chip started,
//! then one loop over the request endpoint, the host's doorbell and one deadline (`Device`: the time
//! a command of the firmware may take). It sleeps on all of them at once and polls nothing. While
//! the chip starts it sleeps on the doorbell alone: requests wait the second that takes.
//!
//! The doorbell's SEND half goes to the host service with the open. Its end is the end of that
//! service, and of this process.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board `wifid: ready (`

use alloc::format;
use alloc::sync::Arc;

use nexus_abi::{CapQuery, MappedMem};
use nexus_driverkit::netring::control as net;
use nexus_driverkit::sdio::client::{BusError, ClientSide, Host};
use nexus_driverkit::sdio::control::{parse_answer, Frame, Status, ANSWER_LEN, OP_OPEN, OP_WAKE};
use nexus_driverkit::sdio::{object_bytes, MAX_DATA};
use nexus_driverkit::CRASH_EXIT;
use nexus_ipc::exchange;
use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::ReplyCap;
use nexus_service_topology::slots;
use nexus_service_topology::ServiceId;

use crate::control::{asked, Asked};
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

type Chip = Driver<Arc<MappedMem>, Os>;

/// The driver, and who asked for its counters before the chip answered.
struct Service {
    chip: Chip,
    asker: Option<ReplyCap>,
}

impl Service {
    /// The pass behind every wake.
    fn pass(&mut self) -> AfterDrain {
        let idle = self.chip.pass().unwrap_or_else(|why| stop(why));
        if self.chip.is_ready() {
            if let Some(asker) = self.asker.take() {
                let _ = asker.reply_and_close(&net::answer(net::OP_STATS, net::STATUS_OK));
            }
        }
        if idle {
            AfterDrain::Park
        } else {
            AfterDrain::Again
        }
    }

    fn say_stats(&self) {
        let s = self.chip.stats();
        emit(&format!(
            "wifid: stats (ready={} irqs={} reads={} bytes={} events={} unknown={} others={} bad={} frames={} unreported={})",
            u8::from(self.chip.is_ready()),
            s.irqs,
            s.reads,
            s.bytes,
            s.events,
            s.unknown,
            s.others,
            s.bad,
            s.frames,
            s.unreported
        ));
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

fn on_request(service: &mut Service, request: &Request<'_>, responder: &mut Responder<'_>) {
    let host = nexus_abi::service_id_from_name(ServiceId::Sdhostd.name().as_bytes());
    match asked(request.frame, request.sender_service_id, host, service.chip.epoch()) {
        Asked::Nothing => {}
        Asked::Stats => {
            service.say_stats();
            if let Some(earlier) = core::mem::replace(&mut service.asker, responder.take_cap()) {
                earlier.close();
            }
        }
        Asked::HostReturned => stop(Stop::BusGone),
        Asked::Crash => {
            let (running, rx) = (u8::from(service.chip.is_ready()), service.chip.stats().events);
            emit(&format!("wifid: selftest crash requested (running={running} rx={rx})"));
            nexus_abi::exit(CRASH_EXIT);
        }
    }
}

pub fn service_main_loop() -> Result<()> {
    let began = now_ns();
    let (client, process) = open()?;
    let chip = Chip::start(client, process, began).unwrap_or_else(|why| stop(why));
    let mut service = Service { chip, asker: None };
    ServiceLoop::new("wifid", slots::wifid::SERVER, on_request)
        .with_notifies([NotifySource {
            recv_slot: slots::wifid::BUS_NOTIFY.recv,
            // The pass that follows every wake takes what came.
            on_frame: |_: &mut Service, _, _| {},
        }])
        .with_deadlines(
            slots::wifid::TIMER,
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: |service: &Service| service.chip.next_deadline(),
                // Judged by that pass too, behind the answer that may have come.
                run: |_, _| {},
            }],
        )
        .on_notify_closed(|_, _| stop(Stop::BusGone))
        .on_drained(|service: &mut Service, _| service.pass())
        .run(&mut service)
}
