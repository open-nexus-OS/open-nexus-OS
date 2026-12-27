// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the engine and its caller call things: an interface, a TCP socket, why one was
//! not opened, what a turn raised and what it moved.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs`, with the engine

use smoltcp::socket::tcp as lib_tcp;

use super::{MAX_NICS, SETS};
use crate::dhcp::{AddrChange, AddrState};
use crate::dns::ResolveDone;
use crate::icmp::PingDone;
use crate::tcp::{OpenError, Published, TcpId};
use crate::udp::{UdpEdges, UdpId};

/// One device interface: an index that is always inside [`MAX_NICS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NicId(u8);

impl NicId {
    pub const FIRST: NicId = NicId(0);
    pub const ALL: [NicId; MAX_NICS] = [NicId(0), NicId(1)];

    /// The interface index as the wire names it.
    pub fn new(index: u8) -> Option<Self> {
        (usize::from(index) < MAX_NICS).then_some(Self(index))
    }

    pub fn index(self) -> u8 {
        self.0
    }

    pub fn idx(self) -> usize {
        usize::from(self.0)
    }
}

/// One of the interfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    Nic(NicId),
    Lo,
}

impl Which {
    pub const ALL: [Which; SETS] = [Which::Nic(NicId(0)), Which::Nic(NicId(1)), Which::Lo];

    /// Index of the interface's socket set.
    pub fn idx(self) -> usize {
        match self {
            Which::Nic(n) => n.idx(),
            Which::Lo => MAX_NICS,
        }
    }
}

/// A TCP socket: its interface and its place in that interface's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpRef {
    pub which: Which,
    pub id: TcpId,
}

/// Why a socket was not opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// The target needs a NIC that has no device.
    NoDevice,
    /// The TCP table refused (the object is dropped).
    Open(OpenError),
}

/// What a turn raised; netstackd turns these into session events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    /// A TCP socket's window edges (READABLE, WRITABLE, an abort).
    Tcp { sock: TcpRef, published: Published },
    /// A TCP socket's library state changed (CONNECTED, ACCEPTED, CLOSED are read from it).
    TcpState { sock: TcpRef, state: lib_tcp::State },
    /// A UDP socket's ring edges.
    Udp { sock: UdpId, edges: UdpEdges },
    /// What a NIC's address unit made of its address (`ADDR`; the caller's configuration
    /// role names the cause).
    Addr { nic: NicId, change: AddrChange },
    /// A ping finished (`PING`).
    Ping(PingDone),
    /// A name query finished (`RESOLVED`).
    Resolved(ResolveDone),
}

/// The `a`/`b` words of an `ADDR` event (RFC-0105 §2).
pub fn addr_words(nic: NicId, state: &AddrState, up: bool) -> (u32, u32) {
    let b = u32::from(state.prefix) | u32::from(up) << 8 | u32::from(nic.index()) << 16;
    (u32::from_le_bytes(state.addr), b)
}

/// What one turn moved. Only real progress is reported, so `any()` = run again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub frames_in: u64,
    pub frames_out: u64,
    pub lo_frames: u64,
    /// TCP bytes applied (client tails and commits) and UDP payload bytes copied.
    pub bytes_applied: u64,
    pub records: u32,
    pub pings_sent: u32,
    pub events: u32,
    /// Buffers or frames were queued to that NIC's driver: notify it.
    pub notify_driver: [bool; MAX_NICS],
}

impl Progress {
    pub fn any(&self) -> bool {
        self.frames_in | self.frames_out | self.lo_frames | self.bytes_applied != 0
            || self.records | self.pings_sent | self.events != 0
    }
}
