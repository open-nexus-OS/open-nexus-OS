// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! When time-syncd asks whom (RFC-0131 "Schedule"): one machine, one deadline. It never sends
//! two queries to one server within 15 s; the reply deadline is 2 s; after the first accepted
//! sample the confirming query follows at 16 s, then 64, 256 and 1024 s, steady at 1024 s; a
//! server that does not answer is rotated and its own backoff doubles from 16 s to 1024 s; a
//! kiss `RATE` doubles that server's interval, `DENY`/`RSTR` drops it until the candidates are
//! set again. No candidate, no deadline. Pure: every input is a monotonic instant. A new list
//! (a name resolved, the lease or the setting changed) restarts the cadence but never the gap: a
//! server asked under the old list is not asked again within 15 s, and a query out to a server
//! that stays in the list stays out.

use crate::sntp::{Endpoint, Kiss};

/// At most this many candidates: the setting, two lease servers, the default.
pub const MAX_CANDIDATES: usize = 4;
/// A reply later than this is no reply.
pub const REPLY_DEADLINE_NS: u64 = 2 * S;
/// Never two queries to one server within this gap.
pub const MIN_GAP_NS: u64 = 15 * S;
/// The first backoff of a server that did not answer, and the confirming query's delay.
pub const FIRST_INTERVAL_NS: u64 = 16 * S;
/// The longest interval, steady state and backoff alike.
pub const MAX_INTERVAL_NS: u64 = 1024 * S;

/// The queries remembered for the gap, across every list. Full (eight servers asked within
/// 15 s), the next query waits until the oldest ages out: the gap never depends on the bound.
const RECENT: usize = 8;

const S: u64 = 1_000_000_000;
const _: () = assert!(FIRST_INTERVAL_NS > MIN_GAP_NS && REPLY_DEADLINE_NS < MIN_GAP_NS);

/// Where a candidate came from (the only thing a log line names, never the address).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Settings,
    Lease,
    Default,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Settings => "settings",
            Source::Lease => "lease",
            Source::Default => "default",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    source: Source,
    to: Endpoint,
    /// Not before this instant (the gap, the backoff or the kiss).
    next_ns: u64,
    /// This server's interval after a failure or a kiss.
    backoff_ns: u64,
    dropped: bool,
}

/// What to do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Send a query to candidate `index` (its endpoint and source given).
    Query { index: usize, to: Endpoint, source: Source },
    /// The outstanding query expired: call [`Schedule::expired`].
    Expired,
    /// Nothing before the deadline (or no deadline at all).
    Wait,
}

/// The candidates, the one outstanding query and the steady-state cadence.
#[derive(Debug)]
pub struct Schedule {
    candidates: [Option<Candidate>; MAX_CANDIDATES],
    current: usize,
    outstanding: Option<(usize, u64)>,
    /// Accepted samples this generation (the cadence is 16, 64, 256, 1024 s after them).
    accepted: u32,
    /// The next steady query, once a sample was accepted.
    steady_ns: Option<u64>,
    /// The last queries (server, instant): the 15 s gap outlives a new list.
    recent: [Option<(Endpoint, u64)>; RECENT],
}

impl Default for Schedule {
    fn default() -> Self {
        Self::new()
    }
}

impl Schedule {
    pub const fn new() -> Self {
        Self {
            candidates: [None; MAX_CANDIDATES],
            current: 0,
            outstanding: None,
            accepted: 0,
            steady_ns: None,
            recent: [None; RECENT],
        }
    }

    /// Sets the candidates in order (a settings or address change): the list restarts, dropped
    /// servers come back, the cadence starts over — the 15 s gap to a server already asked and a
    /// query still out to a server that stays are kept. Extra candidates beyond the bound are
    /// ignored.
    pub fn set(&mut self, now_ns: u64, list: &[(Source, Endpoint)]) {
        let old = core::mem::take(self);
        self.recent = old.recent;
        let out = old.outstanding.and_then(|(i, at)| old.candidates[i].map(|c| (c.to, at)));
        for (index, (slot, (source, to))) in self.candidates.iter_mut().zip(list).enumerate() {
            *slot = Some(Candidate {
                source: *source,
                to: *to,
                next_ns: now_ns,
                backoff_ns: FIRST_INTERVAL_NS,
                dropped: false,
            });
            if let Some((sent_to, at)) = out {
                if sent_to == *to && self.outstanding.is_none() {
                    self.outstanding = Some((index, at));
                    self.current = index;
                }
            }
        }
    }

    /// The one deadline the service arms: the reply deadline while a query is out, else the
    /// next instant a query may go; `None` with no usable candidate.
    pub fn deadline(&self) -> Option<u64> {
        if let Some((_, sent)) = self.outstanding {
            return Some(sent + REPLY_DEADLINE_NS);
        }
        let (_, candidate) = self.pick()?;
        let at = self
            .steady_ns
            .unwrap_or(0)
            .max(candidate.next_ns)
            .max(self.gap_until(candidate.to))
            .max(self.room_at());
        Some(at)
    }

    /// What is due at `now_ns`. A query returned here is outstanding from `now_ns` on.
    pub fn due(&mut self, now_ns: u64) -> Due {
        match self.deadline() {
            None => Due::Wait,
            Some(at) if at > now_ns => Due::Wait,
            Some(_) if self.outstanding.is_some() => Due::Expired,
            Some(_) => {
                let Some((index, candidate)) = self.pick() else {
                    return Due::Wait;
                };
                self.outstanding = Some((index, now_ns));
                self.current = index;
                if let Some(c) = self.candidates[index].as_mut() {
                    c.next_ns = now_ns + MIN_GAP_NS;
                }
                self.remember(candidate.to, now_ns);
                Due::Query { index, to: candidate.to, source: candidate.source }
            }
        }
    }

    /// The query of `index` that is out, if any (the reply's address must be its endpoint).
    pub fn outstanding(&self) -> Option<usize> {
        self.outstanding.map(|(index, _)| index)
    }

    /// The outstanding query got an accepted sample: its server's backoff resets, the next
    /// query is the cadence's (16, 64, 256, 1024 s).
    pub fn accepted(&mut self, now_ns: u64) {
        let Some((index, _)) = self.outstanding.take() else { return };
        if let Some(c) = self.candidates[index].as_mut() {
            c.backoff_ns = FIRST_INTERVAL_NS;
        }
        let step = match self.accepted {
            0 => FIRST_INTERVAL_NS,
            1 => 64 * S,
            2 => 256 * S,
            _ => MAX_INTERVAL_NS,
        };
        self.accepted = self.accepted.saturating_add(1);
        self.steady_ns = Some(now_ns + step);
    }

    /// The outstanding query got no valid answer in time (or a reply that was refused): this
    /// server backs off, the next candidate is asked.
    pub fn expired(&mut self, now_ns: u64) {
        let Some((index, _)) = self.outstanding.take() else { return };
        if let Some(c) = self.candidates[index].as_mut() {
            c.next_ns = c.next_ns.max(now_ns + c.backoff_ns);
            c.backoff_ns = (c.backoff_ns * 2).min(MAX_INTERVAL_NS);
        }
        self.current = (index + 1) % MAX_CANDIDATES;
    }

    /// The outstanding query got a kiss-of-death.
    pub fn kissed(&mut self, now_ns: u64, kiss: Kiss) {
        let Some((index, _)) = self.outstanding else { return };
        match kiss {
            Kiss::Deny => {
                self.outstanding = None;
                if let Some(c) = self.candidates[index].as_mut() {
                    c.dropped = true;
                }
                self.current = (index + 1) % MAX_CANDIDATES;
            }
            Kiss::Rate => {
                if let Some(c) = self.candidates[index].as_mut() {
                    c.backoff_ns = (c.backoff_ns * 2).min(MAX_INTERVAL_NS);
                }
                self.expired(now_ns);
            }
            Kiss::Other => self.expired(now_ns),
        }
    }

    /// Not before this instant: 15 s after the last query to `to` under any list.
    fn gap_until(&self, to: Endpoint) -> u64 {
        self.recent
            .iter()
            .flatten()
            .filter(|(e, _)| *e == to)
            .map(|(_, at)| at + MIN_GAP_NS)
            .max()
            .unwrap_or(0)
    }

    /// Not before this instant: a free memory slot (an empty one, or the oldest aged out).
    fn room_at(&self) -> u64 {
        if self.recent.iter().any(Option::is_none) {
            return 0;
        }
        self.recent.iter().flatten().map(|(_, at)| at + MIN_GAP_NS).min().unwrap_or(0)
    }

    /// Notes a query: into the server's own slot, else an empty one, else the oldest (aged out
    /// by the time `deadline` let the query go).
    fn remember(&mut self, to: Endpoint, now_ns: u64) {
        let slot = match self.recent.iter().position(|r| r.is_some_and(|(e, _)| e == to)) {
            Some(i) => i,
            None => match self.recent.iter().position(Option::is_none) {
                Some(i) => i,
                None => {
                    (0..RECENT).min_by_key(|&i| self.recent[i].map_or(0, |(_, at)| at)).unwrap_or(0)
                }
            },
        };
        self.recent[slot] = Some((to, now_ns));
    }

    /// The candidate asked next: the current one, or after it in order the first not dropped.
    /// A server that answers stays the one asked; one that fails hands over to the next.
    fn pick(&self) -> Option<(usize, Candidate)> {
        (0..MAX_CANDIDATES)
            .map(|step| (self.current + step) % MAX_CANDIDATES)
            .find_map(|i| self.candidates[i].filter(|c| !c.dropped).map(|c| (i, c)))
    }
}
