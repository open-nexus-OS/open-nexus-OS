// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the PHY and the link, over the standard clause-22 registers only (control, status,
//! id, advertisement, partner ability, the two 1000BASE-T registers) — no vendor register, the
//! measured id is a golden of the model, never a condition here. A pure step machine: it asks
//! for one MDIO operation or one wait at a time and reports link edges. While the link is down
//! the status is read with a backoff (250 ms doubling to 2 s); while it is up nothing is read
//! until the driver reports `SILENCE_NS` without a received frame (a pulled cable is silence,
//! the desk's link carries a frame a second) — no polling of an up link (architect 4.7).
//! A PHY that reads all ones or all zeros, or whose MDIO times out, is gone: one `Gone` edge,
//! then the same backoff.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/phy.rs (negotiation, the resolution table, `test_reject_phy_gone`)

use crate::mdio::{Op, Poll};
use crate::regs::Speed;

// Clause-22 registers.
pub const BMCR: u8 = 0;
pub const BMSR: u8 = 1;
pub const ID1: u8 = 2;
pub const ID2: u8 = 3;
pub const ANAR: u8 = 4;
pub const ANLPAR: u8 = 5;
pub const GBCR: u8 = 9;
pub const GBSR: u8 = 10;

/// Control: autonegotiation enable + restart.
pub const BMCR_AN_RESTART: u16 = (1 << 12) | (1 << 9);
/// Control: loopback (the power-on self-test's instrument).
pub const BMCR_LOOPBACK: u16 = 1 << 14;
const BMSR_LINK: u16 = 1 << 2;
const BMSR_AN_COMPLETE: u16 = 1 << 5;
/// Advertisement: selector 802.3, 10/100 half and full, symmetric pause (the stock link runs
/// pause both ways).
pub const ANAR_ADVERTISE: u16 = 0x0001 | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 10);
/// 1000BASE-T control: full duplex advertised.
pub const GBCR_ADVERTISE: u16 = 1 << 9;
/// 1000BASE-T status: the partner advertises full duplex.
const GBSR_PARTNER_1000_FULL: u16 = 1 << 11;

/// The first status read after the restart, and the backoff's floor.
pub const BACKOFF_MIN_NS: u64 = 250_000_000;
/// The backoff's cap while down or gone.
pub const BACKOFF_MAX_NS: u64 = 2_000_000_000;
/// Receive silence on an up link after which the status is read once.
pub const SILENCE_NS: u64 = 3_000_000_000;

/// A link edge for the driver to publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Up {
        speed: Speed,
        full_duplex: bool,
    },
    Down,
    /// The PHY does not answer: `read` = the value that came back (all ones or all zeros), `None`
    /// = the MDIO transaction timed out. A PHY id is no secret; the value names the cause.
    Gone {
        read: Option<u16>,
    },
}

/// What the machine asks for next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Run this MDIO operation, then call `on_mdio` with its result.
    Mdio(Op),
    /// Call `on_wait` after `ns`.
    Wait { ns: u64 },
    /// The link is up: call `on_silence` once nothing was received for `SILENCE_NS`.
    Quiet,
}

/// One step's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub next: Next,
    pub event: Option<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Id1,
    Id2,
    AdvertiseGigabit,
    Advertise,
    Restart,
    /// A status read in flight (`up` = the link was up when it started).
    Status {
        up: bool,
    },
    PartnerGigabit,
    Partner {
        gbsr: u16,
    },
    /// Waiting out a backoff before the next status read (`gone`: before a new probe).
    Backoff {
        gone: bool,
    },
    Up,
}

/// The PHY at one MDIO address and its link.
#[derive(Debug)]
pub struct Phy {
    addr: u8,
    state: State,
    backoff: u64,
    gone: bool,
    id: u32,
}

impl Phy {
    pub const fn new(addr: u8) -> Self {
        Phy { addr, state: State::Id1, backoff: BACKOFF_MIN_NS, gone: false, id: 0 }
    }

    /// The PHY's identifier as read (0 before the probe).
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// `true` while the link is up.
    pub const fn is_up(&self) -> bool {
        matches!(self.state, State::Up)
    }

    /// Begin (or restart, after the MAC's reset): probe the id.
    pub fn begin(&mut self) -> Outcome {
        self.state = State::Id1;
        self.backoff = BACKOFF_MIN_NS;
        self.read(ID1, None)
    }

    /// The MDIO operation the machine asked for has ended.
    pub fn on_mdio(&mut self, result: Poll) -> Outcome {
        let value = match result {
            Poll::Done(value) => value,
            Poll::Busy => return Outcome { next: Next::Wait { ns: 0 }, event: None },
            Poll::TimedOut => return self.lost(None),
        };
        match self.state {
            State::Id1 => match value {
                Some(id1) if answers(id1) => {
                    self.id = u32::from(id1) << 16;
                    self.read(ID2, None)
                }
                _ => self.lost(value),
            },
            State::Id2 => match value {
                Some(id2) if answers(id2) => {
                    self.id |= u32::from(id2);
                    self.gone = false;
                    self.state = State::AdvertiseGigabit;
                    self.write(GBCR, GBCR_ADVERTISE)
                }
                _ => self.lost(value),
            },
            State::AdvertiseGigabit => {
                self.state = State::Advertise;
                self.write(ANAR, ANAR_ADVERTISE)
            }
            State::Advertise => {
                self.state = State::Restart;
                self.write(BMCR, BMCR_AN_RESTART)
            }
            State::Restart => self.backoff_then(false, None),
            State::Status { up } => match value {
                Some(bmsr) if answers(bmsr) => {
                    let linked =
                        bmsr & (BMSR_LINK | BMSR_AN_COMPLETE) == BMSR_LINK | BMSR_AN_COMPLETE;
                    match (up, linked) {
                        (true, true) => self.quiet(None),
                        (true, false) => {
                            self.backoff = BACKOFF_MIN_NS;
                            self.backoff_then(false, Some(Event::Down))
                        }
                        (false, true) => {
                            self.state = State::PartnerGigabit;
                            self.read(GBSR, None)
                        }
                        (false, false) => {
                            self.grow();
                            self.backoff_then(false, None)
                        }
                    }
                }
                _ => self.lost(value),
            },
            State::PartnerGigabit => match value {
                Some(gbsr) if gbsr != 0xffff => {
                    self.state = State::Partner { gbsr };
                    self.read(ANLPAR, None)
                }
                _ => self.lost(value),
            },
            State::Partner { gbsr } => match value {
                Some(lpa) if lpa != 0xffff => match resolve(gbsr, lpa) {
                    Some((speed, full_duplex)) => {
                        self.backoff = BACKOFF_MIN_NS;
                        self.quiet(Some(Event::Up { speed, full_duplex }))
                    }
                    None => {
                        self.grow();
                        self.backoff_then(false, None)
                    }
                },
                _ => self.lost(value),
            },
            // No operation is in flight in these states: a stray completion changes nothing.
            State::Backoff { .. } | State::Up => Outcome { next: self.waiting(), event: None },
        }
    }

    /// The wait the machine asked for has elapsed.
    pub fn on_wait(&mut self) -> Outcome {
        match self.state {
            State::Backoff { gone: true } => {
                self.state = State::Id1;
                self.read(ID1, None)
            }
            State::Backoff { gone: false } => self.read(BMSR, Some(false)),
            _ => Outcome { next: self.waiting(), event: None },
        }
    }

    /// The link is up and nothing was received for `SILENCE_NS`: read the status once.
    pub fn on_silence(&mut self) -> Outcome {
        match self.state {
            State::Up => self.read(BMSR, Some(true)),
            _ => Outcome { next: self.waiting(), event: None },
        }
    }

    fn read(&mut self, reg: u8, status: Option<bool>) -> Outcome {
        if let Some(up) = status {
            self.state = State::Status { up };
        } else if reg == ID1 {
            self.state = State::Id1;
        } else if reg == ID2 {
            self.state = State::Id2;
        }
        Outcome { next: Next::Mdio(Op::Read { phy: self.addr, reg }), event: None }
    }

    fn write(&self, reg: u8, value: u16) -> Outcome {
        Outcome { next: Next::Mdio(Op::Write { phy: self.addr, reg, value }), event: None }
    }

    fn quiet(&mut self, event: Option<Event>) -> Outcome {
        self.state = State::Up;
        Outcome { next: Next::Quiet, event }
    }

    fn backoff_then(&mut self, gone: bool, event: Option<Event>) -> Outcome {
        self.state = State::Backoff { gone };
        Outcome { next: Next::Wait { ns: self.backoff }, event }
    }

    fn grow(&mut self) {
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX_NS);
    }

    /// The PHY stopped answering: one `Gone` edge (a `Down` first if the link was up is implied
    /// by `Gone`), then probe again after the backoff.
    fn lost(&mut self, read: Option<u16>) -> Outcome {
        let edge = if self.gone { None } else { Some(Event::Gone { read }) };
        self.gone = true;
        self.grow();
        self.backoff_then(true, edge)
    }

    fn waiting(&self) -> Next {
        match self.state {
            State::Up => Next::Quiet,
            State::Backoff { .. } => Next::Wait { ns: self.backoff },
            // An operation is in flight: the caller already holds it.
            _ => Next::Wait { ns: 0 },
        }
    }
}

/// A register read that is neither all ones (no PHY driving the bus) nor all zeros.
const fn answers(value: u16) -> bool {
    value != 0xffff && value != 0
}

/// The link both ends advertise, best first: 1000 full (ours is advertised in `GBCR`), then
/// 100 full, 100 half, 10 full, 10 half from the partner's ability and ours. `None`: no common
/// mode (negotiation complete without one is treated as down).
pub fn resolve(gbsr: u16, lpa: u16) -> Option<(Speed, bool)> {
    if gbsr & GBSR_PARTNER_1000_FULL != 0 {
        return Some((Speed::Mbit1000, true));
    }
    let common = lpa & ANAR_ADVERTISE;
    if common & (1 << 8) != 0 {
        Some((Speed::Mbit100, true))
    } else if common & (1 << 7) != 0 {
        Some((Speed::Mbit100, false))
    } else if common & (1 << 6) != 0 {
        Some((Speed::Mbit10, true))
    } else if common & (1 << 5) != 0 {
        Some((Speed::Mbit10, false))
    } else {
        None
    }
}
