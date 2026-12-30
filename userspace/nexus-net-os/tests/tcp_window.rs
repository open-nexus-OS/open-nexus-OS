// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host proof of the TCP window protocol over the library's own buffers (RFC-0105 §2,
//! TASK-0375 P3). Two smoltcp interfaces on a mock wire (frames delivered in random batches,
//! sometimes swapped or lost, the clock advancing at random — ACK timing), each side's sockets
//! in a `tcp::Sockets` table over `store::TcpObject`s, each side's client a `ClientWindow` over
//! the object's client view. Every byte a client reads is checked against its stream position,
//! so a byte lost, duplicated, misplaced by a wrap or by the drained-buffer move fails at once.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: property (10 000 steps, both directions), a dishonest client, the copy
//!   counters (`tx_moved` 0 backlogged, `n` into a drained buffer, copy and rotate)

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{tcp as word, tcp_rx_at, tx_commit, OBJECT_HEADER};
use nexus_net::window::{ClientWindow, WindowRejects};
use nexus_net_os::store::{ObjectMem, TcpObject};
use nexus_net_os::tcp::{Sockets, TcpId, TcpOptions};
use smoltcp::iface::{Config, Interface};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint,
};

/// xorshift64: deterministic, seeded per test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    // The pinned toolchain's form (CLAUDE.md: keep it, allow the lint behind `unknown_lints`).
    #[allow(unknown_lints, clippy::manual_is_multiple_of)]
    fn one_in(&mut self, n: u64) -> bool {
        self.next() % n == 0
    }
}

/// One direction of the wire: frames in flight and how many the receiver may take now.
#[derive(Default)]
struct Lane {
    frames: VecDeque<Vec<u8>>,
    budget: usize,
}

type Wire = Rc<RefCell<[Lane; 2]>>;

struct End {
    wire: Wire,
    tx: usize,
    rx: usize,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a End);

impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0u8; len];
        let r = f(&mut frame);
        self.0.wire.borrow_mut()[self.0.tx].frames.push_back(frame);
        r
    }
}

impl Device for End {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        let frame = {
            let mut wire = self.wire.borrow_mut();
            let lane = &mut wire[self.rx];
            if lane.budget == 0 {
                return None;
            }
            lane.budget -= 1;
            lane.frames.pop_front()?
        };
        Some((Rx(frame), Tx(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps
    }
}

struct Side {
    dev: End,
    iface: Interface,
    sockets: Sockets,
}

impl Side {
    fn new(wire: &Wire, tx: usize, host: u8) -> Self {
        let mut dev = End { wire: wire.clone(), tx, rx: 1 - tx };
        let mut cfg =
            Config::new(HardwareAddress::Ethernet(EthernetAddress([2, 0, 0, 0, 0, host])));
        cfg.random_seed = u64::from(host);
        let mut iface = Interface::new(cfg, &mut dev, Instant::ZERO);
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::v4(10, 0, 0, host), 24));
        });
        Self { dev, iface, sockets: Sockets::new() }
    }

    fn turn(&mut self, now_ms: i64) {
        self.sockets.before_poll();
        self.sockets.poll(&mut self.iface, Instant::from_millis(now_ms), &mut self.dev);
        self.sockets.after_poll(|_, _| {});
    }
}

/// Byte `i` of the stream `seed`: position-dependent, so any shift shows.
fn byte(seed: u64, i: u64) -> u8 {
    ((i ^ seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ i as u8
}

/// One socket's client: writes the stream `seed_out`, checks the stream `seed_in`.
struct Client {
    id: TcpId,
    view: ObjectMem,
    win: ClientWindow,
    seed_out: u64,
    seed_in: u64,
    sent: u64,
    committed: u64,
    received: u64,
}

impl Client {
    fn write(&mut self, rng: &mut Rng, max: usize) {
        let Some(room) = self.win.lease(&self.view) else { return };
        let n = rng.below(room.min(max) + 1);
        let chunk: Vec<u8> = (0..n as u64).map(|k| byte(self.seed_out, self.sent + k)).collect();
        assert_eq!(self.win.write(&self.view, &chunk), n);
        self.sent += n as u64;
    }

    fn write_exact(&mut self, n: usize) {
        let chunk: Vec<u8> = (0..n as u64).map(|k| byte(self.seed_out, self.sent + k)).collect();
        assert_eq!(self.win.write(&self.view, &chunk), n);
        self.sent += n as u64;
        self.commit();
    }

    fn commit(&mut self) {
        let filled = self.win.filled() as u64;
        if self.win.commit(&self.view) {
            self.committed += filled;
        }
    }

    fn read(&mut self, rng: &mut Rng, max: usize) {
        let avail = self.win.readable(&self.view);
        if avail == 0 {
            return;
        }
        let n = rng.below(avail.min(max)) + 1;
        let mut buf = vec![0u8; n];
        assert_eq!(self.win.read(&self.view, &mut buf), n);
        for (k, b) in buf.iter().enumerate() {
            let pos = self.received + k as u64;
            assert_eq!(*b, byte(self.seed_in, pos), "stream {:#x}: byte {pos} wrong", self.seed_in);
        }
        self.received += n as u64;
        self.win.consume(&self.view, n);
    }
}

/// B listens on `port`, A connects; A's client writes `seeds.0`, B's writes `seeds.1`.
fn open_pair(
    a: &mut Side,
    b: &mut Side,
    port: u16,
    la: (u8, u8),
    lb: (u8, u8),
    seeds: (u64, u64),
) -> (Client, Client) {
    let client = |id, obj: &TcpObject, (r, t): (u8, u8), out, inn| Client {
        id,
        view: obj.client_view(),
        win: ClientWindow::new(r, t).expect("contract sizes"),
        seed_out: out,
        seed_in: inn,
        sent: 0,
        committed: 0,
        received: 0,
    };
    let ob = TcpObject::new(lb.0, lb.1).expect("object");
    let idb = b
        .sockets
        .listen(ob, IpListenEndpoint { addr: None, port }, TcpOptions::default())
        .expect("listen");
    let oa = TcpObject::new(la.0, la.1).expect("object");
    let remote = IpEndpoint::new(IpAddress::v4(10, 0, 0, 2), port);
    let local = IpListenEndpoint { addr: None, port: port + 30_000 };
    let ida = a
        .sockets
        .connect(a.iface.context(), oa, remote, local, TcpOptions::default())
        .expect("connect");
    let ca = client(ida, a.sockets.object(ida).expect("object"), la, seeds.0, seeds.1);
    let cb = client(idb, b.sockets.object(idb).expect("object"), lb, seeds.1, seeds.0);
    (ca, cb)
}

fn set_budget(wire: &Wire, budget: usize) {
    for lane in wire.borrow_mut().iter_mut() {
        lane.budget = budget;
    }
}

fn deliver_all(wire: &Wire) {
    set_budget(wire, usize::MAX);
}

/// Turns with the wire open until `done`, at most `max` rounds of 20 ms.
fn settle(
    wire: &Wire,
    a: &mut Side,
    b: &mut Side,
    now: &mut i64,
    max: usize,
    mut done: impl FnMut() -> bool,
) {
    for _ in 0..max {
        if done() {
            return;
        }
        deliver_all(wire);
        a.turn(*now);
        b.turn(*now);
        *now += 20;
    }
    assert!(done(), "did not settle in {max} rounds");
}

/// The drain after a random run: everything written is committed and read on the other side.
fn drain(
    wire: &Wire,
    a: &mut Side,
    b: &mut Side,
    now: &mut i64,
    pairs: &mut [(&mut Client, &mut Client)],
) {
    let mut rng = Rng(7);
    for _ in 0..20_000 {
        let mut done = true;
        for (x, y) in pairs.iter_mut() {
            for c in [&mut **x, &mut **y] {
                if c.win.filled() > 0 {
                    c.win.lease(&c.view);
                    c.commit();
                }
                c.read(&mut rng, usize::MAX);
            }
            done &= x.sent == x.committed && y.sent == y.committed;
            done &= y.received == x.committed && x.received == y.committed;
        }
        if done {
            // One more turn each hands the last tails back.
            a.turn(*now);
            b.turn(*now);
            return;
        }
        deliver_all(wire);
        a.turn(*now);
        b.turn(*now);
        *now += 5;
    }
    panic!("the streams did not drain");
}

#[test]
fn property_every_byte_arrives_in_order_exactly_once_both_ways() {
    let wire: Wire = Rc::default();
    let mut a = Side::new(&wire, 0, 1);
    let mut b = Side::new(&wire, 1, 2);
    let (mut ca, mut cb) = open_pair(&mut a, &mut b, 7000, (12, 12), (12, 13), (0xA11CE, 0xB0B));
    let mut rng = Rng(0x0375_D2D2_5EED_0001);
    let mut now: i64 = 0;
    let mut idle = [0usize; 2];
    let mut stall = [0usize; 2];
    for step in 0..10_000usize {
        for (k, c) in [&mut ca, &mut cb].into_iter().enumerate() {
            // Writers pause now and then (the peer ACKs everything: the drained case) and commit
            // at random sizes; readers stall now and then (a full window: backpressure).
            if step >= idle[k] {
                if rng.one_in(120) {
                    idle[k] = step + 20 + rng.below(200);
                } else {
                    c.write(&mut rng, 3000);
                    if rng.one_in(2) {
                        c.commit();
                    }
                }
            }
            if step >= stall[k] {
                if rng.one_in(150) {
                    stall[k] = step + rng.below(120);
                } else if !rng.one_in(3) {
                    c.read(&mut rng, 5000);
                }
            }
        }
        for lane in wire.borrow_mut().iter_mut() {
            lane.budget = rng.below(5);
            if lane.frames.len() > 1 && rng.one_in(40) {
                lane.frames.swap(0, 1);
            }
            if !lane.frames.is_empty() && rng.one_in(1500) {
                lane.frames.pop_front();
            }
        }
        if !rng.one_in(6) {
            a.turn(now);
        }
        if !rng.one_in(6) {
            b.turn(now);
        }
        now += rng.below(8) as i64;
    }
    drain(&wire, &mut a, &mut b, &mut now, &mut [(&mut ca, &mut cb)]);

    let (na, nb) = (a.sockets.counters(), b.sockets.counters());
    assert_eq!((na.geometry, nb.geometry), (0, 0), "an offset check fired in a legal run");
    assert_eq!(a.sockets.rejects(ca.id), Some(WindowRejects::default()));
    assert_eq!(b.sockets.rejects(cb.id), Some(WindowRejects::default()));
    assert_eq!(
        (na.tx_bytes, nb.tx_bytes),
        (ca.committed, cb.committed),
        "each committed byte once"
    );
    assert_eq!(
        (na.rx_bytes, nb.rx_bytes),
        (ca.received, cb.received),
        "each read byte handed back once"
    );
    assert_eq!((na.tx_dropped, nb.tx_dropped), (0, 0));
    assert!(na.tx_moved + nb.tx_moved > 0, "the drained case never happened");
    assert!(
        na.tx_moved < na.tx_bytes && nb.tx_moved < nb.tx_bytes,
        "backlogged commits move nothing"
    );
    assert!(
        ca.committed > 64 * 4096 && cb.committed > 64 * 4096,
        "too little traffic for many wraps"
    );
    println!(
        "property: a->b {} B (moved {}), b->a {} B (moved {}), t={now} ms",
        ca.committed, na.tx_moved, cb.committed, nb.tx_moved
    );
}

#[test]
fn test_reject_dishonest_client_damages_only_its_own_stream() {
    let wire: Wire = Rc::default();
    let mut a = Side::new(&wire, 0, 1);
    let mut b = Side::new(&wire, 1, 2);
    let (mut ha, mut hb) = open_pair(&mut a, &mut b, 7000, (12, 12), (12, 12), (0x1, 0x2));
    let (mut da, mut db) = open_pair(&mut a, &mut b, 7001, (12, 12), (12, 12), (0x3, 0x4));
    let mut rng = Rng(0x000B_ADC1_1E57);
    let mut now: i64 = 0;
    for _ in 0..3000 {
        for c in [&mut ha, &mut hb] {
            c.write(&mut rng, 2000);
            if rng.one_in(2) {
                c.commit();
            }
            c.read(&mut rng, 3000);
        }
        // The dishonest client: any word, any byte, any commit — between honest-looking writes.
        let v = &da.view;
        match rng.below(6) {
            0 => v.store64(word::RX_TAIL, rng.next()),
            1 => {
                let epoch =
                    v.load32(word::TX_EPOCH).wrapping_add(rng.below(3) as u32).wrapping_sub(1);
                v.store64(word::TX_COMMIT, tx_commit(epoch, rng.next() as u32));
            }
            2 => v.store32(rng.below(OBJECT_HEADER / 4) * 4, rng.next() as u32),
            3 => v.write(tcp_rx_at() + rng.below(2 * 4096 - 64), &[rng.next() as u8; 64]),
            _ => da.write(&mut rng, 4096),
        }
        if rng.one_in(3) {
            da.commit();
        }
        // Its peer reads whatever arrives, unchecked.
        let n = db.win.readable(&db.view);
        db.win.consume(&db.view, n);
        db.write(&mut rng, 500);
        db.commit();
        for lane in wire.borrow_mut().iter_mut() {
            lane.budget = rng.below(6);
        }
        a.turn(now);
        b.turn(now);
        now += rng.below(6) as i64;
    }
    // The honest pair drains completely; the dishonest one is left as it is.
    let mut honest = [(&mut ha, &mut hb)];
    drain(&wire, &mut a, &mut b, &mut now, &mut honest);
    assert!(ha.committed > 0 && hb.committed > 0);
    assert_eq!(a.sockets.counters().geometry, 0, "a client value reached the library unclamped");
    assert_eq!(b.sockets.counters().geometry, 0);
    assert_eq!(a.sockets.rejects(ha.id), Some(WindowRejects::default()));
    let bad = a.sockets.rejects(da.id).expect("the dishonest socket still exists");
    assert!(bad.rx_tail_beyond_head > 0, "{bad:?}");
    assert!(bad.tx_commit_beyond_lease + bad.tx_commit_stale_epoch > 0, "{bad:?}");
    assert_eq!(da.view.refused(), 0, "the dishonest client stayed inside its own object");
}

#[test]
fn tx_moved_is_zero_while_backlogged_and_n_into_a_drained_buffer() {
    let wire: Wire = Rc::default();
    let mut a = Side::new(&wire, 0, 1);
    let mut b = Side::new(&wire, 1, 2);
    let (mut ca, mut cb) = open_pair(&mut a, &mut b, 7000, (12, 12), (12, 12), (0x5, 0x6));
    let mut now: i64 = 0;
    settle(&wire, &mut a, &mut b, &mut now, 200, || ca.win.lease(&ca.view) == Some(4096));

    // Backlogged: the peer hears nothing, so the first commit stays unacknowledged.
    set_budget(&wire, 0);
    assert_eq!(ca.win.lease(&ca.view), Some(4096));
    ca.write_exact(1000);
    a.turn(now);
    assert_eq!(ca.win.lease(&ca.view), Some(3096), "next lease starts behind the unacked bytes");
    ca.write_exact(500);
    a.turn(now);
    let c = a.sockets.counters();
    assert_eq!((c.tx_bytes, c.tx_moved), (1500, 0), "commits behind unacked bytes move nothing");

    // Drained, not wrapping: the next commit meets an empty buffer at offset 1500.
    settle(&wire, &mut a, &mut b, &mut now, 200, || ca.win.lease(&ca.view) == Some(4096));
    ca.write_exact(700);
    a.turn(now);
    assert_eq!(a.sockets.counters().tx_moved, 700, "copy_within to the front");

    // Drained and wrapping: offset 700, 3900 bytes run past the storage end.
    settle(&wire, &mut a, &mut b, &mut now, 200, || ca.win.lease(&ca.view) == Some(4096));
    ca.write_exact(3900);
    a.turn(now);
    assert_eq!(a.sockets.counters().tx_moved, 700 + 3900, "rotate_left to the front");

    let mut rng = Rng(1);
    settle(&wire, &mut a, &mut b, &mut now, 400, || {
        cb.read(&mut rng, usize::MAX);
        cb.received == 6100
    });
    let c = a.sockets.counters();
    assert_eq!((c.tx_bytes, c.geometry, c.tx_dropped), (6100, 0, 0));
}
