// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the recording kernel seam, a contract-v2 client and a mock driver for netstackd's
//! host tests: the stack under test is the real `Stack` over the real engine; only the kernel
//! (capabilities, policyd, the UART) is this recorder.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: used by `sessions.rs`, `sockets.rs`, `policy.rs`, `attach.rs`, `radio.rs`

use std::collections::HashMap;
use std::rc::Rc;

use netstackd::{Cap, Handed, Incoming, Moved, Stack, Sys, CABLE};
use nexus_abi::policyd::{STATUS_ALLOW, STATUS_DENY, STATUS_UNSUPPORTED};
use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::control::{OP_ATTACH, OP_NOTIFY, OP_RING};
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, LINK_UP, STATE_ATTACHED};
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, HEADER_BYTES};
use nexus_ipc::service_loop::AfterDrain;
use nexus_net::layout::{
    udp_object, udp_ring_slots, Event, EVENT_BYTES, EVENT_RING_BASE, EVENT_SLOTS, UDP_PAYLOAD_MAX,
    UDP_SLOT_BYTES,
};
use nexus_net::records::{self, Popped};
use nexus_net::wire::{self, status, BindBody, OpenAnswer, WireAddr};
use nexus_net_os::store::{ObjectMem, SharedObject};
use nexus_net_os::udp::UdpId;

/// One policy question as the stack asked it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    pub subject: u64,
    pub class: u8,
    pub addr_class: u8,
    pub port: u16,
    pub addr: [u8; 4],
}

/// The kernel as a recorder.
#[derive(Default)]
pub struct FakeSys {
    pub lines: Vec<String>,
    pub witnesses: Vec<String>,
    pub notified: Vec<Cap>,
    /// Endpoints whose peer is gone: a notify on them fails.
    pub dead: Vec<Cap>,
    pub closed: Vec<Cap>,
    /// Memory objects a test "moved" to the stack, by capability.
    pub objects: HashMap<Cap, SharedObject>,
    /// What `cap_query` says about a capability's length (a test may lie).
    pub lens: HashMap<Cap, usize>,
    pub mapped: Vec<Cap>,
    /// `OPEN` answers: the endpoint, the frame, the session object's client view.
    pub answers: Vec<(Cap, Vec<u8>, Option<ObjectMem>)>,
    /// Answers as they left on a reply inbox: the inbox, the frame, whether something went along.
    pub replies: Vec<(Cap, Vec<u8>, bool)>,
    /// Endpoints the kernel moves for nobody: they died with their owner.
    pub unmovable: Vec<Cap>,
    /// No room for a clone.
    pub no_clone: bool,
    pub asked: Vec<Asked>,
    /// Questions policyd refuses; everything else is allowed.
    pub deny: Vec<Asked>,
    /// Subjects without an authored profile: policyd answers `STATUS_UNSUPPORTED`.
    pub ungoverned: Vec<u64>,
    pub policyd_down: bool,
    /// Named capabilities policyd grants (subject, name); everything else is denied.
    pub caps: Vec<(u64, String)>,
    /// Every named-capability question as the stack asked it, `OPEN`'s excepted.
    pub cap_asked: Vec<(u64, String)>,
    /// `OPEN`'s questions (`net.session`, `net.status`).
    pub open_asked: Vec<(u64, String)>,
    pub settled: u32,
}

impl Sys for FakeSys {
    fn line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }

    fn witness(&mut self, text: &str) {
        self.witnesses.push(text.to_string());
    }

    fn notify(&mut self, endpoint: Cap) -> bool {
        self.notified.push(endpoint);
        !self.dead.contains(&endpoint)
    }

    fn close(&mut self, cap: Cap) {
        self.closed.push(cap);
    }

    fn object_len(&mut self, cap: Cap) -> Option<usize> {
        self.lens.get(&cap).copied()
    }

    fn map_device(&mut self, cap: Cap, _len: usize) -> Option<SharedObject> {
        self.mapped.push(cap);
        self.objects.remove(&cap)
    }

    fn open_answer(&mut self, endpoint: Cap, answer: &[u8], object: Option<&SharedObject>) -> bool {
        self.answers.push((endpoint, answer.to_vec(), object.map(SharedObject::peer_view)));
        true
    }

    fn answer(&mut self, inbox: Cap, frame: &[u8], with: Handed<'_>) -> bool {
        let refused = match with {
            Handed::Nothing => false,
            Handed::Endpoint(cap) => self.no_clone || self.unmovable.contains(&cap),
            Handed::Stream(_) | Handed::Datagrams(_) | Handed::DeviceNotify => self.no_clone,
        };
        if !refused {
            self.replies.push((inbox, frame.to_vec(), !matches!(with, Handed::Nothing)));
        }
        !refused
    }

    fn policy(
        &mut self,
        subject: u64,
        class: u8,
        addr_class: u8,
        port: u16,
        addr: [u8; 4],
    ) -> Option<u8> {
        let asked = Asked { subject, class, addr_class, port, addr };
        self.asked.push(asked);
        if self.policyd_down {
            return None;
        }
        if self.ungoverned.contains(&subject) {
            return Some(STATUS_UNSUPPORTED);
        }
        Some(if self.deny.contains(&asked) { STATUS_DENY } else { STATUS_ALLOW })
    }

    fn may(&mut self, subject: u64, cap: &str) -> bool {
        let asked = (subject, cap.to_string());
        if cap == SESSION || cap == STATUS {
            self.open_asked.push(asked);
        } else {
            self.cap_asked.push(asked);
        }
        !self.policyd_down && self.caps.contains(&(subject, cap.to_string()))
    }

    fn settled(&mut self) {
        self.settled += 1;
    }
}

impl FakeSys {
    pub fn has_line(&self, text: &str) -> bool {
        self.lines.iter().any(|l| l == text)
    }

    pub fn lines_starting(&self, prefix: &str) -> usize {
        self.lines.iter().filter(|l| l.starts_with(prefix)).count()
    }

    /// The latest line that starts with `prefix`.
    pub fn last_line_starting(&self, prefix: &str) -> Option<&str> {
        self.lines.iter().rev().find(|l| l.starts_with(prefix)).map(String::as_str)
    }
}

pub fn stack() -> Stack<FakeSys> {
    Stack::new(FakeSys::default(), 7)
}

/// A request frame of contract v2.
pub fn frame(op: u8, session: u32, body: &[u8]) -> Vec<u8> {
    let mut head = [0u8; wire::HEADER_LEN];
    wire::encode_header(&mut head, op, session);
    let mut out = head.to_vec();
    out.extend_from_slice(body);
    out
}

/// What a call returned: the status, the reply body, the capability that moved.
pub struct Answer {
    pub status: u8,
    pub body: Vec<u8>,
    pub moved: Moved,
}

impl Answer {
    /// The socket handle a reply body starts with.
    pub fn sock(&self) -> u32 {
        u32::from_le_bytes(self.body[..4].try_into().expect("a socket reply"))
    }
}

/// One call of `sender` on session `number` (with a reply inbox, as `exchange` sends it).
pub fn call(
    stack: &mut Stack<FakeSys>,
    now: u64,
    sender: u64,
    number: u32,
    op: u8,
    body: &[u8],
) -> Answer {
    let request = frame(op, number, body);
    let outcome = stack.on_request(now, Incoming { sender, frame: &request, cap: Some(9000) });
    assert!(!outcome.cap_taken, "a call's reply inbox is answered on, never kept");
    let reply = outcome.reply.expect("a call is answered");
    let (status, body) = wire::decode_reply(reply.bytes(), op).expect("a reply to this op");
    Answer { status, body: body.to_vec(), moved: reply.moved }
}

/// A contract-v2 client: its identity, its session, the consuming end of its event ring.
pub struct Client {
    pub sender: u64,
    pub number: u32,
    pub endpoint: Cap,
    pub mem: Rc<ObjectMem>,
    ring: Consumer<Rc<ObjectMem>>,
}

/// The raw outcome of an `OPEN`: the answer on the event endpoint, if one was sent.
pub fn open_raw(
    stack: &mut Stack<FakeSys>,
    sender: u64,
    number: u32,
    endpoint: Option<Cap>,
) -> Option<(OpenAnswer, Option<ObjectMem>)> {
    let before = stack.sys().answers.len();
    let request = frame(wire::OP_OPEN, number, &[]);
    let outcome = stack.on_request(0, Incoming { sender, frame: &request, cap: endpoint });
    assert!(outcome.reply.is_none(), "OPEN is answered on the event endpoint");
    assert_eq!(outcome.cap_taken, endpoint.is_some(), "the endpoint is kept or closed");
    let (to, bytes, object) = stack.sys_mut().answers.drain(before..).next()?;
    assert_eq!(Some(to), endpoint);
    Some((OpenAnswer::decode(&bytes).expect("an OPEN answer"), object))
}

/// The capability of a full session, and the one of a status session.
pub const SESSION: &str = "net.session";
pub const STATUS: &str = "net.status";

/// policyd grants `subject` the named capability `cap` from now on.
pub fn grant(stack: &mut Stack<FakeSys>, subject: u64, cap: &str) {
    if !stack.sys().caps.contains(&(subject, cap.to_string())) {
        stack.sys_mut().caps.push((subject, cap.to_string()));
    }
}

/// Opens a full session for a sender that holds `net.session` and attaches to its event ring.
pub fn open(stack: &mut Stack<FakeSys>, sender: u64, number: u32, endpoint: Cap) -> Client {
    grant(stack, sender, SESSION);
    open_as(stack, sender, number, endpoint, 64)
}

/// Opens a session with what policyd grants `sender` now; the answer names `max_sockets`.
pub fn open_as(
    stack: &mut Stack<FakeSys>,
    sender: u64,
    number: u32,
    endpoint: Cap,
    max_sockets: u16,
) -> Client {
    let (answer, object) = open_raw(stack, sender, number, Some(endpoint)).expect("answered");
    assert_eq!((answer.status, answer.session), (status::OK, number));
    assert_eq!((answer.slots, answer.max_sockets), (256, max_sockets));
    let mem = Rc::new(object.expect("the session object moves with the answer"));
    let ring = Ring::attach(mem.clone(), EVENT_RING_BASE, EVENT_BYTES, EVENT_SLOTS)
        .expect("the event ring")
        .into_consumer();
    Client { sender, number, endpoint, mem, ring }
}

impl Client {
    pub fn call(&self, stack: &mut Stack<FakeSys>, now: u64, op: u8, body: &[u8]) -> Answer {
        call(stack, now, self.sender, self.number, op, body)
    }

    /// Everything in the event ring now.
    pub fn events(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        let n = self.ring.available().expect("the ring");
        for i in 0..n {
            let mut raw = [0u8; EVENT_BYTES];
            self.ring.slot_read(i, &mut raw).expect("slot");
            out.push(Event::decode(&raw).expect("an event of the contract"));
        }
        let _ = self.ring.consume(n).expect("consume");
        out
    }

    /// The client goes to sleep on its event ring: `true` = nothing there.
    pub fn sleep(&mut self) -> bool {
        self.ring.sleep_arm().expect("the ring")
    }

    /// `UDP_BIND` on `local` with 4 KiB rings.
    pub fn bind(&self, stack: &mut Stack<FakeSys>, local: WireAddr) -> Answer {
        let body = BindBody { addr: local, rx_log2: 12, tx_log2: 12 }.encode();
        self.call(stack, 0, wire::OP_UDP_BIND, &body)
    }
}

/// The client's two record rings of a UDP socket object.
pub struct UdpClient {
    pub rx: Consumer<Rc<ObjectMem>>,
    pub tx: Producer<Rc<ObjectMem>>,
    pub view: Rc<ObjectMem>,
}

impl UdpClient {
    pub fn of(stack: &Stack<FakeSys>, moved: Moved) -> Self {
        let Moved::Udp(id) = moved else { panic!("UDP_BIND moves the socket object") };
        let id: UdpId = id;
        let view = Rc::new(stack.engine().udp_object(id).expect("object").peer_view());
        let (rx_at, tx_at, _) = udp_object(12, 12, HEADER_BYTES).expect("layout");
        let ring =
            |at| Ring::attach(view.clone(), at, UDP_SLOT_BYTES, udp_ring_slots(12)).expect("ring");
        Self { rx: ring(rx_at).into_consumer(), tx: ring(tx_at).into_producer(), view }
    }

    pub fn send(&mut self, to: WireAddr, payload: &[u8]) {
        let _ = records::push(&mut self.tx, to, payload).expect("push");
    }

    pub fn recv(&mut self) -> Option<(WireAddr, Vec<u8>)> {
        let mut out = vec![0u8; UDP_PAYLOAD_MAX];
        match records::pop(&mut self.rx, &mut out).expect("ring") {
            Popped::Record { addr, len, .. } => Some((addr, out[..len].to_vec())),
            _ => None,
        }
    }
}

/// Runs the hook until it parks (bounded); returns the passes it took.
pub fn settle(stack: &mut Stack<FakeSys>, now: u64) -> u32 {
    for passes in 1..200 {
        if netstackd::drained(stack, now) == AfterDrain::Park {
            return passes;
        }
    }
    panic!("the stack never parked");
}

// ----- the driver ------------------------------------------------------------------------

/// The kernel's service id of the Net plane's declared driver.
pub fn driver_id() -> u64 {
    nexus_abi::service_id_from_name(b"virtionetd")
}

/// Node A of the 2-VM harness (`tools/os2vm.sh` `A_MAC`): the declared static profile.
pub const NODE_A: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x0a];
/// A NIC nobody declared: DHCP.
pub const OTHER_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// A driver frame `['N','D',1,op]`.
pub fn nd(op: u8) -> [u8; 4] {
    [b'N', b'D', 1, op]
}

/// The mock driver's side of a device object.
pub struct Wire {
    pub side: DriverSide<Rc<ObjectMem>>,
    /// The object as the device sees it (frames are read and written here, not copied by us).
    pub mem: Rc<ObjectMem>,
}

impl Wire {
    /// Frames the stack queued, read out of their buffers; every buffer is given back.
    pub fn sent(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Ok(Some(d)) = self.side.tx_take() {
            let at = self.side.buffer_at(d.buffer).expect("buffer") + usize::from(d.offset);
            let mut frame = vec![0u8; usize::from(d.len)];
            self.mem.read(at, &mut frame);
            out.push(frame);
            self.side.tx_complete(d.buffer, true).expect("complete");
        }
        out
    }

    /// One frame into a lent receive buffer; `false` if the stack lent none.
    pub fn deliver(&mut self, frame: &[u8]) -> bool {
        let Ok(Some(buffer)) = self.side.rx_take() else { return false };
        self.mem.write(self.side.buffer_at(buffer).expect("buffer") + 2, frame);
        let len = u16::try_from(frame.len()).expect("frame");
        self.side.rx_complete(buffer, Some((2, len))).expect("rx complete");
        true
    }
}

/// Runs the stack against the scripted peers on `wire` (the DHCP server, which names itself the
/// name server; the name server only when `names`) until `done` (bounded); idle turns jump the
/// clock to the stack's deadline. Returns the clock.
pub fn run_peers(
    stack: &mut Stack<FakeSys>,
    wire: &mut Wire,
    mut now: u64,
    names: bool,
    mut done: impl FnMut(&Stack<FakeSys>) -> bool,
) -> u64 {
    use nexus_net_os::scripted::{dhcp_reply, name_server_reply};
    for _ in 0..2_000 {
        settle(stack, now);
        if done(stack) {
            return now;
        }
        let mut moved = false;
        for frame in wire.sent() {
            moved = true;
            let reply = dhcp_reply(&frame, true)
                .or_else(|| names.then(|| name_server_reply(&frame)).flatten());
            if let Some(reply) = reply.filter(|r| !r.is_empty()) {
                assert!(wire.deliver(&reply), "the stack lent no receive buffer");
            }
        }
        if !moved {
            let next = stack.next_deadline().expect("idle with no deadline: it would park forever");
            stack.deadline_taken();
            now = now.max(next) + 1;
        }
    }
    panic!("the stack did not get there");
}

/// The stack attached to a DHCP-profile device and leased by the scripted server.
pub fn leased(stack: &mut Stack<FakeSys>) -> (Wire, u64) {
    let mut wire = attach(stack, 100, OTHER_MAC);
    let now = run_peers(stack, &mut wire, 0, false, |s| s.engine().addr(CABLE).is_some());
    (wire, now)
}

/// Makes a device object as the driver does and registers it under `cap` (as if it moved).
pub fn device(stack: &mut Stack<FakeSys>, cap: Cap, mac: [u8; 6]) -> Wire {
    let geo = NetGeometry { buf_count: 64, head_room: 16, tail_room: 0, mtu: 1500, mac };
    let len = object_bytes(64).expect("layout");
    let object = SharedObject::new(len).expect("object");
    let mem = Rc::new(object.peer_view());
    let side = DriverSide::create(mem.clone(), geo).expect("create");
    side.set_link(LINK_UP);
    stack.sys_mut().objects.insert(cap, object);
    stack.sys_mut().lens.insert(cap, len);
    Wire { side, mem }
}

/// One driver frame from `sender` with its moved capability.
pub fn device_frame(
    stack: &mut Stack<FakeSys>,
    sender: u64,
    op: u8,
    cap: Option<Cap>,
) -> netstackd::Outcome {
    stack.on_request(0, Incoming { sender, frame: &nd(op), cap })
}

/// The three frames of `ATTACH` as the driver sends them; `base` names its capabilities
/// (object, reply inbox, doorbell = `base`, `base + 1`, `base + 2`).
pub fn attach(stack: &mut Stack<FakeSys>, base: Cap, mac: [u8; 6]) -> Wire {
    attach_as(stack, driver_id(), base, mac)
}

/// [`attach`] by another of the plane's drivers.
pub fn attach_as(stack: &mut Stack<FakeSys>, driver: u64, base: Cap, mac: [u8; 6]) -> Wire {
    let wire = device(stack, base, mac);
    let first = device_frame(stack, driver, OP_ATTACH, Some(base));
    assert!(first.cap_taken && first.reply.is_none(), "frame 1 has no answer");
    assert_eq!(wire.side.stack_state(), STATE_ATTACHED);
    let second = device_frame(stack, driver, OP_NOTIFY, Some(base + 1));
    let reply = second.reply.expect("frame 2 is answered");
    assert!(!second.cap_taken);
    assert_eq!(reply.bytes(), [b'N', b'D', 1, 0x82, 0, 0, 0, 0]);
    assert_eq!(reply.moved, Moved::DeviceNotify);
    let third = device_frame(stack, driver, OP_RING, Some(base + 2));
    assert!(third.cap_taken && third.reply.is_none(), "frame 3 has no answer");
    assert!(stack.sys().notified.contains(&(base + 2)), "one notify on the new doorbell");
    wire
}
