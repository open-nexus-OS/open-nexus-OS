// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The machine's second network device, a radio, from the outside (TASK-0249 P3,
//! RFC-0137): what a program of the system sees of a network that somebody joined. The harness
//! joins nothing and may not know the radio's driver (`radio deny`): on the `wlan-sim` lanes it
//! waits until the radio's interface has an address — a user joined on Settings' page, or the
//! machine knew the network from the boot before —, sends an echo through it to its router, ends
//! the cable's driver (the default way moves to the radio and back) and ends the radio's (it comes
//! back joined, without a user). Every wait ends by the stack's event or the FAIL witness.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the QEMU lanes `just ci-os-wlan-sim`, whose checker
//!   (`scripts/check-wlan-sim.sh`) judges the services' own lines in order

use nexus_driverkit::netring::control;
use nexus_net::client::CallError;
use nexus_net::layout::{event, Event, SESSION_SOCK};
use nexus_net::wire::{if_state, medium, status, IfInfo};
use nexus_service_topology::slots::selftest_client::{VIRTIONETD, WLANSIMD};

use super::icmp_ping::icmp_ping_probe;
use super::Net;
use crate::markers::{self as m, emit_line};
use crate::os_lite::probes::pinched_restart::restart_count;

const CABLE: u8 = 0;
const RADIO: u8 = 1;
/// The FAIL witness of the join: a user on the lane logs in, opens Settings and types.
const JOIN_MS: u64 = 300_000;
/// Of one edge after a driver's end: init's backoff, its start, the join, the lease.
const EDGE_MS: u64 = 60_000;
/// The echo that rings a dead driver's bell: its number, and when the stack forgets it.
const RING: u32 = 0x5249;
const RING_MS: u32 = 500;

/// The harness holds no `net.survey`: the stack does not tell it who drives the radio.
pub(crate) fn deny_proof(net: &mut Net) {
    let denied = matches!(net.session.radio(0), Err(CallError::Status(status::DENY)));
    emit_line(if denied { m::M_SELFTEST_RADIO_DENY_OK } else { m::M_SELFTEST_RADIO_DENY_FAIL });
}

/// The `wlan-sim` lanes' last act.
pub(crate) fn radio_proofs() {
    let Some(mut net) = Net::open() else {
        emit_line(m::M_SELFTEST_WLAN_SIM_JOIN_FAIL);
        return;
    };
    let net = &mut net;
    if !joined(net) {
        emit_line(m::M_SELFTEST_WLAN_SIM_JOIN_FAIL);
        return;
    }
    emit_line(m::M_SELFTEST_WLAN_SIM_JOIN_OK);
    emit_line(if default_moves(net) {
        m::M_SELFTEST_WLAN_SIM_DEFAULT_OK
    } else {
        m::M_SELFTEST_WLAN_SIM_DEFAULT_FAIL
    });
    emit_line(if radio_returns(net) {
        m::M_SELFTEST_WLAN_SIM_RESTART_OK
    } else {
        m::M_SELFTEST_WLAN_SIM_RESTART_FAIL
    });
}

/// The radio's interface has an address and its router answers through it; the cable still leads.
fn joined(net: &mut Net) -> bool {
    level(net, RADIO, bound, JOIN_MS).is_some_and(|radio| {
        radio.medium == medium::WLAN && leads(net, CABLE) && answers(net, &radio)
    })
}

/// The cable's driver ends: the radio leads. It is back: the cable leads again.
fn default_moves(net: &mut Net) -> bool {
    let moved = ends(net, VIRTIONETD.send, CABLE) && leads(net, RADIO);
    let back = level(net, CABLE, bound, EDGE_MS);
    moved && leads(net, CABLE) && back.is_some_and(|cable| answers(net, &cable))
}

/// The radio's driver ends: init starts one other, which joins the known network by itself.
fn radio_returns(net: &mut Net) -> bool {
    let before = restart_count("wlansimd");
    let gone = ends(net, WLANSIMD.send, RADIO);
    let back = level(net, RADIO, bound, EDGE_MS);
    gone && back.is_some_and(|radio| answers(net, &radio))
        && restart_count("wlansimd") == before + 1
}

/// Asks the driver of `index` to end and waits until the stack knows. It learns of an end when it
/// rings: an echo to the interface's router is on its way for that, whose answer nobody awaits.
fn ends(net: &mut Net, driver: u32, index: u8) -> bool {
    let Ok(over) = net.session.if_info_of(index) else { return false };
    let crash = control::request(control::OP_SELFTEST_CRASH);
    if nexus_ipc::exchange::send_request(driver, &crash).is_err() {
        return false;
    }
    let _ = net.session.ping(over.gateway, RING, RING_MS);
    level(net, index, |info| !bound(info), EDGE_MS).is_some()
}

fn answers(net: &mut Net, over: &IfInfo) -> bool {
    icmp_ping_probe(net, Some(over)).is_ok()
}

fn leads(net: &mut Net, index: u8) -> bool {
    net.session.if_info().is_ok_and(|info| info.ifindex == index)
}

fn bound(info: &IfInfo) -> bool {
    info.state == if_state::BOUND
}

/// The level of `index` once it is as wanted: read, then again at each of its edges.
fn level(net: &mut Net, index: u8, want: impl Fn(&IfInfo) -> bool, ms: u64) -> Option<IfInfo> {
    let edge = |e: &Event| {
        let of = match e.kind {
            event::ADDR => (e.b >> 16) as u8,
            event::LINK => e.b as u8,
            _ => return false,
        };
        e.sock == SESSION_SOCK && of == index
    };
    loop {
        let info = net.session.if_info_of(index).ok()?;
        if want(&info) {
            return Some(info);
        }
        net.wait_for(ms, edge)?;
    }
}
