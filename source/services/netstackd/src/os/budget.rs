// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a session's sockets may hold together (RFC-0105 §2, amendment 2026-12-29). A
//! socket asks for its sizes; [`grant`] answers the sizes it gets — those, or smaller ones, never
//! a refusal. Every place that makes a socket object asks here first: `TCP_CONNECT`, a listener's
//! places at `TCP_LISTEN`, the fresh place at `TCP_ACCEPT` and in the turn's sweep, `UDP_BIND`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/contract/budget.rs` (`test_reject_session_over_its_socket_budget`, the
//!   grant over a grid of wishes and holdings, 64 default sockets, one wide socket)
//!
//! INVARIANTS:
//! - The floors of everything a session can hold are set aside ([`RESERVE`]): 64 socket places,
//!   each one object or a listener's `backlog × interfaces` places, each at least the smallest
//!   object (12/12). A UDP object's floor is its own smallest object, which fits one socket
//!   place's share of the reserve (const-asserted).
//! - What objects have above their floor comes out of [`REST`], and one grant takes at most
//!   `1 / SHARE` of what is free of it — or nothing (12/12). So after every grant
//!   `held ≤ REST`, and the session's live objects stay inside [`BUDGET`].
//! - `held` is derived each time from the session's socket table, the engine's objects and the
//!   lingering sockets of the session's identity ([`held`]): there is no counter to drift. A
//!   closed socket counts until its object is gone, for every session of its identity.
//! - Nothing here reads an object's header: the sizes are the engine's own.

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{tcp_object_bytes, MAX_SOCKETS};
use nexus_net::wire::{BACKLOG_MAX, LOG2_MAX, LOG2_MIN, TCP_LOG2_DEFAULT};
use nexus_net_os::engine::{Engine, TcpRef, Which};
use nexus_net_os::udp::udp_object_bytes;

use super::state::{Counters, Entry, Linger, Sock, Stack, Sys};

/// What the socket objects of one session take at most.
pub const BUDGET: usize = 64 << 20;
/// Of what is free above the floors, one socket takes at most this part.
pub const SHARE: usize = 8;

/// The kind of a socket object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    Tcp,
    Udp,
}

const fn clamped(log2: u8) -> u8 {
    if log2 < LOG2_MIN {
        LOG2_MIN
    } else if log2 > LOG2_MAX {
        LOG2_MAX
    } else {
        log2
    }
}

/// Bytes the stack holds for an object of `kind` with these sizes (page-rounded; sizes outside
/// the contract's range count as the nearest inside it).
pub const fn object_bytes(kind: Object, (rx, tx): (u8, u8)) -> usize {
    let (rx, tx) = (clamped(rx), clamped(tx));
    let bytes = match kind {
        Object::Tcp => tcp_object_bytes(rx, tx),
        Object::Udp => udp_object_bytes(rx, tx),
    };
    match bytes {
        Some(bytes) => bytes,
        // Unreachable for clamped sizes; the largest answer makes a grant shrink, never grow.
        None => usize::MAX,
    }
}

/// The smallest object of `kind` (12/12): what every socket gets at any time.
pub const fn floor(kind: Object) -> usize {
    object_bytes(kind, (LOG2_MIN, LOG2_MIN))
}

/// Places for an object one socket place of a session can stand for: a listener's backlog in
/// every interface.
pub const PLACES_PER_SOCKET: usize = BACKLOG_MAX as usize * Which::ALL.len();
/// Set aside: the smallest object for every place a session can have (18 MiB).
pub const RESERVE: usize = MAX_SOCKETS * PLACES_PER_SOCKET * floor(Object::Tcp);
/// What the objects of a session may have above their floors, all together (46 MiB).
pub const REST: usize = BUDGET - RESERVE;

/// What an object of `kind` with `sizes` has above its floor.
pub const fn above(kind: Object, sizes: (u8, u8)) -> usize {
    object_bytes(kind, sizes).saturating_sub(floor(kind))
}

/// The sizes a socket of `kind` gets that asked for `wish`, in a session that holds `held` bytes
/// above the floors (its lingering sockets included). Too large a wish is halved — the larger
/// side first, at equal sizes the send side — until what it has above the floor is at most
/// `1 / SHARE` of what is free; 12/12 always is.
pub const fn grant(held: usize, wish: (u8, u8), kind: Object) -> (u8, u8) {
    let most = REST.saturating_sub(held) / SHARE;
    let (mut rx, mut tx) = (clamped(wish.0), clamped(wish.1));
    loop {
        if above(kind, (rx, tx)) <= most {
            return (rx, tx);
        }
        if rx > tx {
            rx -= 1;
        } else if tx > LOG2_MIN {
            tx -= 1;
        } else {
            // 12/12: nothing above the floor.
            return (rx, tx);
        }
    }
}

/// `MAX_SOCKETS` sockets that each ask for `wish`, one after the other in an empty session:
/// whether every one of them gets it.
const fn all_get(wish: (u8, u8), kind: Object) -> bool {
    let (mut held, mut n) = (0, 0);
    while n < MAX_SOCKETS {
        let got = grant(held, wish, kind);
        if got.0 != wish.0 || got.1 != wish.1 {
            return false;
        }
        held += above(kind, got);
        n += 1;
    }
    true
}

const _: () = {
    assert!(RESERVE < BUDGET);
    assert!(
        floor(Object::Udp) <= PLACES_PER_SOCKET * floor(Object::Tcp),
        "a UDP floor is reserved"
    );
    assert!(
        above(Object::Tcp, (LOG2_MIN, LOG2_MIN)) == 0
            && above(Object::Udp, (LOG2_MIN, LOG2_MIN)) == 0
    );
    // RFC-0105 §2: 64 sockets of the default size get the default size.
    assert!(all_get((TCP_LOG2_DEFAULT, TCP_LOG2_DEFAULT), Object::Tcp));
    // One wide socket in an otherwise empty session gets what it asked for (the speed
    // measurement's widest window).
    let wide = grant(0, (LOG2_MAX, LOG2_MAX), Object::Tcp);
    assert!(wide.0 == LOG2_MAX && wide.1 == LOG2_MAX);
};

fn tcp_bytes(engine: &Engine, r: TcpRef) -> usize {
    engine.tcp_object(r).map_or(0, |object| object.object_bytes())
}

/// (bytes, of them floors) of the objects the socket table `socks` holds now.
fn own(engine: &Engine, socks: &[Option<Entry>]) -> (usize, usize) {
    let tcp = |r: TcpRef| match tcp_bytes(engine, r) {
        0 => (0, 0),
        bytes => (bytes, floor(Object::Tcp).min(bytes)),
    };
    let add = |a: (usize, usize), b: (usize, usize)| (a.0 + b.0, a.1 + b.1);
    socks.iter().flatten().fold((0, 0), |sum, entry| match &entry.sock {
        Sock::Tcp(tcp_sock) => add(sum, tcp(tcp_sock.r)),
        Sock::Listener(listener) => {
            listener.places.iter().fold(sum, |sum, place| add(sum, tcp(place.r)))
        }
        Sock::Udp(udp) => match engine.udp_object(udp.id).map_or(0, |object| object.len()) {
            0 => sum,
            bytes => add(sum, (bytes, floor(Object::Udp).min(bytes))),
        },
    })
}

/// What the TCP socket `r`'s object has above the floor (nothing once it is gone).
pub(crate) fn tcp_above(engine: &Engine, r: TcpRef) -> usize {
    tcp_bytes(engine, r).saturating_sub(floor(Object::Tcp))
}

/// What the closed sockets of `sender` that still have their object hold above the floor.
fn lingering_above(engine: &Engine, lingering: &[Linger], sender: u64) -> usize {
    lingering
        .iter()
        .filter(|linger| linger.sender == sender)
        .map(|linger| tcp_above(engine, linger.r))
        .sum()
}

/// What a session of `sender` with the socket table `socks` holds above the floors: its
/// objects' and those of its identity's lingering sockets. Derived, every time.
pub(crate) fn held(
    engine: &Engine,
    socks: &[Option<Entry>],
    lingering: &[Linger],
    sender: u64,
) -> usize {
    let (bytes, floors) = own(engine, socks);
    (bytes - floors) + lingering_above(engine, lingering, sender)
}

/// [`grant`], counting a socket that got less than it asked for.
pub(crate) fn grant_counted(
    counters: &mut Counters,
    held: usize,
    wish: (u8, u8),
    kind: Object,
) -> (u8, u8) {
    let got = grant(held, wish, kind);
    if got != wish {
        counters.smaller = counters.smaller.wrapping_add(1);
    }
    got
}

impl<K: Sys> Stack<K> {
    /// What session `si` holds above the floors now.
    pub(crate) fn held(&self, si: usize) -> usize {
        let session = &self.sessions[si];
        held(&self.engine, &session.socks, &self.lingering, session.sender)
    }

    /// The sizes the next socket of session `si` gets for `wish`, with `more` bytes above the
    /// floors made in this op and not yet in the session's table.
    pub(crate) fn grant(
        &mut self,
        si: usize,
        more: usize,
        wish: (u8, u8),
        kind: Object,
    ) -> (u8, u8) {
        let held = self.held(si).saturating_add(more);
        grant_counted(&mut self.counters, held, wish, kind)
    }

    /// Bytes of the socket objects the sender's session `number` holds now, with what its
    /// identity's lingering sockets have above the floor: what [`BUDGET`] bounds. `None` = no
    /// such session.
    pub fn session_object_bytes(&self, sender: u64, number: u32) -> Option<usize> {
        let session = &self.sessions[self.session_of(sender, number)?];
        let (bytes, _) = own(&self.engine, &session.socks);
        Some(bytes + lingering_above(&self.engine, &self.lingering, sender))
    }
}
