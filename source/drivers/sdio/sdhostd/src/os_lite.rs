// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): the granted window and the hosts the tree puts in it, socd
//! bringing each node up (for the function's host that includes the card's supply and its reset
//! line), the resets, the ONE claim, the memory made for the page, the card — then one loop: the
//! request endpoint, the client's doorbell, the controller's line, and one deadline (`Device`: a
//! gap an operation of the client asked for). It sleeps on all of them at once and polls nothing;
//! an access that ends within microseconds is looked for that long before the line is slept on
//! (`storage_sdhci::sdio::SPIN_US`).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board `sdhostd: ready (…)`

use alloc::format;
use alloc::sync::Arc;
use core::ops::Range;

use nexus_abi::{CapQuery, DmaCoherence, DmaRun, DmaVmo, MappedMem, MmioWindow, Tenure};
use nexus_driverkit::{DmaBuffer, MmioAt, Zicbom, CRASH_EXIT};
use nexus_fdt::{Fdt, Node};
use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::{exchange, IpcError};
use nexus_service_topology::slots;
use nexus_service_topology::ServiceId;
use nexus_wire::soc;
use storage_sdhci::os::OsPlatform;
use storage_sdhci::sdio::port::Area;
use storage_sdhci::{Host, HostConfig, Layer};

use crate::page::{claimed, NotClaimed};
use crate::server::{Asked, Carried, Machine, Server};
use crate::tree;

pub type Result<T> = core::result::Result<T, &'static str>;

/// The capability kind of a device window (`CapQuery::kind_tag`).
const KIND_DEVICE_MMIO: u32 = 2;
/// The descriptor table: one page, one run.
const TABLE_BYTES: usize = 4096;
/// The name of the controller's base clock in its node.
const BASE_CLOCK: &str = "io";
/// socd was not reached, in the code of a failure line.
const NO_ANSWER: u8 = 255;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

fn failed(step: &'static str) -> &'static str {
    emit(&format!("sdhostd: FAIL (step={step})"));
    step
}

/// Requests to socd carry their number, so that a late answer is never taken for the next one's.
struct Glue {
    nonce: u32,
}

impl Glue {
    fn next(&mut self) -> u32 {
        self.nonce = self.nonce.wrapping_add(1);
        self.nonce
    }

    /// socd's `BRING_UP` of the node at `path`; done or not needed both pass.
    fn bring_up(&mut self, path: &str) -> core::result::Result<(), u8> {
        let nonce = self.next();
        match nexus_ipc::socd::bring_up(
            slots::sdhostd::SOCD.send,
            slots::sdhostd::REPLY,
            path,
            nonce,
        ) {
            Ok(r) if matches!(r.status, soc::STATUS_OK | soc::STATUS_NOT_NEEDED) => Ok(()),
            Ok(r) => Err(r.status),
            Err(_) => Err(NO_ANSWER),
        }
    }

    fn base_clock(&mut self, path: &str) -> Option<u32> {
        let nonce = self.next();
        let (send, reply) = (slots::sdhostd::SOCD.send, slots::sdhostd::REPLY);
        match nexus_ipc::socd::clock_rate(send, reply, path, BASE_CLOCK, nonce) {
            Ok((soc::STATUS_OK, hz)) => u32::try_from(hz).ok(),
            _ => None,
        }
    }
}

/// The client's notify endpoint, closed with the value.
struct ClientNotify(u32);

impl Drop for ClientNotify {
    fn drop(&mut self) {
        let _ = nexus_abi::cap_close(self.0);
    }
}

/// The shared object as the controller sees it.
struct ObjectArea {
    mem: Arc<MappedMem>,
    /// The cache block, when the controller does not snoop.
    block: Option<usize>,
}

impl Area for ObjectArea {
    fn runs(&self) -> &[DmaRun] {
        self.mem.runs()
    }
    fn clean(&self, range: Range<usize>) {
        if let Some(block) = self.block {
            self.mem.clean(range.start, range.len(), block);
        }
    }
    fn flush(&self, range: Range<usize>) {
        if let Some(block) = self.block {
            self.mem.flush(range.start, range.len(), block);
        }
    }
}

/// The kernel and socd, as the service uses them.
struct Os<'t> {
    tenure: Tenure,
    block: Option<usize>,
    glue: Glue,
    /// The function's host: its bring-up is also the card's power-on.
    node: Node<'t>,
}

impl Machine for Os<'_> {
    type Bus = MmioAt;
    type Platform = OsPlatform;
    type Table = DmaVmo;
    type Cache = Zicbom;
    type Object = Arc<MappedMem>;
    type Area = ObjectArea;
    type Peer = ClientNotify;

    fn power_cycle(&mut self) -> core::result::Result<(), u8> {
        let mut buf = [0u8; 96];
        let path = self.node.path_into(&mut buf).ok_or(NO_ANSWER)?;
        self.glue.bring_up(path)
    }

    fn object(&mut self, bytes: usize) -> Option<(Arc<MappedMem>, ObjectArea)> {
        let object = DmaVmo::anonymous(&self.tenure, bytes).ok()?;
        let mem = Arc::new(MappedMem::of_dma(object));
        Some((mem.clone(), ObjectArea { mem, block: self.block }))
    }

    fn answer(
        &mut self,
        to: &ClientNotify,
        frame: &[u8],
        with: Carried<'_, Arc<MappedMem>>,
    ) -> bool {
        let held = match with {
            Carried::Nothing => return exchange::send_nonblocking(to.0, frame).is_ok(),
            Carried::Object(object) => object.handle(),
            Carried::Doorbell => slots::sdhostd::REQ_NOTIFY.send,
        };
        let Ok(clone) = nexus_abi::cap_clone(held) else {
            return false;
        };
        let sent = exchange::send_with_cap_nonblocking(to.0, frame, clone).is_ok();
        if !sent {
            let _ = nexus_abi::cap_close(clone);
        }
        sent
    }

    fn notify(&mut self, to: &ClientNotify) -> bool {
        // A full queue already holds a wake; only an endpoint nobody receives on ends the session.
        !matches!(exchange::send_nonblocking(to.0, &[]), Err(IpcError::Disconnected))
    }

    fn line(&mut self, line: &str) {
        emit(line);
    }
}

type Service<'t> = Server<Os<'t>>;

fn on_request(state: &mut Service<'_>, request: &Request<'_>, responder: &mut Responder<'_>) {
    // The kernel handed the moved capability to this process: it is the client's notify endpoint.
    let peer = responder.take_cap().map(|cap| ClientNotify(cap.slot()));
    if state.request(request.frame, request.sender_service_id, peer) == Asked::Crash {
        nexus_abi::exit(CRASH_EXIT);
    }
}

fn no_claim(why: NotClaimed) -> &'static str {
    let (step, host) = match why {
        NotClaimed::NoHost => ("no-host", 0),
        NotClaimed::Reset { host, .. } => ("reset", host),
        NotClaimed::Refused => ("claim", 0),
    };
    emit(&format!("sdhostd: FAIL (step={step} host={host} why={why:?})"));
    step
}

fn start<'t>(fdt: &Fdt<'t>) -> Result<(Service<'t>, usize)> {
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(slots::sdhostd::MMIO, &mut info).is_err()
        || info.kind_tag != KIND_DEVICE_MMIO
    {
        return Err(failed("window"));
    }
    let hosts = tree::hosts(fdt, info.base, info.len).map_err(failed)?;
    let len = usize::try_from(info.len).map_err(|_| failed("window"))?;
    let window = MmioWindow::map(slots::sdhostd::MMIO, 0, len).map_err(|_| failed("map"))?;

    // Clocks and resets of every host first: a host without its clock does not answer.
    let mut glue = Glue { nonce: 0 };
    let mut buf = [0u8; 96];
    for host in hosts.iter() {
        let path = host.node.path_into(&mut buf).ok_or_else(|| failed("path"))?;
        if let Err(code) = glue.bring_up(path) {
            emit(&format!("sdhostd: FAIL (step=glue at=0x{:x} cc={code})", host.offset));
            return Err("glue");
        }
    }
    let path = hosts.function.node.path_into(&mut buf).ok_or_else(|| failed("path"))?;
    let base_clock_hz = glue.base_clock(path);
    if base_clock_hz.is_none() && hosts.layer != Layer::Standard {
        // Only the standard registers name a rate that can be believed.
        return Err(failed("clock"));
    }

    let (irq, watchdog) = (slots::sdhostd::IRQ_NOTIFY, slots::sdhostd::WATCHDOG);
    let mut platform = OsPlatform::bind(info.irq, irq, watchdog).map_err(|_| failed("platform"))?;
    let coherence =
        nexus_abi::device_dma_coherence(slots::sdhostd::MMIO).map_err(|_| failed("coherence"))?;
    let block = match coherence {
        DmaCoherence::Coherent => None,
        DmaCoherence::Maintained { block } => Some(block),
        DmaCoherence::Unmaintainable => return Err(failed("coherence")),
    };

    let at = |offset| MmioAt::new(window, offset);
    let tenure = claimed(hosts.iter().map(|h| at(h.offset)), &mut platform, |quiet| {
        Tenure::claim(slots::sdhostd::MMIO, quiet).ok()
    })
    .map_err(no_claim)?;
    let table = DmaVmo::contiguous(&tenure, TABLE_BYTES).map_err(|_| failed("table"))?;
    let table = DmaBuffer::new(table, coherence, Zicbom).map_err(|_| failed("table"))?;

    let config = HostConfig {
        base_clock_hz,
        bus_width: hosts.bus_width,
        hs400es: false,
        layer: hosts.layer,
    };
    let host = Host::new(at(hosts.function.offset), platform, config).map_err(|error| {
        emit(&format!("sdhostd: FAIL (step=host error={error:?})"));
        "host"
    })?;
    let machine = Os { tenure, block, glue, node: hosts.function.node };
    // The one service whose device is behind this page's bus, by the topology's own list.
    let client = nexus_abi::service_id_from_name(ServiceId::Wifid.name().as_bytes());
    // Unlike in any earlier life: the clock only goes on.
    let epoch = (nexus_abi::nsec().unwrap_or(0) >> 20) as u32;
    let service = Server::new(machine, host, hosts.ceiling, table, client, epoch);
    Ok((service, hosts.iter().count()))
}

pub fn service_main_loop() -> Result<()> {
    let dtb = nexus_abi::device_tree::map_read_only(slots::sdhostd::DEVICE_TREE)
        .ok_or_else(|| failed("tree"))?;
    let fdt = Fdt::new(dtb).map_err(|_| failed("tree"))?;
    let (mut service, hosts) = start(&fdt)?;
    let (gone, n) = service.bus_gone();
    // A client of an earlier life holds an object nobody serves; one that starts now takes the
    // epoch for its own. Its queue is empty or it is not reading: neither is waited for.
    let _ = exchange::send_nonblocking(slots::sdhostd::WIFID.send, &gone[..n]);
    let ready = format!("sdhostd: ready (hosts={hosts} {})", service.found());
    let _ = nexus_service_entry::ready(&ready);
    ServiceLoop::new("sdhostd", slots::sdhostd::SERVER, on_request)
        .with_notifies([
            NotifySource {
                recv_slot: slots::sdhostd::IRQ_NOTIFY,
                on_frame: |s: &mut Service<'_>, _, _| s.on_irq(),
            },
            NotifySource {
                recv_slot: slots::sdhostd::REQ_NOTIFY.recv,
                on_frame: |s: &mut Service<'_>, _, _| s.on_doorbell(),
            },
        ])
        .with_deadlines(
            slots::sdhostd::TIMER,
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: |s: &Service<'_>| s.next_deadline(),
                // The pass that follows every wake finds the operation due.
                run: |_, _| {},
            }],
        )
        .on_drained(
            |s: &mut Service<'_>, _| {
                if s.drained() {
                    AfterDrain::Park
                } else {
                    AfterDrain::Again
                }
            },
        )
        .run(&mut service)
}
