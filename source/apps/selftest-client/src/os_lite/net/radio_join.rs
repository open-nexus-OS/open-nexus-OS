// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The machine's second network device, a radio, from the outside (TASK-0249 P3,
//! RFC-0137): what a program of the system sees of a network that somebody joined. The harness
//! joins nothing and may not know the radio's driver (`radio deny`): on the `wlan-sim` lanes it
//! waits until the radio's interface has an address — a user joined on Settings' page, or the
//! machine knew the network from the boot before —, sends an echo through it to its router, ends
//! the cable's driver (the default way moves to the radio and back), has the radio look around while
//! echoes go through it (the longest wait is the hole a scan makes), ends the radio's and in the
//! same moment the cable's (the apps ask the stack for a driver that is dead before the stack
//! knows; the radio comes back joined, without a user) and has the network's access points fall silent for a while (it
//! joins again once they return). Every wait ends by the stack's event or the FAIL witness.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the QEMU lanes `just ci-os-wlan-sim`, whose checker
//!   (`scripts/check-wlan-sim.sh`) judges the services' own lines in order

extern crate alloc;

use alloc::format;
use nexus_driverkit::netring::control;
use nexus_net::client::CallError;
use nexus_net::layout::{event, Event, PING_LOST, SESSION_SOCK};
use nexus_net::wire::{if_state, medium, status, IfInfo};
use nexus_service_topology::slots::selftest_client::{VIRTIONETD, WLANSIMD};

use super::icmp_ping::icmp_ping_probe;
use super::Net;
use crate::markers::{self as m, emit_line};
use crate::os_lite::probes::pinched_restart::restart_count;
use crate::os_lite::probes::wlan_restart::died;

const CABLE: u8 = 0;
const RADIO: u8 = 1;
/// The FAIL witness of the join: a user on the lane logs in, opens Settings and types.
const JOIN_MS: u64 = 300_000;
/// Of one edge after a driver's end: init's backoff, its start, the join, the lease.
const EDGE_MS: u64 = 60_000;
/// The echo that rings a dead driver's bell: its number, and when the stack forgets it.
const RING: u32 = 0x5249;
const RING_MS: u32 = 500;
/// The address behind the simulated access point whose echo is the word for its silence: the
/// router's network, host 2 (`nexus_wlan_model::net::SWITCH`). The silence starts two seconds
/// after the word and lasts twenty (`wlansimd`'s `card::{SILENT_IN, SILENT_FOR}`).
const SWITCH_HOST: u8 = 2;
const SILENCE_OVER_MS: u64 = 22_000;
/// The address whose echo is the word for a look around, answered when that is over: host 3
/// (`nexus_wlan_model::net::LOOK`). Its number (`LOOK_NUMBER`; another one is answered at once),
/// and how long a scan may take while joined.
const LOOK_HOST: u8 = 3;
const LOOK: u32 = 0x4C4F;
const LOOK_MS: u32 = 30_000;
/// Between an answer and the next echo, and the longest an echo may wait for the radio's way home
/// (RFC-0136: away for 150 ms at most, and what the machine adds).
const PACE_MS: u64 = 10;
const HOLE_US: u64 = 250_000;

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
    match looks_around(net) {
        Some(hole) => {
            let marker = if hole.us <= HOLE_US {
                m::M_SELFTEST_WLAN_SIM_SCAN_OK
            } else {
                m::M_SELFTEST_WLAN_SIM_SCAN_FAIL
            };
            emit_line(&format!("{marker} ({hole})"));
        }
        None => emit_line(&format!("{} (lost)", m::M_SELFTEST_WLAN_SIM_SCAN_FAIL)),
    }
    emit_line(if radio_returns(net) {
        m::M_SELFTEST_WLAN_SIM_RESTART_OK
    } else {
        m::M_SELFTEST_WLAN_SIM_RESTART_FAIL
    });
    match radio_heals(net) {
        Some(ms) => emit_line(&format!("{} (after_ms={ms})", m::M_SELFTEST_WLAN_SIM_BACK_OK)),
        None => emit_line(m::M_SELFTEST_WLAN_SIM_BACK_FAIL),
    }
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

/// The longest wait for an echo's answer while the radio looked around, and where it went.
#[derive(Clone, Copy, Default)]
struct Hole {
    us: u64,
    /// How long the stack had the request, before anything was sent.
    call_us: u64,
    /// The stack's own measurement, from its sending to the answer's arrival.
    round_us: u32,
    /// Which echo it was, of how many; when it was sent (the clock of the `chain` lines).
    echo: u32,
    of: u32,
    at_us: u64,
}

impl core::fmt::Display for Hole {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Hole { us, call_us, round_us, echo, of, at_us } = self;
        let ms = us / 1_000;
        write!(
            f,
            "hole_ms={ms} call_us={call_us} round_us={round_us} echo={echo}/{of} t_us={at_us}"
        )
    }
}

/// The radio looks for other networks while it is in this one: one echo behind the other goes to
/// the router until the scan is over. `None` = an echo was lost, or the scan never ended.
fn looks_around(net: &mut Net) -> Option<Hole> {
    let clock = || nexus_abi::nsec().ok().map(|ns| ns / 1_000);
    let radio = net.session.if_info_of(RADIO).ok().filter(bound)?;
    let mut look = radio.gateway;
    look[3] = LOOK_HOST;
    let echo = |e: &Event| e.sock == SESSION_SOCK && e.kind == event::PING;
    // The stack asks the network for one unknown address a second, and holds every echo behind
    // the one that waits for it. The word's address is known before anything is measured.
    net.session.ping(look, LOOK - 1, LOOK_MS).ok()?;
    net.wait_for(u64::from(LOOK_MS), |e| echo(e) && e.a == LOOK - 1)
        .filter(|known| known.b != PING_LOST)?;
    net.session.ping(look, LOOK, LOOK_MS).ok()?;
    let (mut longest, mut number) = (Hole::default(), LOOK);
    loop {
        number += 1;
        let at_us = clock()?;
        net.session.ping(radio.gateway, number, LOOK_MS).ok()?;
        let call_us = clock()?.saturating_sub(at_us);
        let answer = loop {
            let answer = net.wait_for(u64::from(LOOK_MS), echo)?;
            if answer.a == LOOK || answer.a == number {
                break answer;
            }
        };
        if answer.b == PING_LOST {
            return None;
        }
        let us = clock()?.saturating_sub(at_us);
        longest.of = number - LOOK;
        if us > longest.us {
            longest = Hole { us, call_us, round_us: answer.b, echo: longest.of, at_us, ..longest };
        }
        let over = |e: &Event| echo(e) && e.a == LOOK;
        if answer.a == LOOK || net.wait_for(PACE_MS, over).is_some_and(|e| e.b != PING_LOST) {
            return Some(longest);
        }
    }
}

/// The radio's driver ends: init starts one other, which joins the known network by itself.
///
/// Nobody tells the stack of the end. The cable's driver ends behind it, and that the stack hears
/// at once: every app reads the network's level and asks who drives the radio, while its driver is
/// dead and still held. An app that holds another one's number must hear that there is none; on
/// the board (2026-12-28) it heard nothing and the desktop stood still.
fn radio_returns(net: &mut Net) -> bool {
    let before = restart_count("wlansimd");
    let crash = control::request(control::OP_SELFTEST_CRASH);
    let gone = nexus_ipc::exchange::send_request(WLANSIMD.send, &crash).is_ok()
        && died(WLANSIMD.send)
        && ends(net, VIRTIONETD.send, CABLE)
        && level(net, RADIO, |info| !bound(info), EDGE_MS).is_some();
    let back = level(net, RADIO, bound, EDGE_MS);
    let cable = level(net, CABLE, bound, EDGE_MS);
    gone && back.is_some_and(|radio| answers(net, &radio))
        && cable.is_some_and(|cable| answers(net, &cable))
        && restart_count("wlansimd") == before + 1
}

/// The network falls silent: the address goes with it. Its access points return: the radio joins
/// again and has its lease. The time from their return to the lease, in milliseconds.
fn radio_heals(net: &mut Net) -> Option<u64> {
    let mut switch = net.session.if_info_of(RADIO).ok().filter(bound)?;
    switch.gateway[3] = SWITCH_HOST;
    if !answers(net, &switch) {
        return None;
    }
    let word = nexus_abi::nsec().ok()?;
    level(net, RADIO, |info| !bound(info), EDGE_MS)?;
    let back = level(net, RADIO, bound, EDGE_MS)?;
    let ms = nexus_abi::nsec().ok()?.saturating_sub(word) / 1_000_000;
    // An address before the silence was over is not this network's return.
    let after = ms.checked_sub(SILENCE_OVER_MS)?;
    (answers(net, &back) && leads(net, CABLE)).then_some(after)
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
