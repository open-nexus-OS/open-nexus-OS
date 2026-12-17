// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the app's own session with the network stack (ADR-0111, TASK-0139) — how the
//! stack's link and lease events reach a DSL store without a poll. An app that declares
//! `NetEvent::Changed` AND holds the network pair (execd mints it beside a granted `net`
//! route, `nexus-sdk-routes`) gets one stack session on that pair; its endpoint is a member of
//! the event loop's waitset. After a pass in which the session's ring held an address or link
//! edge the level is read once (`IF_INFO`) and, when what the screen shows changed
//! (`crate::net_record`), `NetEvent::Changed(List<NetIface>)` is dispatched. Any other app
//! runs none of this: no session, no member, no call.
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
//!   - The level is read at most once per pass, as a timed exchange.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `net_record.rs` (host: the record); QEMU `apphost: net applied`; board: the
//!   page follows the cable

use alloc::string::String;
use alloc::vec::Vec;

use nexus_dsl_runtime::Value;
use nexus_net::client::{CallError, Session};
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::IfInfo;

use super::slots::NET;
use super::{device_for, raw_marker, tokens_for};
use crate::net_record::{ends_today, lease_left_s, Record};

/// Events taken per pass; the loop does not wait while more are queued.
const DRAIN_PER_PASS: usize = 16;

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
    /// The record the app last heard.
    shown: Option<Record>,
    /// The lease's end as last formatted, and the level it was formatted for
    /// (`IfInfo::config`): one level keeps one text, whatever second it is read in.
    until: (u32, String),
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
            shown: None,
            until: (0, String::new()),
        });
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
    /// level if they named one. Whether the app changed.
    pub(super) fn net_woke(&mut self) -> bool {
        let Some(net) = self.net.as_mut() else { return false };
        let mut read = false;
        match core::mem::replace(&mut net.link, Link::Gone) {
            Link::Gone => {
                drain_pair();
                return false;
            }
            Link::Opening => match Session::open_answer(net.route, NET, NET.recv, net.number) {
                Ok(Some(session)) => {
                    net.link = Link::Open(session);
                    read = true;
                }
                Ok(None) => {
                    net.link = Link::Opening;
                    return false;
                }
                Err(_) => {
                    drain_pair();
                    raw_marker("apphost: net session refused (no network events)");
                }
            },
            Link::Open(mut session) => {
                session.disarm();
                let mut alive = session.drain_wakes().is_ok();
                let mut taken = 0;
                while alive && taken < DRAIN_PER_PASS {
                    match session.next_event() {
                        Ok(Some(e)) if e.sock == SESSION_SOCK => match e.kind {
                            event::ADDR | event::LINK => read = true,
                            event::CLOSED => alive = false,
                            _ => {}
                        },
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => alive = false,
                    }
                    taken += 1;
                }
                if alive {
                    read |= session.take_rescan();
                    net.link = Link::Open(session);
                } else {
                    drain_pair();
                    raw_marker("apphost: net session ended");
                }
            }
        }
        let level = match &mut net.link {
            Link::Open(_) if !read => return false,
            Link::Open(session) => {
                // The edges this read answers are dropped first: one raised after it is kept.
                session.discard(|e| {
                    e.sock == SESSION_SOCK && matches!(e.kind, event::ADDR | event::LINK)
                });
                Some(crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || session.if_info()))
            }
            _ => None,
        };
        let info = match level {
            Some(Ok(info)) => Some(info),
            // The interface asked for is not there: nothing to say, the session stays.
            Some(Err(CallError::Status(_))) => return false,
            Some(Err(_)) => {
                net.link = Link::Gone;
                drain_pair();
                raw_marker("apphost: net session ended");
                None
            }
            None => None,
        };
        let record = match info {
            Some(info) => {
                let until = self.lease_until(&info);
                Record::of(&info, until)
            }
            None => Record::absent(),
        };
        let Some(net) = self.net.as_mut() else { return false };
        // An app that never heard of an interface is not told that there is none.
        let same = match net.shown.as_ref() {
            Some(shown) => *shown == record,
            None => record == Record::absent(),
        };
        if same {
            return false;
        }
        net.shown = Some(record.clone());
        self.dispatched(|app| app.net_apply(&record))
    }

    /// The lease's end in the user's zone: its time of day within a day, else its date as the
    /// clock writes it. Empty without a lease or without wall time (never a made-up time).
    fn lease_until(&mut self, info: &IfInfo) -> String {
        let Some(left_s) = lease_left_s(info) else { return String::new() };
        if let Some(net) = self.net.as_ref() {
            if net.until.0 == info.config && !net.until.1.is_empty() {
                return net.until.1.clone();
            }
        }
        let (Some(now_ns), Some(zone)) =
            (crate::time_client::walltime_now(), tz_lite::zone(&self.clock_tz))
        else {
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
        if let Some(net) = self.net.as_mut() {
            net.until = (info.config, text.clone());
        }
        text
    }

    /// Dispatches `NetEvent::Changed([record])`. Whether the app changed.
    fn net_apply(&mut self, record: &Record) -> bool {
        let Some((event, case)) = self.net.as_ref().map(|n| n.case) else { return false };
        let value = Value::List(alloc::vec![self.net_value(record)]);
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale = super::app_locale!(self);
        let damage = self.view.dispatch(
            tokens,
            &device,
            &locale,
            &mut self.host,
            event,
            case,
            alloc::vec![value],
        );
        let changed = match damage {
            Ok(nexus_dsl_runtime::Damage::Layout) => {
                self.relayout_bounded();
                true
            }
            Ok(nexus_dsl_runtime::Damage::Paint) => true,
            _ => false,
        };
        if changed {
            // One-shot end-to-end proof: the stack's level changed what an app shows.
            static APPLIED: crate::proof_line::OnceLine = crate::proof_line::OnceLine::new();
            if APPLIED.claim() {
                raw_marker("apphost: net applied");
            }
        }
        changed
    }

    /// `record` as a `NetIface`: the fields the program names, sorted by symbol (the
    /// `Value::Record` contract). A field the program never reads has no symbol and is left out.
    fn net_value(&self, record: &Record) -> Value {
        let text = |s: &str| Value::Str(String::from(s));
        let named: [(&str, Value); 12] = [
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
        ];
        let mut fields: Vec<(u32, Value)> = Vec::new();
        for (name, value) in named {
            if let Some(sym) = self.symbols.iter().position(|s| s == name) {
                fields.push((sym as u32, value));
            }
        }
        fields.sort_by_key(|(sym, _)| *sym);
        Value::Record(fields)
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
