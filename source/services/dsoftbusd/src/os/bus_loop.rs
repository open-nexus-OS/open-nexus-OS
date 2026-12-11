// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's ONE loop (RFC-0128 §4, D2.1, D2.9; TASK-0370 P0 service loop): the
//! daemon waits in exactly one place — the ServiceLoop waitset over
//!   - SERVER: the local API (`local_calls::on_request`),
//!   - NET_EVENTS: the netstackd session's event endpoint (a notify source; the drained hook
//!     takes the queued socket events, reads the sockets, pumps sessions and streams, then
//!     parks only on an armed, empty event ring),
//!   - TIMER: the one one-shot of three declared deadline sources:
//!     `transport` (Protocol, slack 1 ms — RFC 9002 §6.1.2 kGranularity: loss time, PTO, ack
//!     delay, pacing, handshake give-up, idle), `discovery` (Protocol, slack 1 s — RFC-0128:
//!     peer TTL, connect backoff), `announce` (Protocol, slack 50 ms — RFC 6762 §8.3/§5.2).
//! No yield, no clock-bound wait, no periodic timer; the address-before-`ADDR` case is the same
//! waitset (an `ADDR` edge wakes the hook). Everything the daemon owns is the one `Bus` value
//! the loop hands its handlers — one thread, no lock.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the loop's decisions are `nexus_ipc::service_loop` (host); the bus's pure parts
//!   host-tested (`tests/`); QEMU: `dsoftbusd: ready`, the os2vm ladder
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::boxed::Box;
use alloc::format;

use dsoftbus_core::discovery::Discovery;
use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, ServiceLoop,
};
use nexus_service_topology::slots::dsoftbusd as topo;

use crate::os::admission::{self, Refusals};
use crate::os::gateway::GatewayState;
use crate::os::identity::Local;
use crate::os::local_api::Pending;
use crate::os::local_calls::{self, Call};
use crate::os::net_io::{AddrChange, Net, DRAIN_PER_PASS};
use crate::os::net_rules::UDP_PAYLOAD_MAX;
use crate::os::observability::{line, logd_append, trace};
use crate::os::sessions::{self, Slot, MAX_SESSIONS};
use crate::os::streams;

/// Lines printed once per boot.
#[derive(Default)]
pub(crate) struct Marks {
    pub(crate) transport: bool,
    pub(crate) auth: bool,
    pub(crate) mux_up: bool,
    pub(crate) mux_data: bool,
}

/// Everything dsoftbusd owns.
pub(crate) struct Bus {
    pub(crate) net: Net,
    /// `None` until the interface's MAC is known.
    pub(crate) me: Option<Local>,
    /// `None` until the interface has an address and the sockets stand.
    pub(crate) disc: Option<Discovery>,
    pub(crate) slots: [Slot; MAX_SESSIONS],
    pub(crate) calls: Pending<Call>,
    pub(crate) gw: GatewayState,
    pub(crate) refusals: Refusals,
    pub(crate) marks: Marks,
    pub(crate) call_seq: u32,
}

/// The kernel's clock (ns); a refused read is 0 (nothing becomes due early on it).
pub(crate) fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

/// Builds the bus and runs the loop; never returns.
pub(crate) fn run() -> ! {
    nexus_abi::service_verdict_arm();
    nexus_log::configure_sink_logd(topo::LOGD.send);
    let net = Net::open();
    let me = net.mac().map(Local::from_mac);
    let mut bus = Box::new(Bus {
        net,
        me,
        disc: None,
        slots: core::array::from_fn(|_| Slot::new()),
        calls: Pending::new(),
        gw: GatewayState::new(),
        refusals: Refusals::default(),
        marks: Marks::default(),
        call_seq: 0,
    });
    // The address level now; every later change is an `ADDR` edge the hook takes.
    on_address(&mut bus, now_ns());
    let _ = nexus_service_entry::ready("dsoftbusd: ready");
    let _ = logd_append(b"dsoftbusd", b"core service log probe: dsoftbusd");
    nexus_abi::service_verdict_flush("dsoftbusd");
    ServiceLoop::new("dsoftbusd", topo::SERVER, local_calls::on_request)
        .with_notifies([NotifySource { recv_slot: topo::NET_EVENTS.recv, on_frame: on_net_wake }])
        .with_deadlines(topo::TIMER, [TRANSPORT, DISCOVERY, ANNOUNCE])
        .on_drained(drained)
        .run(&mut *bus)
}

/// `transport`: the earliest deadline of any session (RFC 9002 §6.1.2: 1 ms granularity).
const TRANSPORT: DeadlineSource<Bus> = DeadlineSource {
    kind: DeadlineKind::Protocol,
    slack_ns: 1_000_000,
    next: |bus| sessions::next_deadline(bus),
    run: |bus, now| sessions::on_deadline(bus, now),
};

/// `discovery`: the earliest peer TTL expiry or backoff end (RFC-0128 §4).
const DISCOVERY: DeadlineSource<Bus> = DeadlineSource {
    kind: DeadlineKind::Protocol,
    slack_ns: 1_000_000_000,
    next: |bus| bus.disc.as_ref().and_then(|d| d.next_deadline().discovery),
    run: |bus, now| admission::on_deadline(bus, now),
};

/// `announce`: the next announce (RFC 6762 §8.3 doubling to the §5.2 refresh point).
const ANNOUNCE: DeadlineSource<Bus> = DeadlineSource {
    kind: DeadlineKind::Protocol,
    slack_ns: 50_000_000,
    next: |bus| bus.disc.as_ref().map(|d| d.next_deadline().announce),
    run: |bus, now| admission::on_deadline(bus, now),
};

/// A wake frame of the event endpoint: the work is the drained hook's.
fn on_net_wake(_bus: &mut Bus, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// Once per wake, last before the park decision: the socket events, the datagrams, the
/// sessions and their streams, the transmissions; then park only on an armed, empty ring.
fn drained(bus: &mut Bus, now: u64) -> AfterDrain {
    let wakes = bus.net.take_wakes();
    if wakes.address {
        on_address(bus, now);
    }
    let mut more = false;
    if wakes.discovery {
        more |= read_discovery(bus, now);
    }
    if wakes.session {
        more |= read_sessions(bus, now);
    }
    pump(bus, now);
    match bus.net.park() {
        AfterDrain::Park if !more => AfterDrain::Park,
        _ => AfterDrain::Again,
    }
}

/// Sessions and streams, then what they owe the wire, then their state changes.
pub(crate) fn pump(bus: &mut Bus, now: u64) {
    sessions::settle(bus, now);
    streams::pump(bus, now);
    sessions::transmit(bus, now);
    sessions::settle(bus, now);
}

/// The address level moved (or is read for the first time).
fn on_address(bus: &mut Bus, now: u64) {
    match bus.net.refresh_address() {
        AddrChange::Up(ip) => {
            trace(&format!("dsoftbusd: local ip {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
            start_discovery(bus, now);
        }
        AddrChange::Moved(ip) => {
            trace(&format!("dsoftbusd: local ip moved {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
            if let Some(d) = bus.disc.as_mut() {
                d.on_address_change(now);
            }
        }
        AddrChange::Lost => line("dsoftbusd: local ip lost (sessions end by their idle timeout)"),
        AddrChange::Unchanged => {}
    }
    if bus.me.is_none() {
        bus.me = bus.net.mac().map(Local::from_mac);
    }
}

/// With an address and an identity: the sockets, then discovery (its first announce is due at
/// once — the `announce` source fires on the next arm).
fn start_discovery(bus: &mut Bus, now: u64) {
    if bus.disc.is_some() {
        return;
    }
    if bus.me.is_none() {
        bus.me = bus.net.mac().map(Local::from_mac);
    }
    let Some(own) = bus.me.as_ref().map(|m| *m.id()) else {
        line("dsoftbusd: no interface identity (no discovery)");
        return;
    };
    if bus.net.bind() {
        bus.disc = Some(Discovery::new(own, now));
    }
}

/// Every announce the discovery socket holds (bounded per pass); `true` = more may wait.
fn read_discovery(bus: &mut Bus, now: u64) -> bool {
    let mut buf = [0u8; UDP_PAYLOAD_MAX];
    for _ in 0..DRAIN_PER_PASS {
        let Some((from, n)) = bus.net.recv_discovery(&mut buf) else { return false };
        admission::on_announce(bus, now, from, &buf[..n]);
    }
    true
}

/// Every datagram the session socket holds (bounded per pass); `true` = more may wait.
fn read_sessions(bus: &mut Bus, now: u64) -> bool {
    let mut buf = [0u8; UDP_PAYLOAD_MAX];
    for _ in 0..DRAIN_PER_PASS {
        let Some((from, n)) = bus.net.recv_session(&mut buf) else { return false };
        sessions::on_datagram(bus, now, from, &buf[..n]);
    }
    true
}
