// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's link machine — `phy::Phy` and `mdio::Mdio` driven from the loop's ONE
//! `Device` deadline (an MDIO busy poll 100 us after the command, the PHY's backoff while down,
//! and while up a silence deadline at the last received descriptor + 3 s, which slides with
//! every frame and so never comes due on a link with traffic). It is the only writer of the
//! device ring's link word (RFC-0105 §1): on up the MAC's global control gets speed and duplex
//! and nothing else, the generation (bits 1..=7) counts every 0 -> 1, bits 8.. carry the speed;
//! on down or gone the word is 0 and the generation is kept for the next up.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/device.rs (`the_generation_counts_every_link_up`,
//!   `an_up_link_with_traffic_arms_no_deadline`, `link_down_returns_frames_unsent`)

use nexus_abi::SharedMem;
use nexus_driverkit::netring::{DriverSide, LINK_UP};
use nexus_hal::Bus;

use crate::mdio::{Mdio, Poll, POLL_NS};
use crate::phy::{Event, Next, Outcome, Phy, SILENCE_NS};
use crate::regs::{global_control, Speed, MAC_GLOBAL_CONTROL};

/// The generation's bits in the link word (bits 1..=7), counted mod 128.
pub const GENERATION_MASK: u8 = 0x7f;

/// The link word of an up link: [`LINK_UP`], the generation in bits 1..=7, Mbit/s from bit 8.
pub const fn link_word(generation: u8, speed: Speed) -> u32 {
    LINK_UP | ((generation & GENERATION_MASK) as u32) << 1 | speed.mbit() << 8
}

/// What the machine waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// Not begun (the MAC is not running) or closed.
    Idle,
    /// An MDIO transaction: read its busy bit at `at`.
    Mdio { at: u64 },
    /// The PHY machine's wait (backoff, the restart's settle) ends at `at`.
    Timer { at: u64 },
    /// The link is up: read the status once when nothing was received for `SILENCE_NS`.
    Quiet,
}

/// The PHY, its MDIO transaction and the published link.
pub(super) struct Link {
    phy: Phy,
    mdio: Mdio,
    wait: Wait,
    up: bool,
    generation: u8,
    /// The last received descriptor while up, or the moment the link went (or was read) up.
    last_rx: u64,
}

impl Link {
    pub(super) const fn new(phy_addr: u8) -> Self {
        Link {
            phy: Phy::new(phy_addr),
            mdio: Mdio::new(),
            wait: Wait::Idle,
            up: false,
            generation: 0,
            last_rx: 0,
        }
    }

    /// Whether the published word says up.
    pub(super) const fn up(&self) -> bool {
        self.up
    }

    /// The generation of the last up edge (kept while down).
    pub(super) const fn generation(&self) -> u8 {
        self.generation
    }

    /// A descriptor came back from the wire: the up link's silence starts again.
    pub(super) fn heard(&mut self, now: u64) {
        self.last_rx = self.last_rx.max(now);
    }

    /// The machine's next absolute deadline.
    pub(super) const fn deadline(&self) -> Option<u64> {
        match self.wait {
            Wait::Idle => None,
            Wait::Mdio { at } | Wait::Timer { at } => Some(at),
            Wait::Quiet => Some(self.last_rx.saturating_add(SILENCE_NS)),
        }
    }

    /// The MAC runs: probe the PHY.
    pub(super) fn begin<B: Bus, M: SharedMem + Clone>(
        &mut self,
        bus: &B,
        ring: &DriverSide<M>,
        now: u64,
    ) -> Option<Event> {
        let outcome = self.phy.begin();
        self.apply(bus, ring, now, outcome)
    }

    /// The deadline's step, when it is due; returns the edge it published, if any.
    pub(super) fn step<B: Bus, M: SharedMem + Clone>(
        &mut self,
        bus: &B,
        ring: &DriverSide<M>,
        now: u64,
    ) -> Option<Event> {
        if !self.deadline().is_some_and(|at| at <= now) {
            return None;
        }
        let outcome = match self.wait {
            Wait::Mdio { .. } => match self.mdio.poll(bus) {
                Poll::Busy => {
                    self.wait = Wait::Mdio { at: now.saturating_add(POLL_NS) };
                    return None;
                }
                done => self.phy.on_mdio(done),
            },
            Wait::Timer { .. } => self.phy.on_wait(),
            Wait::Quiet => self.phy.on_silence(),
            Wait::Idle => return None,
        };
        self.apply(bus, ring, now, outcome)
    }

    /// The device is closed: the word is 0, nothing is waited for.
    pub(super) fn close<M: SharedMem + Clone>(&mut self, ring: &DriverSide<M>) {
        self.wait = Wait::Idle;
        if self.up {
            self.up = false;
            ring.set_link(0);
        }
    }

    fn apply<B: Bus, M: SharedMem + Clone>(
        &mut self,
        bus: &B,
        ring: &DriverSide<M>,
        now: u64,
        mut outcome: Outcome,
    ) -> Option<Event> {
        let mut edge = None;
        loop {
            if let Some(event) = outcome.event {
                self.publish(bus, ring, event);
                edge = Some(event);
            }
            match outcome.next {
                Next::Mdio(op) => {
                    if self.mdio.start(bus, op) {
                        self.wait = Wait::Mdio { at: now.saturating_add(POLL_NS) };
                        return edge;
                    }
                    // Unreachable by construction (a transaction ends before the machine asks
                    // for the next); taken as a PHY that does not answer, which ends in a wait.
                    outcome = self.phy.on_mdio(Poll::TimedOut);
                }
                Next::Wait { ns } => {
                    self.wait = Wait::Timer { at: now.saturating_add(ns) };
                    return edge;
                }
                Next::Quiet => {
                    self.last_rx = now;
                    self.wait = Wait::Quiet;
                    return edge;
                }
            }
        }
    }

    /// The only writes of the link word.
    fn publish<B: Bus, M: SharedMem + Clone>(
        &mut self,
        bus: &B,
        ring: &DriverSide<M>,
        event: Event,
    ) {
        match event {
            Event::Up { speed, full_duplex } => {
                bus.write(
                    MAC_GLOBAL_CONTROL,
                    global_control(bus.read(MAC_GLOBAL_CONTROL), speed, full_duplex),
                );
                if !self.up {
                    self.generation = self.generation.wrapping_add(1) & GENERATION_MASK;
                    self.up = true;
                }
                ring.set_link(link_word(self.generation, speed));
            }
            Event::Down | Event::Gone { .. } => {
                if self.up {
                    self.up = false;
                    ring.set_link(0);
                }
            }
        }
    }
}
