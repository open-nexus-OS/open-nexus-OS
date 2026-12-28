// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the app's own session with the network stack (ADR-0111, TASK-0139) — how the
//! stack's link and lease events reach a DSL store without a poll. An app that declares
//! `NetEvent::Changed` AND holds the network pair (execd mints it beside a granted `net`
//! route, `nexus-sdk-routes`) gets one stack session on that pair; its endpoint is a member of
//! the event loop's waitset. After a pass in which the session's ring held an address or link
//! edge every interface's level is read once (`IF_INFO`) and, when what the screen shows changed
//! (`crate::net_record`), `NetEvent::Changed(List<NetIface>)` is dispatched. The same pass asks
//! who drives the machine's radio (`net/wlan.rs`). Any other app runs none of this: no session,
//! no member, no call.
//!
//! An app that holds the status right alone (`NETWORK_STATUS`, TASK-0139 P3 — the lock screen)
//! reaches the stack by the same route and pair; the stack answers with a STATUS session
//! (`max_sockets` 0). Such a session is never asked anything: its `STATUS` events (link,
//! addressed, medium per interface) become the same `NetEvent::Changed` with every address,
//! hardware address, lease and server field empty (`Record::of_status`) — one event, one
//! reducer shape in every app.
//!
//! The loop's rules (the member is its own endpoint, never the event channel):
//!   - `OPEN` is sent and never waited for: a stack that does not run leaves the app without
//!     network events, not without a window. The answer is taken when the member reads ready.
//!   - The loop does not wait while the ring holds an event (`net_owed`).
//!   - Every wake drains the member — with a session, without one, and after one ended: an
//!     endpoint whose last sender left is latched ready until a receive sees it empty, and a
//!     member nobody reads spins the loop. The stack's death (EOF) or a `CLOSED` on the
//!     session ends the session in that pass; the app then hears ONE absent record and
//!     nothing is reopened.
//!   - The levels are read at most once per pass, as timed exchanges.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `net_record.rs` (host: the record); QEMU `apphost: net applied`; board: the
//!   page follows the cable

mod wlan;

pub(super) use wlan::Wlan;

use alloc::string::String;
use alloc::vec::Vec;

use nexus_dsl_runtime::Value;
use nexus_net::client::{CallError, Session};
use nexus_net::layout::{event, IfStatus, SESSION_SOCK};
use nexus_net::wire::IfInfo;

use super::slots::NET;
use super::{device_for, raw_marker, tokens_for};
use crate::net_record::{ends_today, lease_left_s, link_first, shown, Record};

/// Events taken per pass; the loop does not wait while more are queued.
const DRAIN_PER_PASS: usize = 16;
/// Interfaces a machine has at most: the cable and the radio (RFC-0137).
const IFACES_MAX: usize = 2;

enum Link {
    /// `OPEN` is sent; its answer arrives on the pair.
    Opening,
    Open(Session),
    /// No session (refused, given way, or the stack is gone).
    Gone,
}

/// The app's side of the stack.
pub(super) struct Net {
    link: Link,
    /// The stack's request endpoint in this process.
    route: u32,
    /// This process's number for its session (two instances of an app share one identity).
    number: u32,
    /// `NetEvent::Changed` in the program.
    case: (u32, u32),
    /// The records the app last heard; none before the first.
    shown: Vec<Record>,
    /// Each interface's lease's end as last formatted, and the level it was formatted for
    /// (`IfInfo::config`): one level keeps one text, whatever second it is read in.
    until: [(u32, String); IFACES_MAX],
    /// A status session's interfaces as last heard (`STATUS`); a full session keeps none.
    status: [Option<IfStatus>; IFACES_MAX],
}

/// What one pass over the session's ring came to.
enum Pass {
    /// Nothing the screen could show.
    Quiet,
    /// An edge: the levels are read.
    Read,
    /// The session ended in this pass.
    Ended,
}

impl super::DslApp {
    /// At mount: an app that declares the event and holds the pair asks for its session and
    /// makes the pair's endpoint a member of `waitset`.
    pub(super) fn net_start(&mut self, waitset: Option<nexus_abi::Cap>) {
        let Some(case) = self.view.runtime.event_case("NetEvent", "Changed") else { return };
        let (Some(route), Some(ws)) = (nexus_sdk_routes::route_for_svc("net"), waitset) else {
            return;
        };
        // The pair exists only beside a granted route: cloning its SEND half is the probe.
        let Ok(send) = nexus_abi::cap_clone(NET.send) else { return };
        let number = nexus_abi::pid().unwrap_or(0);
        if Session::open_send(route.child_slot, send, number).is_err() {
            let _ = nexus_abi::cap_close(send);
            raw_marker("apphost: net session not asked (no network events)");
            return;
        }
        // From here on the member is drained on every wake (`net_woke`), whatever the session
        // becomes. Without the member the session's answer is never read: no events.
        if nexus_abi::waitset_add(ws, NET.recv).is_err() {
            raw_marker("apphost: net session not heard (no network events)");
            return;
        }
        self.net = Some(Net {
            link: Link::Opening,
            route: route.child_slot,
            number,
            case,
            shown: Vec::new(),
            until: [(0, String::new()), (0, String::new())],
            status: [None; IFACES_MAX],
        });
        self.wlan_start(ws);
    }

    /// Before the wait: `true` = the session's ring holds an event (or broke) — this pass does
    /// not wait, and the wake path takes it.
    pub(super) fn net_owed(&mut self) -> bool {
        match self.net.as_mut().map(|n| &mut n.link) {
            Some(Link::Open(session)) => !session.arm_park().unwrap_or(false),
            _ => false,
        }
    }

    /// After a wake that was not a window event: the session's answer or events, then the
    /// levels if they named one. Whether the app changed.
    pub(super) fn net_woke(&mut self) -> bool {
        let Some(net) = self.net.as_mut() else { return false };
        let mut infos = Vec::new();
        let mut statuses: Vec<IfStatus> = Vec::new();
        let mut radio = None;
        match net.pass() {
            Pass::Quiet => return false,
            Pass::Ended => {}
            // A status session asks nothing — the stack would refuse it: what it heard is all
            // there is to show, and the radio's driver is never asked for.
            Pass::Read if net.status_only() => statuses.extend(net.status.iter().flatten()),
            Pass::Read => {
                let Link::Open(session) = &mut net.link else { return false };
                // The edges this read answers are dropped first: one raised after it is kept.
                session.discard(|e| {
                    e.sock == SESSION_SOCK && matches!(e.kind, event::ADDR | event::LINK)
                });
                let levels = crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || {
                    levels(session, &mut infos)
                });
                match levels {
                    Ok(()) => {
                        let have = self.wlan.as_ref().and_then(Wlan::wants);
                        radio = have.map(|have| {
                            crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || {
                                session.radio(have)
                            })
                        });
                    }
                    // The interface asked for is not there: nothing to say, the session stays.
                    Err(CallError::Status(_)) => return false,
                    Err(_) => net.end("apphost: net session ended"),
                }
            }
        }
        let records = infos.iter().map(|info| {
            let until = self.lease_until(info);
            Record::of(info, until)
        });
        let mut records: Vec<Record> = records.collect();
        let status_only = !statuses.is_empty();
        records.extend(statuses.iter().map(Record::of_status));
        let mut records = shown(records);
        if status_only {
            records = link_first(records);
        }
        let changed = self.net_show(records);
        radio.is_some_and(|answer| self.wlan_introduced(answer)) | changed
    }

    /// Dispatches `records` when the screen would show another thing.
    fn net_show(&mut self, records: Vec<Record>) -> bool {
        let Some(net) = self.net.as_mut() else { return false };
        // An app that never heard of an interface is not told that there is none.
        let same =
            if net.shown.is_empty() { records == [Record::absent()] } else { net.shown == records };
        if same {
            return false;
        }
        let (event, case) = net.case;
        net.shown = records;
        let rows = self.net.iter().flat_map(|net| &net.shown);
        let rows = rows.map(|record| self.net_value(record)).collect();
        let changed =
            self.dispatched(|app| app.host_event(event, case, alloc::vec![Value::List(rows)]));
        if changed {
            // One-shot end-to-end proof: the stack's level changed what an app shows.
            static APPLIED: crate::proof_line::OnceLine = crate::proof_line::OnceLine::new();
            if APPLIED.claim() {
                raw_marker("apphost: net applied");
            }
        }
        changed
    }

    /// The lease's end in the user's zone: its time of day within a day, else its date as the
    /// clock writes it. Empty without a lease or without wall time (never a made-up time) —
    /// also while effect calls are in flight and nothing is cached: the wall clock is not asked
    /// then (`svc_call::exchange`), the next net event derives it again.
    fn lease_until(&mut self, info: &IfInfo) -> String {
        let Some(left_s) = lease_left_s(info) else { return String::new() };
        let index = usize::from(info.ifindex);
        if let Some((config, text)) = self.net.as_ref().and_then(|net| net.until.get(index)) {
            if *config == info.config && !text.is_empty() {
                return text.clone();
            }
        }
        let Some(zone) = tz_lite::zone(&self.clock_tz) else { return String::new() };
        let Ok(Some(now_ns)) = crate::time_client::walltime_now() else {
            return String::new();
        };
        let civil =
            tz_lite::to_civil(now_ns.saturating_add(u64::from(left_s) * 1_000_000_000), zone);
        let text = if ends_today(left_s) {
            let mut hm = [0u8; 8];
            let n = tz_lite::format_hm(&civil, self.clock_hour24, &mut hm);
            String::from(core::str::from_utf8(&hm[..n]).unwrap_or(""))
        } else {
            super::clock::date_text(&self.locale_tag, &civil)
        };
        if let Some(until) = self.net.as_mut().and_then(|net| net.until.get_mut(index)) {
            *until = (info.config, text.clone());
        }
        text
    }

    /// Raises a host event into the program. Whether the app changed.
    pub(super) fn host_event(&mut self, event: u32, case: u32, payload: Vec<Value>) -> bool {
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale = super::app_locale!(self);
        match self.view.dispatch(tokens, &device, &locale, &mut self.host, event, case, payload) {
            Ok(nexus_dsl_runtime::Damage::Layout) => {
                self.relayout_bounded();
                true
            }
            Ok(nexus_dsl_runtime::Damage::Paint) => true,
            _ => false,
        }
    }

    /// `record` as a `NetIface` (`record_of`: the fields the program names).
    fn net_value(&self, record: &Record) -> Value {
        let text = |s: &str| Value::Str(String::from(s));
        self.record_of([
            ("index", Value::Int(i64::from(record.index))),
            ("medium", text(record.medium)),
            ("enabled", Value::Bool(record.enabled)),
            ("status", text(record.state)),
            ("link", Value::Bool(record.link)),
            ("speed", text(&record.speed)),
            ("address", text(&record.address)),
            ("gateway", text(&record.gateway)),
            ("dns", text(&record.dns)),
            ("source", text(record.source)),
            ("leaseUntil", text(&record.lease_until)),
            ("mac", text(&record.mac)),
        ])
    }
}

/// Every interface's level, in the order of their numbers.
fn levels(session: &mut Session, out: &mut Vec<IfInfo>) -> Result<(), CallError> {
    let first = session.if_info_of(0)?;
    let count = usize::from(first.ifaces).min(IFACES_MAX);
    out.push(first);
    for index in 1..count {
        out.push(session.if_info_of(index as u8)?);
    }
    Ok(())
}

/// Keeps one `STATUS` word; `false` = not a word of the contract, or of no interface here.
fn heard(status: &mut [Option<IfStatus>; IFACES_MAX], word: u32) -> bool {
    let Some(now) = IfStatus::from_word(word) else { return false };
    let Some(place) = status.get_mut(usize::from(now.ifindex)) else { return false };
    *place = Some(now);
    true
}

impl Net {
    /// The stack gave this app the status right alone.
    fn status_only(&self) -> bool {
        matches!(&self.link, Link::Open(session) if session.status_only())
    }

    /// The session is over: what its endpoint still holds goes, and it is said.
    fn end(&mut self, line: &str) {
        self.link = Link::Gone;
        self.status = [None; IFACES_MAX];
        drain_pair();
        raw_marker(line);
    }

    /// The session's answer or its events.
    fn pass(&mut self) -> Pass {
        match core::mem::replace(&mut self.link, Link::Gone) {
            Link::Gone => {
                drain_pair();
                Pass::Quiet
            }
            Link::Opening => match Session::open_answer(self.route, NET, NET.recv, self.number) {
                Ok(Some(session)) => {
                    let status_only = session.status_only();
                    self.link = Link::Open(session);
                    if status_only {
                        // Its levels came with the answer, as events: this pass takes them.
                        raw_marker("apphost: net status session (no address, no socket)");
                        return self.pass();
                    }
                    Pass::Read
                }
                Ok(None) => {
                    self.link = Link::Opening;
                    Pass::Quiet
                }
                Err(_) => {
                    self.end("apphost: net session refused (no network events)");
                    Pass::Ended
                }
            },
            Link::Open(mut session) => {
                session.disarm();
                let mut read = false;
                let mut alive = session.drain_wakes().is_ok();
                let mut taken = 0;
                while alive && taken < DRAIN_PER_PASS {
                    match session.next_event() {
                        Ok(Some(e)) if e.sock == SESSION_SOCK => match e.kind {
                            event::ADDR | event::LINK => read = true,
                            event::STATUS if session.status_only() => {
                                read |= heard(&mut self.status, e.a);
                            }
                            event::CLOSED => alive = false,
                            _ => {}
                        },
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => alive = false,
                    }
                    taken += 1;
                }
                if !alive {
                    self.end("apphost: net session ended");
                    return Pass::Ended;
                }
                read |= session.take_rescan();
                self.link = Link::Open(session);
                if read {
                    Pass::Read
                } else {
                    Pass::Quiet
                }
            }
        }
    }
}

/// Empties the pair's endpoint without a session to read it: what is queued is dropped with
/// what it moved, and the receive that finds it empty takes the member's latch.
fn drain_pair() {
    let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_NONBLOCK;
    let mut buf = [0u8; 16];
    loop {
        let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
        match nexus_abi::ipc_recv_v1(NET.recv, &mut hdr, &mut buf, flags, 0) {
            Ok(_) => {
                if (hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0 {
                    let _ = nexus_abi::cap_close(hdr.src);
                }
            }
            Err(_) => return,
        }
    }
}
