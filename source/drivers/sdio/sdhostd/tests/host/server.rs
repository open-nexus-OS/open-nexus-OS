// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The service over the controller model: the made-up card behind it, the transport's own client
//! in front of it, and what it says to whom.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::sdio::client::{BusError, ClientSide, Host as Peer};
use nexus_driverkit::sdio::control::{answer, Frame, Status, OP_OPEN, OP_STATS, OP_WAKE};
use nexus_driverkit::sdio::seq::Seq;
use nexus_driverkit::sdio::BUS_UP;
use nexus_driverkit::shared_ring::HostMem;
use nexus_driverkit::DmaMemory;
use sdhostd::server::{Asked, Carried, Machine, Server};
use storage_sdhci::sdio::port::Area;
use storage_sdhci::sdio::Speed;
use storage_sdhci::{Host, HostConfig, Layer};
use storage_sdhci_model::io::IoCard;
use storage_sdhci_model::mem::{HasDram, ModelCache, ModelMem};
use storage_sdhci_model::{buffer, k1, machine, Event as Did, ModelBus, Shared, SimPlatform};

const WIFID: u64 = 0x1111;
const STRANGER: u64 = 0x2222;

/// The object: shared memory for the client, DRAM for the controller; copied at the maintenance.
struct Object {
    m: Shared,
    mem: Arc<HostMem>,
    pages: ModelMem,
    /// Lives as long as the service holds the object for its controller.
    _held: Rc<()>,
}

impl Object {
    fn each(&self, range: Range<usize>, out: bool) {
        for at in (range.start & !63..range.end.next_multiple_of(64)).step_by(64) {
            let bus = self.runs()[at / 4096].bus + (at % 4096) as u64;
            let mut line = [0u8; 64];
            if out {
                self.mem.read(at, &mut line);
                self.m.borrow_mut().dram().write(bus, &line).unwrap();
            } else {
                self.m.borrow_mut().dram().read(bus, &mut line).unwrap();
                self.mem.write(at, &line);
            }
        }
    }
}

impl Area for Object {
    fn runs(&self) -> &[DmaRun] {
        self.pages.runs()
    }
    fn clean(&self, range: Range<usize>) {
        self.each(range, true);
    }
    fn flush(&self, range: Range<usize>) {
        self.each(range, false);
    }
}

/// What the service did to the world.
#[derive(Default)]
struct World {
    lines: Vec<String>,
    answers: Vec<(Vec<u8>, u64)>,
    objects: Vec<Arc<HostMem>>,
    doorbells: u32,
    notifies: u32,
    power_cycles: u32,
    client_gone: bool,
    no_memory: bool,
    /// One for the test, one for each object the service holds.
    held: Rc<()>,
}

#[derive(Clone)]
struct System {
    m: Shared,
    world: Rc<RefCell<World>>,
}

impl Machine for System {
    type Bus = ModelBus;
    type Platform = SimPlatform;
    type Table = ModelMem;
    type Cache = ModelCache<storage_sdhci_model::Machine>;
    type Object = Arc<HostMem>;
    type Area = Object;
    type Peer = u64;

    fn power_cycle(&mut self) -> Result<(), u8> {
        self.world.borrow_mut().power_cycles += 1;
        let mut m = self.m.borrow_mut();
        if m.io.is_some() {
            m.io = Some(IoCard::default());
        }
        Ok(())
    }
    fn object(&mut self, bytes: usize) -> Option<(Arc<HostMem>, Object)> {
        if self.world.borrow().no_memory {
            return None;
        }
        let n = self.world.borrow().objects.len() as u64;
        let at = 0x5000_0000 + n * 0x0100_0000;
        let pages = ModelMem::new(&self.m, bytes, at, bytes.div_ceil(4096), 1);
        let mem = Arc::new(HostMem::new(bytes));
        let _held = self.world.borrow().held.clone();
        Some((mem.clone(), Object { m: self.m.clone(), mem, pages, _held }))
    }
    fn answer(&mut self, to: &u64, frame: &[u8], with: Carried<'_, Arc<HostMem>>) -> bool {
        let mut world = self.world.borrow_mut();
        world.answers.push((frame.to_vec(), *to));
        match with {
            Carried::Nothing => {}
            Carried::Object(object) => world.objects.push(object.clone()),
            Carried::Doorbell => world.doorbells += 1,
        }
        !world.client_gone
    }
    fn notify(&mut self, _to: &u64) -> bool {
        let mut world = self.world.borrow_mut();
        world.notifies += 1;
        !world.client_gone
    }
    fn line(&mut self, line: &str) {
        self.world.borrow_mut().lines.push(line.to_owned());
    }
}

type Service = Server<System>;

fn service_with(card: Option<IoCard>) -> (System, Service) {
    let m = machine(k1());
    m.borrow_mut().io = card;
    let config = HostConfig {
        base_clock_hz: Some(375_000_000),
        bus_width: 4,
        hs400es: false,
        layer: Layer::K1NoMmc,
    };
    let platform = SimPlatform { m: m.clone(), irq: true };
    let host = Host::new(ModelBus(m.clone()), platform, config).unwrap();
    let table = buffer(&m, ModelMem::new(&m, 4096, 0x4000_0000, 1, 0));
    let system = System { m, world: Rc::default() };
    let server = Server::new(system.clone(), host, Speed::High, table, WIFID, 7);
    (system, server)
}

fn service() -> (System, Service) {
    service_with(Some(IoCard::default()))
}

fn send(server: &mut Service, frame: Frame, sender: u64, peer: Option<u64>) -> Asked {
    let (raw, n) = frame.encode();
    server.request(&raw[..n], sender, peer)
}

const OPEN: Frame = Frame::Open { func: 1, block_log2: 9 };

fn opened() -> (System, Service, ClientSide<Arc<HostMem>>) {
    let (system, mut server) = service();
    assert_eq!(send(&mut server, OPEN, WIFID, Some(1)), Asked::Done);
    let object = system.world.borrow().objects.last().unwrap().clone();
    (system, server, ClientSide::attach(object).unwrap())
}

/// The service's loop in place of its process: runs whenever the client sleeps.
struct InPlace<'a> {
    system: &'a System,
    server: &'a mut Service,
}

impl Peer for InPlace<'_> {
    fn notify(&mut self) {
        self.server.on_doorbell();
    }
    fn sleep(&mut self) -> Result<(), BusError> {
        let before = self.system.world.borrow().notifies;
        for _ in 0..10_000 {
            let sleep = self.server.drained();
            if self.system.world.borrow().notifies > before {
                return Ok(());
            }
            let due = self.server.next_deadline();
            let mut m = self.system.m.borrow_mut();
            m.now = due.map_or(m.now + u64::from(sleep), |ns| ns.div_ceil(1000));
        }
        Err(BusError::Gone)
    }
}

fn run(
    system: &System,
    server: &mut Service,
    client: &mut ClientSide<Arc<HostMem>>,
    fill: impl FnOnce(&mut Seq),
) -> Result<Seq, BusError> {
    let mut seq = Seq::new();
    fill(&mut seq);
    client.run(seq, &mut InPlace { system, server })
}

fn said(system: &System, what: &str) -> usize {
    system.world.borrow().lines.iter().filter(|l| l.contains(what)).count()
}

fn commands(system: &System) -> usize {
    system.m.borrow().log.iter().filter(|e| matches!(e, Did::Cmd(..))).count()
}

#[test]
fn an_open_hands_the_function_over() {
    let (_, fresh) = service();
    assert_eq!(fresh.found(), "fn=1 id=1234:5678 mode=High-1v8 mhz=46");
    let (system, mut server, mut client) = opened();
    let facts = client.facts();
    assert_eq!((facts.vendor, facts.device, facts.epoch), (0x1234, 0x5678, 7));
    assert_eq!((facts.func, facts.block_bytes), (1, 512));
    assert_eq!(client.bus() & BUS_UP, BUS_UP);
    assert_eq!(system.world.borrow().answers, [(answer(OP_OPEN, Status::Ok).to_vec(), 1)]);
    // The card came up from power-on when the service started: the first open need not cycle it.
    assert_eq!(system.world.borrow().power_cycles, 0);

    let mut value = None;
    let seq = run(&system, &mut server, &mut client, |s| {
        s.wr32(0x100, 0xA1B2_C3D4);
        value = Some(s.rd32(0x100));
    });
    assert_eq!(seq.unwrap().value(value.unwrap()), 0xA1B2_C3D4);

    assert_eq!(send(&mut server, Frame::Wake, WIFID, None), Asked::Done);
    assert_eq!(system.world.borrow().doorbells, 1);
    let last = system.world.borrow().answers.last().unwrap().clone();
    assert_eq!(last, (answer(OP_WAKE, Status::Ok).to_vec(), 1));
}

#[test]
fn a_second_open_resets_the_function_and_voids_the_first_object() {
    let (system, mut server, mut first) = opened();
    run(&system, &mut server, &mut first, |s| s.wr32(0x100, 5)).unwrap();
    let generation = first.bus() >> 1 & 0x7F;

    send(&mut server, OPEN, WIFID, Some(2));
    assert_eq!(system.world.borrow().power_cycles, 1);
    let object = system.world.borrow().objects.last().unwrap().clone();
    let mut second = ClientSide::attach(object).unwrap();
    assert_ne!(second.bus() >> 1 & 0x7F, generation);

    // What the first client writes reaches nothing any more.
    let before = commands(&system);
    let mut seq = Seq::new();
    seq.wr32(0x200, 6);
    let mut peer = InPlace { system: &system, server: &mut server };
    first.submit(seq, &mut peer).unwrap();
    assert!(server.drained());
    assert_eq!(commands(&system), before);

    // The function starts from power-on: the register the first one wrote is gone.
    let mut value = None;
    let seq = run(&system, &mut server, &mut second, |s| value = Some(s.rd32(0x100))).unwrap();
    assert_eq!(seq.value(value.unwrap()), 0);
}

#[test]
fn test_reject_transport_from_a_sender_that_is_not_the_bound_client() {
    let (system, mut server) = service();
    let before = commands(&system);
    send(&mut server, OPEN, STRANGER, Some(9));
    let refused = answer(OP_OPEN, Status::Refused).to_vec();
    assert_eq!(system.world.borrow().answers, [(refused, 9)]);
    assert!(system.world.borrow().objects.is_empty());
    assert_eq!(commands(&system), before, "a stranger reached the card");

    // And a session that runs is not touched by one.
    let (system, mut server, mut client) = opened();
    send(&mut server, OPEN, STRANGER, Some(9));
    send(&mut server, Frame::Wake, STRANGER, None);
    assert_eq!(system.world.borrow().doorbells, 0);
    assert_eq!(system.world.borrow().power_cycles, 0);
    run(&system, &mut server, &mut client, |s| s.wr32(0x100, 1)).unwrap();
}

#[test]
fn test_reject_opens_outside_the_contract() {
    let (system, mut server) = service();
    let status = |server: &mut Service, func, block_log2| {
        send(server, Frame::Open { func, block_log2 }, WIFID, Some(1));
        system.world.borrow().answers.last().unwrap().0.clone()
    };
    for (func, log2) in [(0, 9), (8, 9), (1, 1), (1, 12), (255, 255)] {
        assert_eq!(status(&mut server, func, log2), answer(OP_OPEN, Status::Refused));
    }
    // A function the card does not have.
    assert_eq!(status(&mut server, 3, 9), answer(OP_OPEN, Status::Absent));
    assert_eq!(status(&mut server, 1, 9), answer(OP_OPEN, Status::Ok));
    // Frames that are none, a request without its endpoint, and one only a service sends.
    let answers = system.world.borrow().answers.len();
    server.request(b"SB", WIFID, None);
    server.request(&[0xFF; 64], WIFID, Some(3));
    send(&mut server, OPEN, WIFID, None);
    send(&mut server, Frame::BusGone { epoch: 1 }, WIFID, None);
    assert_eq!(system.world.borrow().answers.len(), answers);
    // However many come, the log hears of four.
    assert_eq!(said(&system, "request refused"), 4);
}

#[test]
fn a_page_without_a_card_says_absent_and_tries_again_at_the_next_open() {
    let (system, mut server) = service_with(None);
    assert_eq!(server.found(), "fn=0");
    assert_eq!(said(&system, "FAIL (step=card"), 1);
    send(&mut server, OPEN, WIFID, Some(1));
    let absent = answer(OP_OPEN, Status::Absent).to_vec();
    assert_eq!(system.world.borrow().answers.last().unwrap().0, absent);
    // It answers later: powered again, it comes up.
    system.m.borrow_mut().io = Some(IoCard::default());
    send(&mut server, OPEN, WIFID, Some(1));
    let ok = answer(OP_OPEN, Status::Ok).to_vec();
    assert_eq!(system.world.borrow().answers.last().unwrap().0, ok);
    assert_eq!(system.world.borrow().power_cycles, 2);
}

#[test]
fn test_reject_an_open_without_memory_for_it() {
    let (system, mut server) = service();
    system.world.borrow_mut().no_memory = true;
    send(&mut server, OPEN, WIFID, Some(1));
    let failed = answer(OP_OPEN, Status::Failed).to_vec();
    assert_eq!(system.world.borrow().answers.last().unwrap().0, failed);
    system.world.borrow_mut().no_memory = false;
    send(&mut server, OPEN, WIFID, Some(1));
    assert_eq!(system.world.borrow().objects.len(), 1);
}

#[test]
fn the_crash_request_writes_no_register() {
    let (system, mut server, _client) = opened();
    let (before, now) = (system.m.borrow().log.len(), system.m.borrow().now);
    assert_eq!(send(&mut server, Frame::SelftestCrash, STRANGER, None), Asked::Done);
    assert_eq!(send(&mut server, Frame::SelftestCrash, WIFID, None), Asked::Done);
    let harness = nexus_abi::service_id_from_name(b"selftest-client");
    assert_eq!(send(&mut server, Frame::SelftestCrash, harness, None), Asked::Crash);
    assert_eq!((system.m.borrow().log.len(), system.m.borrow().now), (before, now));
    assert_eq!(system.world.borrow().notifies, 0, "the client was told");
    assert_eq!(said(&system, "selftest crash requested (open=1"), 1);
}

/// Whoever moves its reply capability along hears that this instance serves.
#[test]
fn a_stats_request_is_answered_when_it_can_be() {
    let (system, mut server, _client) = opened();
    let before = system.world.borrow().answers.len();
    send(&mut server, Frame::Stats, 0x77, None);
    assert_eq!(system.world.borrow().answers.len(), before);
    send(&mut server, Frame::Stats, 0x77, Some(9));
    let last = system.world.borrow().answers.last().unwrap().clone();
    assert_eq!(last, (answer(OP_STATS, Status::Ok).to_vec(), 9));
    assert_eq!(said(&system, "sdhostd: stats (open=1 "), 2);
}

/// RFC-0135 "Bus lost": nothing the client has out stays without its answer, and the card is left
/// alone.
#[test]
fn ops_after_the_card_is_gone_are_answered_bus_gone() {
    let (system, mut server, mut client) = opened();
    system.m.borrow_mut().faults.silent = Some(53);
    let mut last = Ok(Seq::new());
    for _ in 0..8 {
        last = run(&system, &mut server, &mut client, |s| s.wr32(0x100, 1));
    }
    assert!(matches!(last, Err(BusError::Failed { .. })), "{last:?}");
    assert_eq!(client.bus(), 0);
    assert_eq!(said(&system, "sdhostd: card gone ("), 1);
    let before = commands(&system);
    for _ in 0..3 {
        let ended = run(&system, &mut server, &mut client, |s| {
            s.wr32(0x100, 1);
            s.wr32(0x104, 1);
        });
        assert!(matches!(ended, Err(BusError::Gone)), "{ended:?}");
    }
    assert_eq!(commands(&system), before, "a card that is gone was spoken to");
    assert_eq!(said(&system, "card gone"), 1);
    // The next open starts over.
    system.m.borrow_mut().faults.silent = None;
    send(&mut server, OPEN, WIFID, Some(2));
    let object = system.world.borrow().objects.last().unwrap().clone();
    let mut client = ClientSide::attach(object).unwrap();
    run(&system, &mut server, &mut client, |s| s.wr32(0x100, 1)).unwrap();
}

/// What waits for the card's interrupt comes back too when the card goes.
#[test]
fn an_armed_interrupt_of_a_card_that_goes_is_answered() {
    let (system, mut server, mut client) = opened();
    run(&system, &mut server, &mut client, |s| {
        s.on_irq(|held| held.rd32(0x104));
    })
    .unwrap();
    system.m.borrow_mut().faults.silent = Some(53);
    for _ in 0..8 {
        let _ = run(&system, &mut server, &mut client, |s| s.wr32(0x100, 1));
    }
    let event = client.next_event().unwrap();
    let Some(nexus_driverkit::sdio::client::Event::Irq(got)) = event else { panic!("{event:?}") };
    assert!(!got.ok());
}

/// The controller was told the object's place: until it reads back quiet the memory stays.
#[test]
fn test_reject_letting_the_object_go_before_the_reset_read_back() {
    let (system, mut server, _first) = opened();
    let held = || Rc::strong_count(&system.world.borrow().held) - 1;
    assert_eq!(held(), 1);
    system.m.borrow_mut().faults.reset_never_clears = true;
    for peer in 2..5 {
        send(&mut server, OPEN, WIFID, Some(peer));
        assert_eq!(held(), 1, "open {peer}");
        assert_eq!(system.world.borrow().objects.len(), 1);
    }
    system.m.borrow_mut().faults.reset_never_clears = false;
    send(&mut server, OPEN, WIFID, Some(5));
    assert_eq!(system.world.borrow().objects.len(), 2);
    assert_eq!(held(), 1, "the first object outlived the reset");
}

#[test]
fn test_reject_a_client_that_breaks_its_ring() {
    let (system, mut server, client) = opened();
    let object = system.world.borrow().objects.last().unwrap().clone();
    let before = commands(&system);
    // More published than the ring holds: the producer's index, in the request ring's second line.
    object.store32(4096 + 64, 100_000);
    assert!(server.drained());
    assert_eq!(client.bus(), 0);
    assert_eq!(said(&system, "session ended (client broke its ring"), 1);
    assert!(server.drained());
    assert_eq!(said(&system, "session ended"), 1);
    assert_eq!(commands(&system), before);
}

#[test]
fn a_client_that_died_costs_one_notify_and_no_work() {
    let (system, mut server, mut client) = opened();
    system.world.borrow_mut().client_gone = true;
    let mut seq = Seq::new();
    seq.wr32(0x100, 1);
    let mut peer = InPlace { system: &system, server: &mut server };
    client.submit(seq, &mut peer).unwrap();
    assert!(client.sleep_arm().unwrap());
    while !server.drained() {}
    assert_eq!(said(&system, "session ended (client gone"), 1);
    let before = commands(&system);
    assert!(server.drained());
    assert_eq!(commands(&system), before);
}

#[test]
fn the_cards_interrupt_is_never_slept_through() {
    let (system, mut server, mut client) = opened();
    run(&system, &mut server, &mut client, |s| {
        s.on_irq(|held| held.rd32(0x104));
    })
    .unwrap();
    assert!(client.sleep_arm().unwrap());
    let before = system.world.borrow().notifies;
    // It asks in the middle of another access: the engine sees it, masks it, and the loop must
    // not go to sleep on it.
    system.m.borrow_mut().io.as_mut().unwrap().irq = true;
    server.on_irq();
    let mut passes = 0;
    while !server.drained() {
        passes += 1;
        assert!(passes < 8);
    }
    assert_eq!(system.world.borrow().notifies, before + 1);
    let event = client.next_event().unwrap();
    assert!(matches!(event, Some(nexus_driverkit::sdio::client::Event::Irq(_))));
}

#[test]
fn a_stats_line_never_names_more_than_counts() {
    let (system, mut server, mut client) = opened();
    run(&system, &mut server, &mut client, |s| s.wr32(0x100, 1)).unwrap();
    send(&mut server, Frame::Stats, STRANGER, None);
    let line = system.world.borrow().lines.last().unwrap().clone();
    assert!(line.starts_with("sdhostd: stats (open=1 ops=1 seqs=1 notify_in="), "{line}");
}
