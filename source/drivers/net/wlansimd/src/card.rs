// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The modelled chip between the model's air and the stack's device ring. It does what a
//! chip's driver does with the desk's actions, under the system's clock: the time is handed in, and
//! what is due is run in the order it would have happened, however late the process was woken.
//!
//! The ring's side is every WiFi driver's (`wlan_driver::port`). The air has one script of its
//! own: on the word, the home network falls silent for a while and returns ([`SILENT_FOR`]); on
//! another, the radio looks around as if its user had asked, and the word is answered behind it.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3, P4)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/card.rs

use alloc::string::String;
use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::netring::shell::Passed;
use nexus_driverkit::shared_ring::RingError;
use nexus_wlan::regulatory::Country;
use nexus_wlan::station::{Radio as Can, Station};
use nexus_wlan_model::access_point::AccessPoint;
use nexus_wlan_model::air::World;
use nexus_wlan_model::net::ROUTER_MAC;
use wlan_driver::desk::Desk;
use wlan_driver::port::{Port, Sender, Stats, HEAD};

use crate::networks;

struct Air<'a>(&'a mut World<Desk>);

impl Sender for Air<'_> {
    /// The air takes every frame but while a scan has the radio elsewhere: those wait in the ring.
    fn room(&mut self) -> bool {
        !self.0.radio.away()
    }

    fn send(&mut self, ethernet: &[u8]) {
        let (head, payload) = ethernet.split_at(HEAD);
        self.0.send(u16::from_be_bytes([head[12], head[13]]), payload);
    }
}

/// The radio, its air, and the driver's side of the stack's ring.
pub struct Card<M> {
    port: Port<M>,
    world: World<Desk>,
    /// What the air's own script did since the last call of [`Card::said`].
    said: Vec<&'static str>,
    /// The scan somebody on the network asked for began.
    looking: bool,
}

const SECOND: u64 = 1_000_000_000;
/// After the word (an echo to `nexus_wlan_model::net::SWITCH`): how long the answer has to get
/// through, and how long the home network is silent then.
pub const SILENT_IN: u64 = 2 * SECOND;
pub const SILENT_FOR: u64 = 20 * SECOND;

impl<M: SharedMem + Clone> Card<M> {
    /// Makes the ring in `mem` (see [`Port::new`]) and puts the access points on the air at `now`.
    pub fn new(mem: M, name: &'static str, now: u64) -> Result<Card<M>, RingError> {
        let can = Can { window: 64, asks: true, country: Some(Country(*b"DE")), ..Can::default() };
        let desk = Desk::new(name, Station::new(can));
        let mut world = World::new(desk, networks::in_reach(), now);
        world.now = now;
        Ok(Card {
            port: Port::new(mem, world.radio.address())?,
            world,
            said: Vec::new(),
            looking: false,
        })
    }

    /// The script of the air: the word makes every access point of the home network silent for a
    /// while, as a router whose power was cut; it is said when they return.
    fn script(&mut self) {
        let now = self.world.now;
        let mut word = false;
        for point in &mut self.world.points {
            word |= point.behind.as_mut().is_some_and(|net| net.take_word());
            if point.is_back() && !self.said.contains(&"sim ap back") {
                self.said.push("sim ap back");
            }
        }
        if word {
            let home = |point: &&mut AccessPoint| point.config.name == networks::HOME.as_bytes();
            for point in self.world.points.iter_mut().filter(home) {
                point.silent(now + SILENT_IN, now + SILENT_IN + SILENT_FOR);
            }
            self.said.push("sim ap silent (in_ms=2000 for_ms=20000)");
        }
    }

    /// The script's other word (`nexus_wlan_model::net::LOOK`): a scan while joined, as
    /// the user's wish. The answer goes out once it is over, so who asked knows how long it ran.
    fn look(&mut self) {
        let now = self.world.now;
        let asks = |point: &AccessPoint| point.behind.as_ref().is_some_and(|net| net.looks());
        let Some(at) = self.world.points.iter().position(asks) else { return };
        if self.world.radio.scans() {
            self.looking = true;
        } else if !self.looking {
            // Refused so soon behind the last one: asked again at the next pass, until it runs.
            self.desk().user_scan(now);
        } else {
            self.looking = false;
            let point = &mut self.world.points[at];
            if let Some(answer) = point.behind.as_mut().and_then(|net| net.looked()) {
                point.send_data(answer.kind, &answer.payload, answer.all);
            }
        }
    }

    /// The script's lines since the last call.
    pub fn said(&mut self) -> Vec<&'static str> {
        core::mem::take(&mut self.said)
    }

    pub fn desk(&mut self) -> &mut Desk {
        &mut self.world.radio.station
    }

    #[must_use]
    pub fn stats(&self) -> Stats {
        self.port.stats()
    }

    #[must_use]
    pub fn running(&self) -> bool {
        self.world.radio.channel().is_some()
    }

    #[must_use]
    pub fn stack_state(&self) -> u32 {
        self.port.stack_state()
    }

    /// When the next thing happens on the air; `None` = nothing does until somebody asks.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        Some(self.world.due()).filter(|due| *due != u64::MAX)
    }

    /// What the desk did that a radio's driver must not do, since the last call.
    pub fn broken(&mut self) -> Vec<String> {
        core::mem::take(&mut self.world.radio.broken)
    }

    /// One pass: the air up to `now`, the desk's actions, the stack's frames, the air's frames.
    pub fn pass(&mut self, now: u64) -> Result<Passed, RingError> {
        self.port.sleep_disarm();
        self.world.catch_up(now);
        self.script();
        let actions = self.desk().take_actions();
        self.world.carry_out(actions);
        self.look();
        let actions = self.desk().take_actions();
        self.world.carry_out(actions);
        if !self.desk().on() {
            self.world.radio.rest();
        }
        let radio = &self.world.radio;
        let link_up = self.port.follow(radio.port, radio.address());
        let mut notify = self.port.take(&mut Air(&mut self.world))?;
        for (kind, payload) in core::mem::take(&mut self.world.radio.delivered) {
            let to = self.world.radio.address();
            let head = [&to.0[..], &ROUTER_MAC, &kind.to_be_bytes()].concat();
            self.port.deliver([&head[..], &payload].concat());
        }
        notify |= self.port.give()? | link_up.is_some();
        self.world.forget();
        Ok(Passed { notify, link_up: link_up == Some(true), ..Passed::default() })
    }

    /// `true` = nothing is left to do, the process may sleep.
    pub fn sleep_arm(&mut self) -> Result<bool, RingError> {
        // The end of the scan's stop is what it wakes for then, not the frames that wait.
        self.port.sleep_arm(!self.world.radio.away())
    }
}
