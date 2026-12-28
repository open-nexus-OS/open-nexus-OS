// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the app hears the machine's radio (RFC-0136, "App-facing wire"; TASK-0378): how the state
//! of the WiFi driver reaches a DSL store without a poll. An app that declares `WlanEvent::RadioChanged`
//! and has a stack session (`probe/net.rs`) asks the stack for the driver whenever it reads the
//! network's level; the driver then speaks on a pair of the app's own, a member of the event loop's
//! waitset. `crate::wlan_feed` is the order of things, `crate::wlan_record` what the screen shows.
//!
//! The loop's rules:
//!   - Every wake drains the pair — with a driver, without one, and after one ended: an endpoint
//!     whose last sender left is latched ready until a receive sees it empty.
//!   - That a driver ended is heard from the stack (its `LINK` edge, then who drives the radio now,
//!     or a request it no longer takes): the app's own SEND half keeps the pair open, for execd
//!     minted it and owns it.
//!   - Nothing here waits for the driver: it faces the air, and may not hold up a frame.
//!   - A record that does not parse is dropped, the last one stays, and it is said once.
//! OWNERS: @runtime @ui
//! STATUS: Experimental (TASK-0378)
//! API_STABILITY: Internal
//! TEST_COVERAGE: `wlan_feed.rs`, `wlan_record.rs` (host); QEMU `apphost: wlan watched`,
//!   `apphost: wlan applied`

use alloc::string::String;
use alloc::vec::Vec;

use nexus_dsl_runtime::Value;
use nexus_net::client::{CallError, RadioDriver};
use nexus_net::wire::status;
use nexus_service_topology::slots::app_child::RADIO;
use nexus_wlan::app::{Heard, Request, FRAME_MAX};

use crate::effect_wlan::{ask_driver, note_driver};
use crate::probe::DslApp;
use crate::proof_line::raw_marker;
use crate::wlan_feed::{Act, Feed, Introduced};
use crate::wlan_record::Shown;

/// The app's side of the radio's driver.
pub(in crate::probe) struct Wlan {
    feed: Feed,
    /// `WlanEvent::RadioChanged` in the program.
    case: (u32, u32),
    /// What the app last heard; at first, that there is no radio.
    shown: Shown,
    /// A record that did not parse was said.
    said_bad: bool,
}

/// The stack's answer in the reducer's words; `None` = it said nothing about the driver.
fn introduced(answer: Result<RadioDriver, CallError>) -> Option<Introduced> {
    match answer {
        Ok(RadioDriver::Same) => Some(Introduced::Same),
        Ok(RadioDriver::New { generation, driver }) => Some(Introduced::New { generation, driver }),
        Ok(RadioDriver::None) => Some(Introduced::None),
        Err(CallError::Status(status::DENY)) => Some(Introduced::Denied),
        Err(_) => None,
    }
}

impl Wlan {
    /// The number to ask the stack with; `None` = not to ask.
    pub(super) fn wants(&self) -> Option<u32> {
        self.feed.wants()
    }

    /// Carries out `acts`; `true` = there is no radio any more.
    fn carry_out(&mut self, acts: Vec<Act>) -> bool {
        let mut absent = false;
        for act in acts {
            let sent = match act {
                Act::Close(driver) => {
                    let _ = nexus_abi::cap_close(driver);
                    true
                }
                Act::Watch(driver) => {
                    let sent = ask_driver(driver, Request::Watch);
                    if let (true, Some(generation)) = (sent, self.feed.wants()) {
                        raw_marker(&alloc::format!("apphost: wlan watched (gen={generation})"));
                    }
                    sent
                }
                Act::Ask(driver) => ask_driver(driver, Request::State),
                Act::Absent => {
                    raw_marker("apphost: wlan absent");
                    absent = true;
                    true
                }
                Act::SayDenied => {
                    raw_marker("apphost: wlan not shown (this app may not look)");
                    true
                }
            };
            if !sent {
                // The driver takes no more: it is gone, or not one to wait for.
                let ended = self.feed.ended();
                absent |= self.carry_out(ended);
            }
        }
        note_driver(self.feed.driver());
        absent
    }

    /// Empties the pair: the record that came last, if one did, and whether the driver is gone.
    fn drain(&mut self) -> (Option<Shown>, bool) {
        let flags =
            nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_EOF;
        let mut frame = [0u8; FRAME_MAX + 1];
        let mut news = None;
        loop {
            let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
            let len = match nexus_abi::ipc_recv_v1(RADIO.recv, &mut hdr, &mut frame, flags, 0) {
                Ok(len) => len,
                Err(nexus_abi::IpcError::PeerClosed) => return (news, true),
                Err(_) => return (news, false),
            };
            if hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE != 0 {
                let _ = nexus_abi::cap_close(hdr.src);
            }
            let next = match Heard::decode(frame.get(..len).unwrap_or(&[])) {
                Some(Heard::Moved) => self.feed.moved(),
                Some(Heard::State(record)) => {
                    news = Some(Shown::of(&record));
                    self.feed.answered()
                }
                // Taken or not, what comes of it is in the record.
                Some(Heard::Scan(_)) => None,
                None => {
                    if !core::mem::replace(&mut self.said_bad, true) {
                        raw_marker("apphost: wlan record dropped (it is none)");
                    }
                    self.feed.answered()
                }
            };
            if self.carry_out(next.into_iter().collect()) {
                return (news, true);
            }
        }
    }
}

impl DslApp {
    /// Beside the stack's session: an app that declares the event makes its radio pair a member of
    /// `waitset`. Without the pair it hears no radio.
    pub(super) fn wlan_start(&mut self, waitset: nexus_abi::Cap) {
        let Some(case) = self.view.runtime.event_case("WlanEvent", "RadioChanged") else { return };
        if nexus_abi::waitset_add(waitset, RADIO.recv).is_err() {
            raw_marker("apphost: wlan not heard (no radio pair)");
            return;
        }
        self.wlan =
            Some(Wlan { feed: Feed::default(), case, shown: Shown::absent(), said_bad: false });
    }

    /// The stack answered who drives the radio. Whether the app changed.
    pub(super) fn wlan_introduced(&mut self, answer: Result<RadioDriver, CallError>) -> bool {
        let Some(wlan) = self.wlan.as_mut() else { return false };
        let Some(introduced) = introduced(answer) else { return false };
        let acts = wlan.feed.introduced(introduced);
        wlan.carry_out(acts) && self.wlan_show(Shown::absent())
    }

    /// After a wake that was not a window event: what the driver said. Whether the app changed.
    pub(in crate::probe) fn wlan_woke(&mut self) -> bool {
        let Some(wlan) = self.wlan.as_mut() else { return false };
        let (news, gone) = wlan.drain();
        if gone {
            let ended = wlan.feed.ended();
            wlan.carry_out(ended);
            return self.wlan_show(Shown::absent());
        }
        news.is_some_and(|shown| self.wlan_show(shown))
    }

    /// Dispatches `WlanEvent::RadioChanged` when the screen would show another thing.
    fn wlan_show(&mut self, shown: Shown) -> bool {
        let Some(wlan) = self.wlan.as_mut().filter(|wlan| wlan.shown != shown) else {
            return false;
        };
        wlan.shown = shown;
        let (event, case) = wlan.case;
        let values = self.wlan_values();
        let changed = self.dispatched(|app| app.host_event(event, case, values));
        if changed {
            // One-shot end-to-end proof: the driver's record changed what an app shows.
            static APPLIED: crate::proof_line::OnceLine = crate::proof_line::OnceLine::new();
            if APPLIED.claim() {
                raw_marker("apphost: wlan applied");
            }
        }
        changed
    }

    /// The radio's words, then the networks as `WlanNet`s (`record_of`: the fields the program names).
    fn wlan_values(&self) -> Vec<Value> {
        let text = |s: &str| Value::Str(String::from(s));
        let Some(shown) = self.wlan.as_ref().map(|wlan| &wlan.shown) else { return Vec::new() };
        let networks = shown.networks.iter().map(|net| {
            self.record_of([
                ("id", text(&net.id)),
                ("name", text(&net.name)),
                ("security", text(net.security)),
                ("icon", text(net.icon)),
                ("band", text(net.band)),
                ("known", Value::Bool(net.known)),
                ("joined", Value::Bool(net.joined)),
                ("auto", Value::Bool(net.auto)),
            ])
        });
        alloc::vec![
            text(shown.radio),
            text(shown.status),
            text(shown.error),
            text(&shown.name),
            text(shown.icon),
            Value::List(networks.collect()),
        ]
    }
}
