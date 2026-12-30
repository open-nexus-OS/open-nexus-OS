// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the stack's turn and its park decision — the service loop's drained hook
//! (`build/agents/arch-net-package-2026-12-09.md` Decision 3, RFC-0125's consumer rule). One
//! turn: (1) the engine applies every socket's client words, the UDP records and the device's
//! done rings, (2) polls every interface (≤ 8 rounds), (3) publishes heads, leases, records and
//! buffers; then the stack turns what was raised into session events, runs its own give-ups,
//! wakes the driver and the sessions. (4) Progress → `Again`; else arm, re-check, `Park`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/contract/sockets.rs` (`the_stack_parks_only_after_arming_every_session`,
//!   the give-up by the deadline alone), `tests/contract/attach.rs`
//!
//! INVARIANTS:
//! - No yield, no periodic timer: the hook returns `Park` or `Again`; the only clock is the
//!   `now` it is given and the one deadline `Stack::next_deadline`.
//! - Before `Park`: every session's `stack_need_kick` is armed, the engine's rings are armed
//!   (`sleep_arm`), and ONE more turn re-read every TCP socket's client words after that.
//!   A word changed later finds the kick word set; a frame queued later finds need-wake set.
//! - A client reaches only its own sockets here: the admit hook resolves a UDP socket to its
//!   owner by the reverse index; events go to the owner's ring only.

use nexus_abi::shared_mem::SharedMem;
use nexus_ipc::service_loop::AfterDrain;
use nexus_net::layout::{event, tcp as word};
use nexus_net::wire::{status, WireAddr};
use nexus_net_os::engine::NicId;
use nexus_net_os::store::TcpObject;
use nexus_net_os::udp::UdpId;
use nexus_net_os::TcpState;

use super::authz;
use super::budget::{self, Object};
use super::events::ev;
use super::ifaces::CABLE;
use super::observability;
use super::state::{Owner, Phase, Place, Session, Sock, Stack, Sys};

/// The service loop's drained hook: once per wake, last before the park decision.
pub fn drained<K: Sys>(stack: &mut Stack<K>, now: u64) -> AfterDrain {
    stack.engine.sleep_disarm();
    if stack.turn(now) {
        return AfterDrain::Again;
    }
    for session in &stack.sessions {
        session.events.arm_kick();
    }
    if !stack.engine.sleep_arm() {
        return AfterDrain::Again;
    }
    // The re-check: the engine's arm covers the device rings, `lo` and the UDP record rings;
    // a TCP socket's client words are covered by the kick word armed above, so they are read
    // once more AFTER it was armed.
    if stack.turn(now) {
        stack.engine.sleep_disarm();
        return AfterDrain::Again;
    }
    AfterDrain::Park
}

impl<K: Sys> Stack<K> {
    /// One turn at `now`; `true` = something moved (run again before parking).
    pub fn turn(&mut self, now: u64) -> bool {
        // Before the engine's events: the link marker precedes the address markers; the
        // role's one read of the link word precedes the turn that sends what it started.
        let bound = |s: &Self| NicId::ALL.map(|n| s.iface_state(n).bound());
        let was_bound = bound(self);
        self.mark_ifaces();
        self.watch_links(now);
        self.settle_routes();
        let mut raised = core::mem::take(&mut self.scratch);
        let progress = {
            let Self { engine, sys, sessions, owners, counters, .. } = self;
            let mut admit = |id: UdpId, to: WireAddr| {
                authz::admit_record(sys, sessions, owners, counters, id, to)
            };
            engine.turn(now, &mut admit, &mut |e| raised.push(e))
        };
        // The frames before what they caused (the ACK's N5 before `net: dhcp bound`).
        self.chain_lines(now);
        for event in raised.drain(..) {
            self.on_engine_event(event);
        }
        self.scratch = raised;
        let mut acted = self.sweep(now);
        for nic in NicId::ALL.into_iter().filter(|n| progress.notify_driver[n.idx()]) {
            if let Some(doorbell) = self.ports[nic.idx()].device.doorbell {
                if !self.sys.notify(doorbell) {
                    self.driver_gone(nic);
                }
            }
        }
        let is_bound = bound(self);
        for nic in NicId::ALL.into_iter().filter(|n| !was_bound[n.idx()] && is_bound[n.idx()]) {
            self.say(nic, &alloc::format!("netstackd: chain N6 bound t_us={}", now / 1000));
        }
        // What this turn learned of the links and addresses, before a client hears of it.
        self.settle_routes();
        acted |= core::mem::take(&mut self.again);
        self.publish_levels(now);
        self.publish_status();
        self.flush_events(now);
        // A socket reset in this turn sends its RST with the next turn's poll.
        progress.any() || acted || self.lingering.iter().any(|l| l.aborted)
    }

    /// The stack's own work after the engine's: the device's levels, closed sockets on their
    /// way out, connect give-ups, dead backlog places; recomputes the stack's own deadline.
    /// `true` = the next turn has work.
    fn sweep(&mut self, now: u64) -> bool {
        self.watch_devices();
        self.sweep_lingering(now);
        // The roles' part of the one deadline: a held lease's expiry while it is the role's.
        let mut next: Option<u64> = self.lease_deadlines(now);
        let mut again = false;
        let mut fold = |at: u64| next = Some(next.map_or(at, |n: u64| n.min(at)));
        for linger in self.lingering.iter().filter(|l| !l.aborted) {
            fold(linger.until);
        }
        let Self { sessions, engine, owners, lingering, counters, .. } = self;
        let dead = |place: &Place| place.phase.done && !place.phase.established;
        for session in sessions.iter_mut() {
            let Session { socks, events, epoch, sender, .. } = session;
            // A fresh place is granted against what the session holds (derived here, then
            // followed place by place within this sweep).
            let replaces = socks
                .iter()
                .flatten()
                .any(|entry| matches!(&entry.sock, Sock::Listener(l) if l.places.iter().any(dead)));
            let mut held =
                if replaces { budget::held(engine, socks, lingering, *sender) } else { 0 };
            for (index, entry) in socks.iter_mut().enumerate() {
                let Some(entry) = entry else { continue };
                match &mut entry.sock {
                    Sock::Tcp(tcp) => match tcp.give_up_at {
                        // The protocol gave up on the handshake (`give_up_ms`).
                        Some(at) if at <= now => {
                            tcp.give_up_at = None;
                            tcp.phase.done = true;
                            let _ = engine.tcp_abort(tcp.r);
                            let timed_out = u32::from(status::TIMED_OUT);
                            if let Some(object) = engine.tcp_object(tcp.r) {
                                object.header().store32(word::ERROR, timed_out);
                            }
                            events.push(ev(event::ERROR, entry.handle, timed_out, 0));
                            again = true;
                        }
                        Some(at) => fold(at),
                        None => {}
                    },
                    // A place that closed before it was established waits for nobody: a fresh
                    // one takes its turn (no object now = the backlog is one short).
                    Sock::Listener(listener) => {
                        let (local, opts) = (listener.local, listener.opts);
                        let wish = (listener.rx_log2, listener.tx_log2);
                        listener.places.retain_mut(|place| {
                            if !dead(place) {
                                return true;
                            }
                            owners.clear_tcp(place.r);
                            held = held.saturating_sub(budget::tcp_above(engine, place.r));
                            let _ = engine.tcp_close(place.r);
                            let which = place.r.which;
                            let sizes = budget::grant_counted(counters, held, wish, Object::Tcp);
                            let fresh = TcpObject::new(sizes.0, sizes.1)
                                .ok()
                                .and_then(|o| engine.tcp_listen(o, local, which, opts).ok());
                            let Some(r) = fresh else { return false };
                            held += budget::above(Object::Tcp, sizes);
                            *place = Place { r, phase: Phase::default() };
                            owners.set_tcp(r, Owner { epoch: *epoch, index: index as u8 });
                            true
                        });
                    }
                    Sock::Udp(_) => {}
                }
            }
        }
        self.own_deadline = next;
        again
    }

    /// The DHCP frames of this turn as the `net-lease` chain's N2 / N5 hops, one line each.
    fn chain_lines(&mut self, now: u64) {
        for nic in NicId::ALL {
            let Some(notes) = self.engine.device(nic).map(|d| d.take_notes()) else { continue };
            for note in notes.iter() {
                self.say(nic, &observability::chain_dhcp(note, now / 1000));
            }
            if notes.lost != 0 {
                self.say(nic, &alloc::format!("netstackd: frame notes lost (n={})", notes.lost));
            }
        }
    }

    /// `SELFTEST: net iface ok` (the cable's; the radio's is `net: iface ok`), once: the device is attached (its header accepted), wired
    /// both ways (the driver holds the stack's notify endpoint, the stack its doorbell) and
    /// its link word says up.
    fn mark_ifaces(&mut self) {
        for nic in NicId::ALL {
            let port = &mut self.ports[nic.idx()];
            let wired = port.device.attached && port.device.doorbell.is_some();
            if port.iface_ok || !wired || !self.engine.device(nic).is_some_and(|d| d.link_up()) {
                continue;
            }
            port.iface_ok = true;
            let due = port.address_due.take();
            self.say(nic, if nic == CABLE { "SELFTEST: net iface ok" } else { "net: iface ok" });
            if let Some(state) = due {
                self.address_lines(nic, &state);
            }
        }
    }

    /// A driver that broke its ring loses the device; sockets live on.
    fn watch_devices(&mut self) {
        for nic in NicId::ALL {
            if self.engine.device(nic).is_some_and(|d| d.broken()) {
                self.lose_device(nic);
                self.say(nic, "netstackd: device closed (the driver broke the ring)");
                self.iface_closed(nic);
            }
        }
    }

    fn lose_device(&mut self, nic: NicId) {
        self.engine.drop_device(nic);
        let device = &mut self.ports[nic.idx()].device;
        device.attached = false;
        if let Some(doorbell) = device.doorbell.take() {
            self.sys.close(doorbell);
        }
        // Its desk goes with it: nobody is introduced to a driver the stack knows gone.
        self.set_desk(nic, None);
    }

    /// The doorbell's peer is gone (RFC-0105 §1 "driver gone and restart": the stack holds
    /// its own SEND half of `DEVICE_NOTIFY`, so the driver's death shows here and nowhere
    /// else): the device is dropped — its lent buffers are never touched again — the DHCP
    /// unit parked, address and sockets kept. The driver's restart attaches a new object.
    fn driver_gone(&mut self, nic: NicId) {
        self.lose_device(nic);
        self.iface_gone(nic);
    }

    /// Rings `nic`'s driver to learn whether it lives; `true` = there is none (its device is
    /// dropped here if one was held).
    pub(crate) fn probe_driver(&mut self, nic: NicId) -> bool {
        match self.ports[nic.idx()].device.doorbell {
            Some(doorbell) if self.sys.notify(doorbell) => false,
            _ => {
                self.driver_gone(nic);
                true
            }
        }
    }

    /// Closed sockets leave once their FIN or RST is out, or their linger is over. A socket
    /// reset here stays for one more turn: its RST leaves with that turn's poll.
    fn sweep_lingering(&mut self, now: u64) {
        let Self { lingering, engine, .. } = self;
        lingering.retain_mut(|linger| {
            if !linger.aborted {
                let quiet = matches!(
                    engine.tcp_state(linger.r),
                    None | Some(TcpState::Closed | TcpState::TimeWait)
                );
                if !quiet {
                    if linger.until <= now {
                        let _ = engine.tcp_abort(linger.r);
                        linger.aborted = true;
                    }
                    return true;
                }
            }
            let _ = engine.tcp_close(linger.r);
            false
        });
    }
}
