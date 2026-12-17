// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Whom time-syncd may ask, in RFC-0131's order: the `time.server` setting when it is not
//! empty, then the lease's time servers (option 42, up to two), then the built-in default
//! (`pool.ntp.org`). Every one is a fallback for the one before it; the same server twice is
//! asked once, at its first place. A name is a candidate only once the stack's resolver named
//! its address — until then the list holds the addresses alone. Pure.

use crate::schedule::{Source, MAX_CANDIDATES};
use crate::server::{self, Host, Server, DEFAULT_SERVER, NTP_PORT};
use crate::sntp::Endpoint;

/// One wanted server: where it came from, its host as written, its port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted<'a> {
    pub source: Source,
    pub host: Host<'a>,
    pub port: u16,
}

/// The wanted servers in order (at most [`MAX_CANDIDATES`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wants<'a> {
    list: [Option<Wanted<'a>>; MAX_CANDIDATES],
}

impl<'a> Wants<'a> {
    /// The list for this setting and these lease servers. A setting settingsd would refuse
    /// (it never stores one) names nothing here either.
    pub fn new(setting: &'a str, lease: [[u8; 4]; 2]) -> Self {
        let mut out = Self { list: [None; MAX_CANDIDATES] };
        if let Ok(Some(Server { host, port })) = server::parse(setting) {
            out.push(Wanted { source: Source::Settings, host, port });
        }
        for addr in lease.into_iter().filter(|a| *a != [0; 4]) {
            out.push(Wanted { source: Source::Lease, host: Host::Addr(addr), port: NTP_PORT });
        }
        out.push(Wanted {
            source: Source::Default,
            host: Host::Name(DEFAULT_SERVER),
            port: NTP_PORT,
        });
        out
    }

    fn push(&mut self, want: Wanted<'a>) {
        let same = |w: &Wanted<'a>| w.host == want.host && w.port == want.port;
        if self.list.iter().flatten().any(same) {
            return;
        }
        if let Some(slot) = self.list.iter_mut().find(|s| s.is_none()) {
            *slot = Some(want);
        }
    }

    /// The wanted servers in order.
    pub fn iter(&self) -> impl Iterator<Item = &Wanted<'a>> {
        self.list.iter().flatten()
    }

    /// The names still to resolve, in order.
    pub fn names(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.iter().filter_map(|w| match w.host {
            Host::Name(name) => Some(name),
            Host::Addr(_) => None,
        })
    }

    /// The candidates for the schedule: every address, and every name `resolved` knows, in
    /// order; a name not (yet) resolved is left out, never guessed. Returns how many it wrote.
    pub fn endpoints(
        &self,
        resolved: impl Fn(&str) -> Option<[u8; 4]>,
        out: &mut [(Source, Endpoint); MAX_CANDIDATES],
    ) -> usize {
        let mut n = 0;
        for want in self.iter() {
            let addr = match want.host {
                Host::Addr(addr) => Some(addr),
                Host::Name(name) => resolved(name),
            };
            let Some(addr) = addr else { continue };
            let to = Endpoint { addr, port: want.port };
            if out[..n].iter().any(|(_, e)| *e == to) {
                continue;
            }
            out[n] = (want.source, to);
            n += 1;
        }
        n
    }
}
