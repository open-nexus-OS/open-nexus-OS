// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The shared-ring transport (RFC-0135) over an SDIO card on the SDHCI core: the client's
//! sequences, the host side that carries them out, and the port that turns them into commands,
//! against the controller model. The shared object lies in pages that are not neighbours, and the
//! device's cache is not coherent.
//! OWNERS: @drivers
//! TEST_SCENARIOS: register and data operations; a short one beside its neighbours; the card's
//!   interrupt with its reads, during other work, in a slept wait; errors, a card that is gone

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sdio_board;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::sdio::client::{BusError, ClientSide, Event, Host as Peer};
use nexus_driverkit::sdio::host::{HostSide, Next};
use nexus_driverkit::sdio::ops::Status;
use nexus_driverkit::sdio::seq::Seq;
use nexus_driverkit::sdio::{object_bytes, Facts as BusFacts, BUS_UP};
use nexus_driverkit::shared_ring::HostMem;
use nexus_driverkit::DmaMemory;
use sdio_board::up;
use storage_sdhci::sdio::port::{Area, Port};
use storage_sdhci::sdio::Speed;
use storage_sdhci_model::mem::{HasDram, ModelCache, ModelMem};
use storage_sdhci_model::{buffer, Event as Did, Later, Machine, ModelBus, Shared, SimPlatform};

const DATA: usize = 256 * 1024;

/// The shared object: the client sees it as shared memory, the controller through DRAM. Copying
/// between the two at `clean` and `flush` is what a cache that is not coherent comes to.
struct Object {
    m: Shared,
    mem: Arc<HostMem>,
    /// The bus addresses, and the DRAM behind them.
    pages: ModelMem,
}

impl Object {
    /// The object scattered over pages that are not neighbours.
    fn new(m: &Shared, len: usize) -> Self {
        let pages = ModelMem::new(m, len, 0x5000_0000, len.div_ceil(4096), 1);
        Self { m: m.clone(), mem: Arc::new(HostMem::new(len)), pages }
    }

    fn each(&self, range: Range<usize>, mut f: impl FnMut(&mut Machine, usize, u64)) {
        for line in (range.start & !63..range.end.next_multiple_of(64)).step_by(64) {
            let bus = self.runs()[line / 4096].bus + (line % 4096) as u64;
            f(&mut self.m.borrow_mut(), line, bus);
        }
    }
}

impl Area for Object {
    fn runs(&self) -> &[DmaRun] {
        self.pages.runs()
    }
    fn clean(&self, range: Range<usize>) {
        self.each(range, |m, at, bus| {
            let mut line = [0u8; 64];
            self.mem.read(at, &mut line);
            m.dram().write(bus, &line).unwrap();
        });
    }
    fn flush(&self, range: Range<usize>) {
        self.each(range, |m, at, bus| {
            let mut line = [0u8; 64];
            m.dram().read(bus, &mut line).unwrap();
            self.mem.write(at, &line);
        });
    }
}

type ModelPort = Port<ModelBus, SimPlatform, Object, ModelMem, ModelCache<Machine>>;

/// The service's loop, run whenever the client sleeps.
struct Service {
    m: Shared,
    host: HostSide<Arc<HostMem>>,
    port: ModelPort,
    irqs: Rc<RefCell<u32>>,
}

impl Peer for Service {
    fn notify(&mut self) {}
    fn sleep(&mut self) -> Result<(), BusError> {
        for _ in 0..10_000 {
            if self.port.take_card_irq() {
                *self.irqs.borrow_mut() += 1;
                self.host.on_card_irq();
            }
            let pass = self.host.pass(&mut self.port).unwrap();
            if pass.notify {
                return Ok(());
            }
            match pass.next {
                Next::At(ns) => self.m.borrow_mut().now = ns.div_ceil(1000),
                Next::Again => {}
                Next::Sleep => self.m.borrow_mut().now += 1,
            }
        }
        Err(BusError::Gone)
    }
}

fn service() -> (Shared, ClientSide<Arc<HostMem>>, Service) {
    let (m, card) = up(Speed::Sdr50);
    let object = Object::new(&m, object_bytes(DATA).unwrap());
    let facts = BusFacts {
        func: 1,
        block_bytes: 512,
        max_xfer: card.max_transfer(),
        vendor: card.facts().vendor,
        device: card.facts().device,
        epoch: 1,
    };
    let mem = object.mem.clone();
    let host = HostSide::create(mem.clone(), facts, DATA).unwrap();
    host.set_bus(BUS_UP);
    let table = buffer(&m, ModelMem::new(&m, 4096, 0x4000_0000, 1, 0));
    let port = Port::new(card, 1, object, table).map_err(|_| ()).unwrap();
    let client = ClientSide::attach(mem).unwrap();
    let service = Service { m: m.clone(), host, port, irqs: Rc::default() };
    (m, client, service)
}

/// The client sleeps until something comes for it.
fn park(client: &mut ClientSide<Arc<HostMem>>, service: &mut Service) -> Result<(), BusError> {
    if client.sleep_arm()? {
        service.sleep()?;
    }
    client.sleep_disarm();
    Ok(())
}

fn seq(fill: impl FnOnce(&mut Seq)) -> Seq {
    let mut seq = Seq::new();
    fill(&mut seq);
    seq
}

#[test]
fn a_client_reads_writes_and_waits_over_the_controller() {
    let (_, mut client, mut service) = service();
    let mut s = Seq::new();
    s.wr32(0x100, 0x0102_0304);
    s.masked8(0x101, 0xFF, 0x7F);
    let whole = s.rd32(0x100);
    s.put8(0x10, 9);
    let byte = s.get8(0x10);
    s.until(0x100, 1, 0xFF, 4, 3, 100);
    let s = client.run(s, &mut service).unwrap();
    assert_eq!((s.value(whole), s.value(byte)), (0x0102_7F04, 9));
}

#[test]
fn bulk_data_crosses_the_scattered_object_without_a_copy() {
    let (m, mut client, mut service) = service();
    let frame: Vec<u8> = (0..128 * 512u32).map(|i| (i % 251) as u8).collect();
    // It begins inside a page, so its first and last descriptors are short.
    assert!(client.data_write(1024, &frame));
    let before = m.borrow().log.len();
    let len = frame.len() as u32;
    let sent = seq(|s| {
        s.wr_data(0x1_0000, true, 1024, len);
        s.rd_data(0x1_0000, true, 128 * 1024, len);
    });
    client.run(sent, &mut service).unwrap();
    let mut back = vec![0u8; frame.len()];
    assert!(client.data_read(128 * 1024, &mut back));
    assert_eq!(back, frame);
    // 64 KiB each way: one command each.
    let cmds = m.borrow().log[before..].iter().filter(|e| matches!(e, Did::Cmd(53, _))).count();
    assert_eq!(cmds, 2);
}

#[test]
fn a_short_data_operation_leaves_its_neighbours_alone() {
    let (m, mut client, mut service) = service();
    m.borrow_mut().io.as_mut().unwrap().regs.extend((0..28).map(|i| (0x1110 + i, i as u8)));
    assert!(client.data_write(0, &[0xEE; 192]));
    client
        .run(
            seq(|s| {
                let _ = s.rd_data(0x1110, false, 64, 28);
            }),
            &mut service,
        )
        .unwrap();
    let mut got = [0u8; 192];
    assert!(client.data_read(0, &mut got));
    assert_eq!(got[64..92], core::array::from_fn::<u8, 28, _>(|i| i as u8));
    assert!(got[..64].iter().chain(&got[128..]).all(|b| *b == 0xEE));
}

#[test]
fn the_cards_interrupt_comes_with_its_reads_and_only_once() {
    let (m, mut client, mut service) = service();
    m.borrow_mut().io.as_mut().unwrap().regs.insert(0x118, 0x42);
    let mut held = None;
    let arm = seq(|s| s.on_irq(|h| held = Some(h.rd32(0x118))));
    client.run(arm, &mut service).unwrap();
    m.borrow_mut().io.as_mut().unwrap().irq = true;
    park(&mut client, &mut service).unwrap();
    let Some(Event::Irq(got)) = client.next_event().unwrap() else { panic!() };
    assert_eq!(got.value(held.unwrap()), Some(0x42));
    // The level still stands; masked, it wakes nobody.
    assert_eq!(park(&mut client, &mut service), Err(BusError::Gone));
    assert_eq!(*service.irqs.borrow(), 1);
}

/// The card asks while a transfer runs: the engine masks the line, or the level would end each of
/// its sleeps, and the service hears of it afterwards.
#[test]
fn an_interrupt_during_other_work_is_not_lost() {
    let (m, mut client, mut service) = service();
    client
        .run(
            seq(|s| {
                s.on_irq(|h| {
                    let _ = h.rd32(0x118);
                })
            }),
            &mut service,
        )
        .unwrap();
    m.borrow_mut().io.as_mut().unwrap().irq = true;
    let work = seq(|s| (0..50).for_each(|i| s.wr32(4 * i, i)));
    client.run(work, &mut service).unwrap();
    if client.next_event().unwrap().is_none() {
        park(&mut client, &mut service).unwrap();
        assert!(matches!(client.next_event().unwrap(), Some(Event::Irq(_))));
    }
    assert_eq!(*service.irqs.borrow(), 1);
}

/// It asks while the engine sleeps on a transfer: masking it leaves the bits the engine sleeps on,
/// or the transfer would be seen at its deadline only.
#[test]
fn a_card_interrupt_in_a_slept_wait_does_not_cost_the_deadline() {
    let (m, mut client, mut service) = service();
    let arm = seq(|s| {
        s.on_irq(|held| held.rd32(0x118));
    });
    client.run(arm, &mut service).unwrap();
    let began = m.borrow().now;
    m.borrow_mut().faults.late_us = Some(300);
    m.borrow_mut().later.push((began + 100, Later::CardIrq));
    let work = seq(|s| {
        s.rd_data(0x800, false, 0, 1024);
    });
    client.run(work, &mut service).unwrap();
    let took = m.borrow().now - began;
    assert!((300..1_000).contains(&took), "{took} us for a transfer of 300");
    if client.next_event().unwrap().is_none() {
        park(&mut client, &mut service).unwrap();
        assert!(matches!(client.next_event().unwrap(), Some(Event::Irq(_))));
    }
    assert_eq!(service.port.card().host().looks().slept, 1);
}

#[test]
fn a_failed_access_says_what_the_card_said() {
    let (m, mut client, mut service) = service();
    m.borrow_mut().io.as_mut().unwrap().flags = 0x0800;
    let failed = client
        .run(
            seq(|s| {
                let _ = s.get8(0x10);
            }),
            &mut service,
        )
        .unwrap_err();
    let BusError::Failed { op, done } = failed else { panic!("{failed:?}") };
    assert_eq!((op.addr, done.status, done.aux), (0x10, Status::Card, 0x18));
    assert!(!service.port.lost());
}

#[test]
fn a_card_that_is_gone_is_noticed() {
    let (m, mut client, mut service) = service();
    m.borrow_mut().faults.silent = Some(53);
    for _ in 0..8 {
        assert!(!service.port.lost());
        assert!(client
            .run(
                seq(|s| {
                    let _ = s.rd32(0);
                }),
                &mut service
            )
            .is_err());
    }
    assert!(service.port.lost());
}
