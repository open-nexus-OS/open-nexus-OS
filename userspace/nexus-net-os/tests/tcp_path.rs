// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what one TCP stream carries over a path, and what it does to it (RFC-0105 §2, the
//! default buffer sizes; TASK-0249 P5). Two interfaces with the stack's sockets over their objects,
//! between them a path with a delay, a rate and a queue that drops what does not fit. The clock is
//! a number: it jumps to the next thing that happens, nothing here waits.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the default window against the widest, a slow path that is not flooded (and the
//!   same path with a sender that does not hold back), eight holes in one window; two readings
//!   without a threshold (`--nocapture`): the burst after a rest, a short first write

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use nexus_net::window::ClientWindow;
use nexus_net::wire::{LOG2_MAX, TCP_LOG2_DEFAULT};
use nexus_net_os::store::{ObjectMem, TcpObject};
use nexus_net_os::tcp::{Sockets, TcpId, TcpOptions};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Checksum, ChecksumCapabilities, Device, DeviceCapabilities, Medium};
use smoltcp::phy::{RxToken, TxToken};
use smoltcp::socket::tcp::{CongestionControl, Socket, SocketBuffer, State};
use smoltcp::time::Instant;
use smoltcp::wire::{
    HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, IpProtocol, Ipv4Address,
    Ipv4Packet, Ipv4Repr, TcpControl, TcpPacket, TcpRepr, TcpSeqNumber,
};

const MILLISECOND: u64 = 1_000;
const SECOND: u64 = 1_000_000;
/// The clock's smallest step: what arrives closer together is seen in one turn, as by a driver.
const STEP: u64 = 20;
const MTU: usize = 1500;
/// The stream repeats after a prime: no shift by a buffer's size goes unseen.
const PERIOD: usize = 65_521;

fn pattern() -> Vec<u8> {
    let mixed = |i: usize| ((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8;
    (0..2 * PERIOD).map(|i| mixed(i % PERIOD)).collect()
}

// ---- the path -------------------------------------------------------------------------------

/// One direction of the path. Times are microseconds.
struct Way {
    delay: u64,
    /// Bits a second.
    rate: u64,
    /// Frames that may wait for the path to be free; one more is dropped.
    queue: usize,
    /// When the frames that wait or leave are gone, in order.
    leaving: VecDeque<u64>,
    /// What is under way, and when it arrives.
    under_way: VecDeque<(u64, Vec<u8>)>,
    offered: u64,
    dropped: u64,
}

impl Way {
    fn new(rate: u64, delay: u64, queue: usize) -> Way {
        let (leaving, under_way) = (VecDeque::new(), VecDeque::new());
        Way { delay, rate, queue, leaving, under_way, offered: 0, dropped: 0 }
    }

    fn take_in(&mut self, frame: Vec<u8>, now: u64) {
        while self.leaving.front().is_some_and(|gone| *gone <= now) {
            self.leaving.pop_front();
        }
        self.offered += 1;
        if self.leaving.len() > self.queue {
            self.dropped += 1;
            return;
        }
        let free = self.leaving.back().copied().unwrap_or(now);
        let gone = free + (frame.len() as u64 * 8 * SECOND).div_ceil(self.rate);
        self.leaving.push_back(gone);
        self.under_way.push_back((gone + self.delay, frame));
    }

    fn arrived(&mut self, now: u64) -> Option<Vec<u8>> {
        self.under_way.pop_front_if(|(at, _)| *at <= now).map(|(_, frame)| frame)
    }
}

type Path = Rc<RefCell<[Way; 2]>>;

/// One end of the path: it sends into `out` and hears the other way.
struct End {
    path: Path,
    out: usize,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a End, u64);

impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.path.borrow_mut()[self.0.out].take_in(frame, self.1);
        result
    }
}

impl Device for End {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, now: Instant) -> Option<(Rx, Tx<'_>)> {
        let now = now.total_micros() as u64;
        let frame = self.path.borrow_mut()[1 - self.out].arrived(now)?;
        Some((Rx(frame), Tx(self, now)))
    }

    fn transmit(&mut self, now: Instant) -> Option<Tx<'_>> {
        Some(Tx(self, now.total_micros() as u64))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = MTU;
        // The path damages nothing; sums over 100 MB would be most of the test's time.
        let mut sums = ChecksumCapabilities::default();
        (sums.ipv4, sums.tcp) = (Checksum::None, Checksum::None);
        caps.checksum = sums;
        caps
    }
}

fn interface(dev: &mut End, host: u8) -> Interface {
    let mut config = Config::new(HardwareAddress::Ip);
    config.random_seed = u64::from(host);
    let mut iface = Interface::new(config, dev, Instant::ZERO);
    iface.update_ip_addrs(|a| a.push(IpCidr::new(address(host), 24)).expect("an address"));
    iface
}

fn address(host: u8) -> IpAddress {
    IpAddress::v4(10, 0, 0, host)
}

// ---- the two ends ---------------------------------------------------------------------------

/// A client of one socket: it writes the stream as fast as it is let, or reads all there is.
struct Client {
    id: TcpId,
    view: ObjectMem,
    win: ClientWindow,
    moved: u64,
    most: u64,
}

struct Host {
    dev: End,
    iface: Interface,
    sockets: Sockets,
    clients: Vec<Client>,
}

impl Host {
    fn new(path: &Path, out: usize) -> Host {
        let mut dev = End { path: path.clone(), out };
        let iface = interface(&mut dev, out as u8 + 1);
        Host { dev, iface, sockets: Sockets::new(), clients: Vec::new() }
    }

    fn add(&mut self, id: TcpId, log2: u8, most: u64) {
        let view = self.sockets.object(id).expect("its object").client_view();
        let win = ClientWindow::new(log2, log2).expect("sizes of the contract");
        self.clients.push(Client { id, view, win, moved: 0, most });
    }

    fn listen(&mut self, port: u16, log2: u8) {
        let object = TcpObject::new(log2, log2).expect("an object");
        let at = IpListenEndpoint { addr: None, port };
        let id = self.sockets.listen(object, at, TcpOptions::default()).expect("a listener");
        self.add(id, log2, 0);
    }

    fn connect(&mut self, port: u16, log2: u8, most: u64) {
        let object = TcpObject::new(log2, log2).expect("an object");
        let to = IpEndpoint::new(address(2), port);
        let from = IpListenEndpoint { addr: None, port: port + 30_000 };
        let cx = self.iface.context();
        let id = self.sockets.connect(cx, object, to, from, TcpOptions::default());
        self.add(id.expect("a connection"), log2, most);
    }

    fn turn(&mut self, now: u64) -> Option<u64> {
        let now = Instant::from_micros(now as i64);
        self.sockets.before_poll();
        self.sockets.poll(&mut self.iface, now, &mut self.dev);
        self.sockets.after_poll(|_, _| {});
        self.sockets.poll_at(&mut self.iface, now).map(|at| at.total_micros() as u64)
    }

    /// Every client writes what it may. `true` = something was written.
    fn write(&mut self, stream: &[u8]) -> bool {
        let mut any = false;
        for client in &mut self.clients {
            let left = (client.most - client.moved).min(PERIOD as u64) as usize;
            let room = client.win.lease(&client.view).unwrap_or(0).min(left);
            if room == 0 {
                continue;
            }
            let at = (client.moved % PERIOD as u64) as usize;
            let wrote = client.win.write(&client.view, &stream[at..at + room]);
            client.win.commit(&client.view);
            client.moved += wrote as u64;
            any |= wrote > 0;
        }
        any
    }

    /// Every client reads all there is and compares it with the stream. `true` = there was some.
    fn read(&mut self, stream: &[u8]) -> bool {
        let mut any = false;
        let mut chunk = vec![0; PERIOD];
        for client in &mut self.clients {
            loop {
                let n = client.win.read(&client.view, &mut chunk);
                if n == 0 {
                    break;
                }
                let at = (client.moved % PERIOD as u64) as usize;
                assert!(chunk[..n] == stream[at..at + n], "a wrong byte after {}", client.moved);
                client.win.consume(&client.view, n);
                client.moved += n as u64;
                any = true;
            }
        }
        any
    }
}

/// A sender and a reader with a path between them.
struct World {
    path: Path,
    near: Host,
    far: Host,
    stream: Vec<u8>,
    now: u64,
}

impl World {
    /// `out` = the way of the data, the answers come back with the same delay.
    fn new(rate: u64, delay: u64, queue: usize) -> World {
        let back = Way::new(1_000_000_000, delay, usize::MAX);
        let path: Path = Rc::new(RefCell::new([Way::new(rate, delay, queue), back]));
        let (near, far) = (Host::new(&path, 0), Host::new(&path, 1));
        World { path, near, far, stream: pattern(), now: 0 }
    }

    /// A connection that carries `most` bytes, both ends with buffers of `2^log2`.
    fn open(&mut self, port: u16, log2: u8, most: u64) {
        self.far.listen(port, log2);
        self.near.connect(port, log2, most);
    }

    fn run(&mut self, until: u64, mut done: impl FnMut(&World) -> bool) {
        while self.now < until && !done(self) {
            let wrote = self.near.write(&self.stream);
            let near = self.near.turn(self.now);
            let far = self.far.turn(self.now);
            let read = self.far.read(&self.stream);
            self.now = if wrote || read {
                self.now + STEP
            } else {
                let path = self.path.borrow();
                let arrives =
                    path.iter().filter_map(|way| way.under_way.front().map(|(at, _)| *at));
                let next = arrives.chain(near).chain(far).min().unwrap_or(until);
                next.clamp(self.now + STEP, until.max(self.now + STEP))
            };
        }
    }

    fn arrived(&self, connection: usize) -> u64 {
        self.far.clients[connection].moved
    }

    /// Frames offered to the slow way, and those it dropped.
    fn frames(&self) -> (u64, u64) {
        let way = &self.path.borrow()[0];
        (way.offered, way.dropped)
    }
}

// ---- the gates ------------------------------------------------------------------------------

/// The cable of the board: 700 Mbit/s, an answer in 2 ms.
#[test]
fn default_window_is_not_the_bound() {
    let carried = |log2| {
        let mut world = World::new(700_000_000, MILLISECOND, 4096);
        world.open(7000, log2, u64::MAX);
        world.run(SECOND / 2, |_| false);
        assert_eq!(world.frames().1, 0, "nothing is lost on this path");
        world.arrived(0)
    };
    let (before, default, widest) = (carried(16), carried(TCP_LOG2_DEFAULT), carried(LOG2_MAX));
    let rate = |bytes: u64| bytes * 16 / 1_000_000;
    println!("Mbit/s: 2^16 {} default {} widest {}", rate(before), rate(default), rate(widest));
    assert!(default * 10 >= widest * 9, "the default holds the path back: {default} of {widest}");
    assert!(before * 2 <= widest, "this path does not show a window that is too small");
}

const SLOW: u64 = 2_000_000;
const SLOW_QUEUE: usize = 32;
const SLOW_DELAY: u64 = 20 * MILLISECOND;

/// A path of 2 Mbit/s with a queue of 32 frames and an answer in 40 ms, as behind a slow line.
#[test]
fn test_reject_flood_of_a_slow_path() {
    const BYTES: u64 = 2 << 20;
    let mut world = World::new(SLOW, SLOW_DELAY, SLOW_QUEUE);
    world.open(7000, TCP_LOG2_DEFAULT, BYTES);
    world.run(120 * SECOND, |world| world.arrived(0) == BYTES);
    assert_eq!(world.arrived(0), BYTES, "every byte arrives");
    let (offered, dropped) = world.frames();
    let goodput = BYTES * 8 * SECOND / world.now;
    println!("one stream: {dropped} of {offered} frames dropped, {goodput} bit/s of {SLOW}");
    assert!(dropped * 10 <= offered, "{dropped} of {offered} frames were dropped");
    assert!(goodput * 2 >= SLOW, "{goodput} bit/s");

    // A second stream that begins later gets its part.
    let mut world = World::new(SLOW, SLOW_DELAY, SLOW_QUEUE);
    world.open(7000, TCP_LOG2_DEFAULT, u64::MAX);
    world.run(2 * SECOND, |_| false);
    let first = world.arrived(0);
    world.open(7001, TCP_LOG2_DEFAULT, u64::MAX);
    world.run(12 * SECOND, |_| false);
    let (first, second) = (world.arrived(0) - first, world.arrived(1));
    println!("beside each other for 10 s: {first} and {second} bytes");
    assert!(second * 5 >= first + second, "the later stream starves: {second} beside {first}");
}

/// The same path under a sender that does not hold back: the model sees a flood where there is one.
#[test]
fn the_slow_path_sees_a_flood() {
    let mut world = World::new(SLOW, SLOW_DELAY, SLOW_QUEUE);
    world.far.listen(7000, TCP_LOG2_DEFAULT);
    let mut dev = End { path: world.path.clone(), out: 0 };
    let mut iface = interface(&mut dev, 1);
    let mut set = SocketSet::new(Vec::new());
    let buffer = || SocketBuffer::new(vec![0; 1 << TCP_LOG2_DEFAULT]);
    let mut socket = Socket::new(buffer(), buffer());
    socket.set_congestion_control(CongestionControl::None);
    let to = IpEndpoint::new(address(2), 7000);
    socket.connect(iface.context(), to, 40_000).expect("a connection");
    let handle: SocketHandle = set.add(socket);
    let mut sent = 0usize;
    while world.now < 10 * SECOND {
        let socket = set.get_mut::<Socket>(handle);
        while socket.can_send() {
            let at = sent % PERIOD;
            sent += socket.send_slice(&world.stream[at..at + PERIOD]).expect("room");
        }
        iface.poll(Instant::from_micros(world.now as i64), &mut dev, &mut set);
        world.far.turn(world.now);
        world.far.read(&world.stream);
        world.now += MILLISECOND;
    }
    let (offered, dropped) = world.frames();
    println!("without control: {dropped} of {offered} frames dropped");
    assert!(dropped * 2 > offered, "{dropped} of {offered}: the model shows no flood");
}

/// Nine segments of a window arrive, the eight between them do not; then those come. The stack
/// kept all it had: nothing is sent a second time.
#[test]
fn eight_holes_in_one_window_are_held() {
    const SEGMENT: usize = 1000;
    const PEER: Ipv4Address = Ipv4Address::new(10, 0, 0, 1);
    const STACK: Ipv4Address = Ipv4Address::new(10, 0, 0, 2);
    let mut world = World::new(1_000_000_000, 0, usize::MAX);
    world.far.listen(7000, TCP_LOG2_DEFAULT);
    let first = TcpSeqNumber(1000);
    let send = |world: &mut World, control, at: usize, ack, payload: &[u8]| {
        let tcp = TcpRepr {
            src_port: 40_000,
            dst_port: 7000,
            control,
            seq_number: first + at,
            ack_number: ack,
            window_len: 60_000,
            window_scale: None,
            max_seg_size: None,
            sack_permitted: false,
            sack_ranges: [None; 3],
            timestamp: None,
            payload,
        };
        let ip = Ipv4Repr {
            src_addr: PEER,
            dst_addr: STACK,
            next_header: IpProtocol::Tcp,
            payload_len: tcp.buffer_len(),
            hop_limit: 64,
        };
        let sums = ChecksumCapabilities::ignored();
        let mut frame = vec![0; ip.buffer_len() + tcp.buffer_len()];
        ip.emit(&mut Ipv4Packet::new_unchecked(&mut frame), &sums);
        let mut segment = TcpPacket::new_unchecked(&mut frame[ip.buffer_len()..]);
        tcp.emit(&mut segment, &PEER.into(), &STACK.into(), &sums);
        world.path.borrow_mut()[0].take_in(frame, world.now);
        world.now += MILLISECOND;
        world.far.turn(world.now);
        world.now += MILLISECOND;
    };
    send(&mut world, TcpControl::Syn, 0, None, &[]);
    let answer = world.path.borrow_mut()[1].arrived(world.now).expect("SYN and ACK");
    let ip = Ipv4Packet::new_checked(&answer[..]).expect("a packet");
    let ack = Some(TcpPacket::new_checked(ip.payload()).expect("a segment").seq_number() + 1);
    send(&mut world, TcpControl::None, 1, ack, &[]);
    let id = world.far.clients[0].id;
    assert_eq!(world.far.sockets.state(id), Some(State::Established));

    let stream = world.stream.clone();
    let part = |i: usize| (1 + i * SEGMENT, &stream[i * SEGMENT..(i + 1) * SEGMENT]);
    for i in (0..17).step_by(2).chain((1..17).step_by(2)) {
        let (at, payload) = part(i);
        send(&mut world, TcpControl::None, at, ack, payload);
    }
    world.far.read(&stream);
    assert_eq!(world.arrived(0), 17 * SEGMENT as u64, "a segment was thrown away");
}

// ---- readings -------------------------------------------------------------------------------

/// What the library leaves as it is, as numbers: after a rest it sends its whole window at once,
/// and a first write of three segments waits for the answer to the first.
#[test]
fn readings_after_a_rest_and_of_a_first_write() {
    let mut world = World::new(100_000_000, SLOW_DELAY, 4096);
    world.open(7000, TCP_LOG2_DEFAULT, 4 << 20);
    world.run(60 * SECOND, |world| world.arrived(0) == 4 << 20);
    let rested = world.now + 5 * SECOND;
    world.run(rested, |_| false);
    let before = world.frames().0;
    world.near.clients[0].most += 1 << 20;
    world.run(rested + 2 * SLOW_DELAY, |_| false);
    println!("after 5 s of rest: {} frames in one answer time", world.frames().0 - before);

    let mut world = World::new(100_000_000, SLOW_DELAY, 4096);
    world.open(7000, TCP_LOG2_DEFAULT, 3 << 10);
    world.run(10 * SECOND, |world| world.arrived(0) == 3 << 10);
    assert_eq!(world.arrived(0), 3 << 10);
    println!("a first write of 3 KiB is there after {} ms (one answer = 40)", world.now / 1_000);
}
