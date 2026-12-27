// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The through-test's wire: the mock driver of each engine, two engines on one wire, the
//! simulated clock, the scripted DHCP server (and, in `resolve`, a scripted name server).

use std::collections::VecDeque;
use std::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::{
    object_bytes, DriverSide, NetGeometry, LINK_UP, STATE_ATTACHED, STATE_DOWN,
};
use nexus_net::wire::WireAddr;
use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::engine::{Engine, EngineEvent, NicId};
use nexus_net_os::store::{DeviceObject, ObjectMem, SharedObject};
use nexus_net_os::udp::UdpId;

pub(crate) const MIB: u64 = 1 << 20;
pub(crate) const A_IP: [u8; 4] = [10, 0, 0, 1];
pub(crate) const B_IP: [u8; 4] = [10, 0, 0, 2];
use nexus_net_os::scripted::{name_server_reply, DhcpScript};
pub(crate) use nexus_net_os::scripted::{LEASED, SERVER};

pub(crate) fn stat(ip: [u8; 4]) -> AddrProfile {
    AddrProfile::Static { addr: ip, prefix: 24, gateway: Some(SERVER) }
}

/// The mock driver of one engine: its side of the device ring over the object's peer view.
pub(crate) struct Driver {
    pub(crate) side: DriverSide<Rc<ObjectMem>>,
    pub(crate) mem: Rc<ObjectMem>,
    pub(crate) inbox: VecDeque<Vec<u8>>,
}

impl Driver {
    pub(crate) fn attach(engine: &mut Engine, mac: u8, profile: AddrProfile) -> Self {
        Self::attach_nic(engine, NicId::FIRST, mac, profile)
    }

    pub(crate) fn attach_nic(
        engine: &mut Engine,
        nic: NicId,
        mac: u8,
        profile: AddrProfile,
    ) -> Self {
        let geo = NetGeometry {
            buf_count: 64,
            head_room: 12,
            tail_room: 0,
            mtu: 1500,
            mac: [2, 0, 0, 0, 0, mac],
        };
        let obj = SharedObject::new(object_bytes(64).expect("layout")).expect("object");
        let mem = Rc::new(obj.peer_view());
        let side = DriverSide::create(mem.clone(), geo).expect("create");
        side.set_link(LINK_UP | 1000 << 8);
        engine.attach(nic, DeviceObject::new(obj), profile, 0).expect("attach");
        assert_eq!(side.stack_state(), STATE_ATTACHED | STATE_DOWN, "until the switch is said");
        // The harness plays the configuration role: the link is up, so the DHCP unit runs.
        assert_eq!(engine.dhcp_resume(nic, 0), profile == AddrProfile::Dhcp);
        Self { side, mem, inbox: VecDeque::new() }
    }

    /// Frames the stack queued, read out of their buffers (the device's DMA, not a stack copy).
    pub(crate) fn sent(&mut self) -> Vec<Vec<u8>> {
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

    /// Delivers queued frames into receive buffers while the stack lent any.
    pub(crate) fn deliver(&mut self) {
        while let Some(frame) = self.inbox.front() {
            let Ok(Some(buffer)) = self.side.rx_take() else { return };
            self.mem.write(self.side.buffer_at(buffer).expect("buffer") + 2, frame);
            let len = u16::try_from(frame.len()).expect("frame");
            self.side.rx_complete(buffer, Some((2, len))).expect("rx complete");
            self.inbox.pop_front();
        }
    }
}

/// Two engines on one wire, a simulated clock, an optional DHCP server on the wire.
pub(crate) struct Net {
    pub(crate) a: Engine,
    pub(crate) b: Engine,
    pub(crate) da: Driver,
    pub(crate) db: Driver,
    pub(crate) now: u64,
    pub(crate) events: [Vec<EngineEvent>; 2],
    pub(crate) dhcp: bool,
    /// The DHCP server's script when it is not the home network serving (`link`'s tests).
    pub(crate) script: Option<DhcpScript>,
    /// The scripted wire also plays the name server at [`SERVER`] (ARP and port 53, `resolve`'s
    /// `name_server_reply`), and the DHCP server names it in the lease.
    pub(crate) name_server: bool,
    pub(crate) deny: Option<WireAddr>,
    /// Every destination the engines' admit hook was asked about, in order.
    pub(crate) asked: Vec<WireAddr>,
}

impl Net {
    pub(crate) fn new(pa: AddrProfile, pb: AddrProfile) -> Self {
        let (mut a, mut b) = (Engine::new(1, &[NicId::FIRST]), Engine::new(2, &[NicId::FIRST]));
        let da = Driver::attach(&mut a, 1, pa);
        let db = Driver::attach(&mut b, 2, pb);
        let events = [Vec::new(), Vec::new()];
        Self {
            a,
            b,
            da,
            db,
            now: 0,
            events,
            dhcp: false,
            script: None,
            name_server: false,
            deny: None,
            asked: Vec::new(),
        }
    }

    /// One round: both turns, the wire. `true` = something moved.
    pub(crate) fn step(&mut self) -> bool {
        let (deny, asked) = (self.deny, &mut self.asked);
        let mut admit = |_: UdpId, to: WireAddr| {
            asked.push(to);
            Some(to) != deny
        };
        let [ea, eb] = &mut self.events;
        let pa = self.a.turn(self.now, &mut admit, &mut |e| ea.push(e));
        let pb = self.b.turn(self.now, &mut admit, &mut |e| eb.push(e));
        let mut moved = pa.any() || pb.any();
        for frame in self.da.sent() {
            moved = true;
            let script = self.script.unwrap_or(DhcpScript::home(self.name_server));
            let scripted = self.dhcp.then(|| script.reply(&frame)).flatten();
            let scripted =
                scripted.or_else(|| self.name_server.then(|| name_server_reply(&frame)).flatten());
            match scripted {
                // An empty reply: the scripted wire swallowed the frame (a silent server).
                Some(reply) if reply.is_empty() => {}
                Some(reply) => self.da.inbox.push_back(reply),
                None => self.db.inbox.push_back(frame),
            }
        }
        for frame in self.db.sent() {
            moved = true;
            self.da.inbox.push_back(frame);
        }
        self.da.deliver();
        self.db.deliver();
        moved
    }

    /// Steps until `done`; idle rounds jump the clock to the earliest deadline.
    pub(crate) fn run(&mut self, max: usize, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..max {
            if done(self) {
                return;
            }
            if self.step() {
                self.now += 10_000;
                continue;
            }
            let next =
                [self.a.next_deadline_ns(), self.b.next_deadline_ns()].into_iter().flatten().min();
            let next = next.expect("idle with no deadline: the stack would park forever");
            self.now = self.now.max(next) + 1;
        }
        assert!(done(self), "not done after {max} rounds");
    }
}
