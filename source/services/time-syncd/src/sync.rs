// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's network-time machine (RFC-0131): events in — the `time.server`
//! setting, the interface's address and its lease's time servers, a name the resolver answered,
//! a datagram, the one deadline — and actions out: resolve a name, send a query, offer timed a
//! pair. Pure (every instant is the caller's monotonic clock); the OS loop only carries frames.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/sync.rs
//!
//! INVARIANTS:
//! - Nothing is sent and nothing resolved while the interface has no address.
//! - Only an answer attributable to the outstanding query (its server, its nonce) counts against
//!   a server; a stray leaves the query out until its deadline.
//! - The schedule's bounds hold (one query out, 15 s per server, backoff ≤ 1024 s).
//! - A name is a candidate only after the resolver named its address; a failed name is asked
//!   again no sooner than [`RESOLVE_RETRY_NS`].

use alloc::string::String;
use alloc::vec::Vec;

use time_sync::candidates::Wants;
use time_sync::schedule::{Due, Schedule, Source, MAX_CANDIDATES};
use time_sync::server::MAX_SETTING_LEN;
use time_sync::sntp::{self, Endpoint, Query, Reject, Sample, PACKET_LEN};

/// A name the resolver could not answer is asked again after this long.
pub const RESOLVE_RETRY_NS: u64 = 64_000_000_000;
/// At most two names are wanted (the setting's and the default).
const MAX_NAMES: usize = 2;

/// What the OS loop does for the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// `RESOLVE` `name` with this tag (the answer comes back through [`Sync::resolved`]).
    Resolve { tag: u32, name: String },
    /// Send this request to `to`.
    Send { to: Endpoint, source: Source, packet: [u8; PACKET_LEN] },
    /// Offer timed the pair (`OP_SET_WALLTIME`, source NETWORK); `from` names which candidate
    /// answered (the line names the class, never the address).
    Set { sample: Sample, from: Source },
}

/// What a datagram was to the machine (the loop logs it; no address ever enters a line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// A sample: offer it to timed (an [`Action::Set`] was queued).
    Sample(Source),
    /// The queried server's own refusal (it counts: rotation, backoff or a kiss).
    Refused(Reject),
    /// Not attributable to the query that is out (or none is): ignored.
    Stray,
}

#[derive(Clone, Debug)]
enum NameState {
    /// Not asked yet (or the interface came back).
    Idle,
    Asked {
        tag: u32,
    },
    Known([u8; 4]),
    Failed {
        retry_ns: u64,
    },
}

#[derive(Clone, Debug)]
struct Name {
    name: String,
    state: NameState,
}

/// The machine.
#[derive(Debug, Default)]
pub struct Sync {
    setting: String,
    lease: [[u8; 4]; 2],
    online: bool,
    names: Vec<Name>,
    schedule: Schedule,
    query: Option<(Query, Source)>,
    next_tag: u32,
    actions: Vec<Action>,
}

impl Sync {
    pub fn new() -> Self {
        Self::default()
    }

    /// The `time.server` setting changed (or was read at start). An over-long value (settingsd
    /// never stores one) is taken as empty.
    pub fn set_setting(&mut self, now_ns: u64, value: &str) {
        let value = if value.len() > MAX_SETTING_LEN { "" } else { value };
        if self.setting == value {
            return;
        }
        self.setting = String::from(value);
        self.replan(now_ns);
    }

    /// The interface's address level and its lease's time servers (`IF_INFO`, after an `ADDR`
    /// edge). Offline, nothing goes out and the names are asked again when it comes back.
    pub fn set_link(&mut self, now_ns: u64, online: bool, lease: [[u8; 4]; 2]) {
        let lease = if online { lease } else { [[0; 4]; 2] };
        if self.online == online && self.lease == lease {
            return;
        }
        let came_back = online && !self.online;
        self.online = online;
        self.lease = lease;
        if came_back {
            for name in &mut self.names {
                name.state = NameState::Idle;
            }
        }
        self.replan(now_ns);
    }

    /// The resolver's answer to the `RESOLVE` tagged `tag` (`None` = no address).
    pub fn resolved(&mut self, now_ns: u64, tag: u32, addr: Option<[u8; 4]>) {
        let Some(name) = self
            .names
            .iter_mut()
            .find(|n| matches!(n.state, NameState::Asked { tag: t } if t == tag))
        else {
            return;
        };
        name.state = match addr {
            Some(addr) if addr != [0; 4] => NameState::Known(addr),
            _ => NameState::Failed { retry_ns: now_ns.saturating_add(RESOLVE_RETRY_NS) },
        };
        self.reschedule(now_ns);
    }

    /// A datagram on the client socket, received at `now_ns`.
    pub fn datagram(&mut self, now_ns: u64, from: Endpoint, bytes: &[u8]) -> Heard {
        let Some((query, source)) = self.query else {
            return Heard::Stray;
        };
        match query.accept(from, bytes, now_ns) {
            Ok(sample) => {
                self.query = None;
                self.schedule.accepted(now_ns);
                self.actions.push(Action::Set { sample, from: source });
                Heard::Sample(source)
            }
            Err(why) if why.from_the_server() => {
                self.query = None;
                match why {
                    Reject::KissOfDeath(kiss) => self.schedule.kissed(now_ns, kiss),
                    _ => self.schedule.expired(now_ns),
                }
                Heard::Refused(why)
            }
            Err(_) => Heard::Stray,
        }
    }

    /// The one deadline the loop arms: the schedule's, or a failed name's retry.
    pub fn deadline(&self) -> Option<u64> {
        if !self.online {
            return None;
        }
        let retry = self
            .names
            .iter()
            .filter_map(|n| match n.state {
                NameState::Failed { retry_ns } => Some(retry_ns),
                _ => None,
            })
            .min();
        match (self.schedule.deadline(), retry) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Runs what is due at `now_ns` and hands the actions over, in order.
    pub fn poll(&mut self, now_ns: u64) -> Vec<Action> {
        if self.online {
            self.ask_names(now_ns);
            loop {
                match self.schedule.due(now_ns) {
                    Due::Query { to, source, .. } => {
                        let nonce = now_ns.max(1);
                        let query = Query { to, nonce, t1_mono_ns: now_ns };
                        self.query = Some((query, source));
                        self.actions.push(Action::Send {
                            to,
                            source,
                            packet: sntp::request(nonce),
                        });
                        break;
                    }
                    Due::Expired => {
                        self.query = None;
                        self.schedule.expired(now_ns);
                    }
                    Due::Wait => break,
                }
            }
        }
        core::mem::take(&mut self.actions)
    }

    /// Whether a query is out (its reply deadline is the armed one).
    pub fn waiting(&self) -> bool {
        self.query.is_some()
    }

    fn ask_names(&mut self, now_ns: u64) {
        for i in 0..self.names.len() {
            let due = match self.names[i].state {
                NameState::Idle => true,
                NameState::Failed { retry_ns } => retry_ns <= now_ns,
                NameState::Asked { .. } | NameState::Known(_) => false,
            };
            if due {
                self.next_tag = self.next_tag.wrapping_add(1);
                let tag = self.next_tag;
                self.names[i].state = NameState::Asked { tag };
                self.actions.push(Action::Resolve { tag, name: self.names[i].name.clone() });
            }
        }
    }

    /// The wanted list changed: keep the names still wanted (with what is known of them), add
    /// the new ones, then hand the schedule the candidates.
    fn replan(&mut self, now_ns: u64) {
        let wants = Wants::new(&self.setting, self.lease);
        let mut names = Vec::with_capacity(MAX_NAMES);
        for wanted in wants.names().take(MAX_NAMES) {
            let kept = self.names.iter().find(|n| n.name == wanted).cloned();
            names.push(kept.unwrap_or(Name { name: String::from(wanted), state: NameState::Idle }));
        }
        self.names = names;
        self.reschedule(now_ns);
    }

    fn reschedule(&mut self, now_ns: u64) {
        let wants = Wants::new(&self.setting, self.lease);
        let mut list = [(Source::Default, Endpoint { addr: [0; 4], port: 0 }); MAX_CANDIDATES];
        let n = if self.online {
            wants.endpoints(
                |name| {
                    self.names.iter().find(|n| n.name == name).and_then(|n| match n.state {
                        NameState::Known(addr) => Some(addr),
                        _ => None,
                    })
                },
                &mut list,
            )
        } else {
            0
        };
        self.schedule.set(now_ns, &list[..n]);
        // The query that is out stays out only if its server is still a candidate.
        if let Some((query, _)) = self.query {
            if !list[..n].iter().any(|(_, e)| *e == query.to) {
                self.query = None;
            }
        }
    }
}
