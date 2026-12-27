// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The modelled chip between the model's air and the stack's device ring. It does what a
//! chip's driver does with the desk's actions, under the system's clock: the time is handed in, and
//! what is due is run in the order it would have happened, however late the process was woken.
//!
//! The ring's side is every WiFi driver's (`wlan_driver::port`).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/card.rs

use alloc::string::String;
use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::netring::shell::Passed;
use nexus_driverkit::shared_ring::RingError;
use nexus_wlan::regulatory::Country;
use nexus_wlan::station::{Radio as Can, Station};
use nexus_wlan_model::air::World;
use nexus_wlan_model::net::ROUTER_MAC;
use wlan_driver::desk::Desk;
use wlan_driver::port::{Port, Sender, Stats, HEAD};

use crate::networks;

struct Air<'a>(&'a mut World<Desk>);

impl Sender for Air<'_> {
    /// The air takes every frame.
    fn room(&mut self) -> bool {
        true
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
}

impl<M: SharedMem + Clone> Card<M> {
    /// Makes the ring in `mem` (see [`Port::new`]) and puts the access points on the air at `now`.
    pub fn new(mem: M, name: &'static str, now: u64) -> Result<Card<M>, RingError> {
        let can = Can { window: 64, asks: true, country: Some(Country(*b"DE")), ..Can::default() };
        let desk = Desk::new(name, Station::new(can));
        let mut world = World::new(desk, networks::in_reach(), now);
        world.now = now;
        Ok(Card { port: Port::new(mem, world.radio.address())?, world })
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
        self.port.sleep_arm(true)
    }
}
