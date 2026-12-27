// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `RESOLVE` (RFC-0105 §2 amendment 2026-12-14): one A record of a name, asked of the
//! lease's name servers by the protocol library's DNS socket on the device interface. Its
//! retransmits and its give-up are the library's and live inside the engine's ONE protocol
//! deadline (the socket's `poll_at` folds into `Engine::next_deadline_ns`) — no timer of its own.
//! The servers follow the address source: every turn they are set from the current lease, so
//! a new lease's servers are used from the next query on. No cache: the library's result
//! carries no TTL, so a cache could not expire honestly.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (answer, no such name, silence → give-up by the deadline)
//!
//! INVARIANTS: at most [`MAX_QUERIES`] outstanding (one more is refused, not queued); every
//! started query ends in exactly one [`ResolveDone`] or is cancelled by its owner; the name the
//! library sees was checked by `nexus_net::wire::valid_name` before (netstackd's bound).

use alloc::vec::Vec;

use smoltcp::iface::{Context, SocketHandle};
use smoltcp::socket::dns::{self, GetQueryResultError, QueryHandle};
use smoltcp::wire::{DnsQueryType, IpAddress, Ipv4Address};

use crate::tcp::Sockets;

/// Queries outstanding at once.
pub const MAX_QUERIES: usize = 16;

/// Why a query was not started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// [`MAX_QUERIES`] are outstanding.
    Busy,
    /// No name server is known (no lease with one, or no device).
    NoServer,
    /// The library refused the name (netstackd checked it before; kept as a refusal).
    Name,
}

/// A finished query: the caller's tag and the first v4 address, or `None` (no such name, no
/// A record, or no answer before the library gave up).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveDone {
    pub tag: u32,
    pub addr: Option<[u8; 4]>,
}

/// The DNS socket (made at the first query) and the outstanding queries.
#[derive(Default)]
pub struct Resolver {
    handle: Option<SocketHandle>,
    servers: [[u8; 4]; 2],
    out: Vec<(u32, QueryHandle)>,
    /// Queries given up before an answer ([`Self::abandon`]): said with the next turn.
    abandoned: Vec<u32>,
}

fn known(servers: &[[u8; 4]; 2]) -> Vec<IpAddress> {
    servers
        .iter()
        .filter(|s| **s != [0; 4])
        .map(|s| IpAddress::Ipv4(Ipv4Address::from(*s)))
        .collect()
}

impl Resolver {
    /// Follows the address source: `dns` = the current lease's servers (none without a lease).
    pub(crate) fn set_servers(&mut self, set: &mut Sockets, dns: [[u8; 4]; 2]) {
        if dns == self.servers {
            return;
        }
        self.servers = dns;
        if let Some(s) = self.handle.and_then(|h| set.get_mut::<dns::Socket<'static>>(h)) {
            s.update_servers(&known(&dns));
        }
    }

    /// Starts the query of `name`'s A record; the result is a [`ResolveDone`] carrying `tag`.
    pub(crate) fn start(
        &mut self,
        set: &mut Sockets,
        cx: &mut Context,
        name: &str,
        tag: u32,
    ) -> Result<(), ResolveError> {
        if self.out.len() >= MAX_QUERIES {
            return Err(ResolveError::Busy);
        }
        let servers = known(&self.servers);
        if servers.is_empty() {
            return Err(ResolveError::NoServer);
        }
        let handle = *self.handle.get_or_insert_with(|| {
            set.add(dns::Socket::new(&servers, (0..MAX_QUERIES).map(|_| None).collect::<Vec<_>>()))
        });
        let Some(s) = set.get_mut::<dns::Socket<'static>>(handle) else {
            return Err(ResolveError::NoServer);
        };
        match s.start_query(cx, name, DnsQueryType::A) {
            Ok(q) => {
                self.out.push((tag, q));
                Ok(())
            }
            Err(dns::StartQueryError::NoFreeSlot) => Err(ResolveError::Busy),
            Err(_) => Err(ResolveError::Name),
        }
    }

    /// Cancels the query carrying `tag` (its owner went away); `false` if none is outstanding.
    pub(crate) fn cancel(&mut self, set: &mut Sockets, tag: u32) -> bool {
        if let Some(at) = self.abandoned.iter().position(|t| *t == tag) {
            self.abandoned.swap_remove(at);
            return true;
        }
        let Some(at) = self.out.iter().position(|(t, _)| *t == tag) else { return false };
        let (_, q) = self.out.swap_remove(at);
        if let Some(s) = self.handle.and_then(|h| set.get_mut::<dns::Socket<'static>>(h)) {
            s.cancel_query(q);
        }
        true
    }

    /// The way to the servers is gone: every outstanding query ends without an answer, so its
    /// owner asks again over the interface that has one. `true` = there were any.
    pub(crate) fn abandon(&mut self, set: &mut Sockets) -> bool {
        let mut lib = self.handle.and_then(|h| set.get_mut::<dns::Socket<'static>>(h));
        for (tag, q) in self.out.drain(..) {
            if let Some(s) = &mut lib {
                s.cancel_query(q);
            }
            self.abandoned.push(tag);
        }
        !self.abandoned.is_empty()
    }

    /// After the poll: every finished query, once.
    pub(crate) fn after_poll(&mut self, set: &mut Sockets, on: &mut dyn FnMut(ResolveDone)) {
        for tag in self.abandoned.drain(..) {
            on(ResolveDone { tag, addr: None });
        }
        let Some(s) = self.handle.and_then(|h| set.get_mut::<dns::Socket<'static>>(h)) else {
            return;
        };
        let mut k = 0;
        while k < self.out.len() {
            let (tag, q) = self.out[k];
            let addr = match s.get_query_result(q) {
                Err(GetQueryResultError::Pending) => {
                    k += 1;
                    continue;
                }
                Err(GetQueryResultError::Failed) => None,
                // v4 only under the stack's features (as `icmp`'s replies): the pattern is total.
                Ok(addrs) => addrs.first().map(|a| {
                    let IpAddress::Ipv4(v4) = a;
                    v4.octets()
                }),
            };
            self.out.swap_remove(k);
            on(ResolveDone { tag, addr });
        }
    }
}
