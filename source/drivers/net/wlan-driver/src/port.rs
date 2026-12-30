// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The driver's side of the stack's device ring, as every radio needs it: the link follows the
//! station's port, the address its network, frames go across by copy. What a chip does with a frame
//! is its driver's.
//!
//! INVARIANTS:
//! - A frame of the stack is sent only while the link is up; else it goes back unsent.
//! - The address changes only while the link is down, and before it comes up.

use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::netring::{link_word, DriverSide, NetGeometry, BUF_BYTES, MIN_FRAME};
use nexus_driverkit::shared_ring::RingError;
use nexus_wlan::addr::Addr;
use nexus_wlan::receive::WINDOW;

/// Packet buffers of the ring, for both ways. One stream has at most its window under way: 180
/// frames with the default of the stack's sockets, 718 with the widest (RFC-0105 §2). All of them
/// may lie here and in [`WAITING_MAX`] while the stack does not run.
pub const BUFFERS: u16 = 512;
const MTU: u16 = 1500;
/// The two addresses and the type in front of every frame.
pub const HEAD: usize = MIN_FRAME as usize;
/// Frames of the air that wait for a buffer of the stack; one more is lost, as on any card. One
/// frame that was missing lets go of a whole window (`nexus_wlan::receive::WINDOW`) at once, and
/// the piece behind it is there by then. With 64 buffers and 32 places 92 of 26,951 frames were
/// lost (board, 2026-12-28).
const WAITING_MAX: usize = 4 * WINDOW as usize;

/// What went across.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub tx: u64,
    pub rx: u64,
    /// Frames of the stack given back while there was no link, or that were none.
    pub unsent: u64,
    /// Frames that found no buffer of the stack.
    pub drop_nobuf: u64,
}

impl Stats {
    /// Frames of the stack that left the driver, sent or given back: the numbers its hop lines
    /// carry (`nexus_driverkit::netring::hops`), so that they are the stack's own.
    pub const fn resolved(&self) -> u64 {
        self.tx.saturating_add(self.unsent)
    }
}

/// Where the stack's frames go.
pub trait Sender {
    /// Room for one more; `false` = not now: the frame stays and is offered again.
    fn room(&mut self) -> bool;
    fn send(&mut self, ethernet: &[u8]);
}

/// See the module.
pub struct Port<M> {
    ring: DriverSide<M>,
    mem: M,
    address: Addr,
    up: bool,
    generation: u8,
    waiting: Vec<Vec<u8>>,
    stats: Stats,
}

impl<M: SharedMem + Clone> Port<M> {
    /// Makes the ring in `mem` ([`nexus_driverkit::netring::object_bytes`] of [`BUFFERS`], zero).
    pub fn new(mem: M, address: Addr) -> Result<Port<M>, RingError> {
        let geometry = NetGeometry {
            buf_count: BUFFERS,
            head_room: 0,
            tail_room: 0,
            mtu: MTU,
            mac: address.0,
        };
        Ok(Port {
            ring: DriverSide::create(mem.clone(), geometry)?,
            mem,
            address,
            up: false,
            generation: 0,
            waiting: Vec::new(),
            stats: Stats::default(),
        })
    }

    #[must_use]
    pub fn stats(&self) -> Stats {
        self.stats
    }

    #[must_use]
    pub fn stack_state(&self) -> u32 {
        self.ring.stack_state()
    }

    /// The pass begins: the stack need not ring for what it puts down from here on.
    pub fn sleep_disarm(&mut self) {
        self.ring.sleep_disarm();
    }

    /// `true` = nothing is left to do, the process may sleep. `room`: the chip takes a frame of the
    /// stack; without it a waiting one is no reason to stay awake, the chip's own event is.
    pub fn sleep_arm(&mut self, room: bool) -> Result<bool, RingError> {
        self.ring.sleep_arm_on(room, !self.waiting.is_empty())
    }

    /// The link follows the station's port, with the address it has there. `Some` = it changed.
    pub fn follow(&mut self, open: bool, address: Addr) -> Option<bool> {
        let moved = address != self.address;
        if open == self.up && !(open && moved) {
            // An address set for the next link waits for it.
            return None;
        }
        self.up = open;
        if !open {
            self.ring.set_link(0);
            self.waiting.clear();
            return Some(false);
        }
        if moved {
            self.address = address;
            self.ring.set_mac(address.0);
        }
        self.generation = self.generation.wrapping_add(1);
        self.ring.set_link(link_word(self.generation, 0));
        Some(true)
    }

    /// Takes the stack's frames while there is room for one more. `true` = tell the stack.
    pub fn take(&mut self, to: &mut impl Sender) -> Result<bool, RingError> {
        let mut notify = false;
        let mut frame = [0; BUF_BYTES];
        while !self.up || to.room() {
            let Some(taken) = self.ring.tx_take()? else { break };
            let len = usize::from(taken.len).min(BUF_BYTES);
            let at = self.ring.buffer_at(taken.buffer).filter(|_| self.up && len >= HEAD);
            if let Some(at) = at {
                self.mem.read(at + usize::from(taken.offset), &mut frame[..len]);
                to.send(&frame[..len]);
                self.stats.tx += 1;
            } else {
                self.stats.unsent += 1;
            }
            notify |= self.ring.tx_complete(taken.buffer, at.is_some())?;
        }
        Ok(notify)
    }

    /// A frame of the air for the stack; it waits for a buffer.
    pub fn deliver(&mut self, frame: Vec<u8>) {
        if self.waiting.len() < WAITING_MAX {
            self.waiting.push(frame);
        } else {
            self.stats.drop_nobuf += 1;
        }
    }

    /// Gives the stack what waits. `true` = tell it.
    pub fn give(&mut self) -> Result<bool, RingError> {
        let mut notify = false;
        let mut given = 0;
        while let Some(frame) = self.waiting.get(given) {
            let Some(buffer) = self.ring.rx_take()? else { break };
            given += 1;
            let whole = self.ring.buffer_at(buffer).filter(|_| frame.len() <= BUF_BYTES);
            let len = whole.map(|at| {
                self.mem.write(at, frame);
                (0, frame.len() as u16)
            });
            self.stats.rx += u64::from(len.is_some());
            notify |= self.ring.rx_complete(buffer, len)?;
        }
        self.waiting.drain(..given);
        Ok(notify)
    }
}
