// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a WiFi driver's process (OS target): the ONE loop around a radio's device
//! (`netring::shell`) and its desk. Beside the ring and the line of every net driver it hears the
//! user's settings (a watch below `net.wlan.`), the answers of the services it asked, and the
//! surfaces (`nexus_wlan::app`). It asks and goes on: nobody it asks can hold the air up.
//!
//! The requests are answered on one inbox, one at a time, and a peer that dies ends its question
//! (EOF on the inbox). The frame a key comes in is wiped with the loop's buffer.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the desk and the frames on the host (tests/desk.rs); QEMU
//!   `SELFTEST: wlan sim join ok`

use alloc::vec::Vec;

use nexus_driverkit::netring::control::{self, CRASH_EXIT};
use nexus_driverkit::netring::shell::{Asked, Kernel, NetDriver, Shell};
use nexus_driverkit::netring::{Drained, STATE_ATTACHED, STATE_DOWN};
use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::{exchange, IpcError, ReplyCap};
use nexus_service_topology::SlotPair;
use nexus_wire::settingsd as settings;
use nexus_wlan::app;

use crate::asks::{Peer, REQUEST_MAX};
use crate::desk::Desk;

/// The user's settings of the radio, but its switch, which is the stack's word.
const SETTINGS: &str = "net.wlan.";
/// Apps that are told at once: every surface of the shell and Settings, with room.
const APPS_MAX: usize = 8;

/// The declared endpoints of a WiFi driver.
#[derive(Clone, Copy)]
pub struct Endpoints {
    /// The request endpoint: the stack, the harness, the surfaces.
    pub server: SlotPair,
    /// Its SEND half, for the stack to introduce this process by.
    pub own_request: u32,
    /// The stack's request endpoint.
    pub stack: u32,
    /// What wakes the driver for the chip: its line, or the doorbell of the bus it is behind.
    pub chip: u32,
    /// The RECV half of the ring's doorbell.
    pub ring: u32,
    /// The settings' push channel.
    pub watch: SlotPair,
    /// Where the answers come in.
    pub reply: SlotPair,
    pub timer: SlotPair,
    pub settingsd: u32,
    pub keystored: u32,
    pub rngd: u32,
}

/// A network device that is a radio.
pub trait Radio: NetDriver {
    fn desk(&mut self) -> &mut Desk;
    /// What the chip is behind is gone. A line of the chip's own never ends.
    fn chip_gone(&mut self) {}
    /// A frame of what the chip is behind, on this process's request endpoint; `true` = it was one.
    fn chip_frame(&mut self, _frame: &[u8], _sender: u64) -> bool {
        false
    }
    /// The chip answered. Until it did, the harness's question for the counters waits for it.
    fn answered(&self) -> bool {
        true
    }
}

struct Os;

impl Kernel for Os {
    fn line(&mut self, line: &str) {
        let _ = nexus_abi::debug_println(line);
    }
    fn complete(&mut self, irq: u32, _proof: Drained) {
        let _ = nexus_abi::irq_complete(irq);
    }
    fn notify(&mut self, stack: u32) {
        let _ = exchange::send_nonblocking(stack, &[1]);
    }
}

struct Service<D> {
    shell: Shell<D>,
    at: Endpoints,
    apps: Vec<ReplyCap>,
    /// Who asked for the counters before the chip answered.
    asker: Option<(ReplyCap, u64)>,
}

fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

impl<D: Radio> Service<D> {
    fn desk(&mut self) -> &mut Desk {
        self.shell.device().desk()
    }

    /// The driver's pass, then what the desk made of it. The stack's word about the switch comes
    /// first: off is off before anything else is done.
    fn drained(&mut self, now: u64) -> AfterDrain {
        let state = self.shell.device().stack_state().unwrap_or(0);
        self.desk().switch(state & (STATE_ATTACHED | STATE_DOWN) == STATE_ATTACHED, now);
        let idle = self.shell.drained(now, &mut Os);
        self.settle(now);
        if self.shell.device().answered() {
            if let Some((asker, sender)) = self.asker.take() {
                let stats = control::request(control::OP_STATS);
                match self.shell.request(&stats, sender, &mut Os) {
                    Asked::Answer(answer) => drop(asker.reply_and_close(&answer)),
                    Asked::Crash | Asked::Nothing => asker.close(),
                }
            }
        }
        if idle && !self.desk().has_actions() {
            AfterDrain::Park
        } else {
            AfterDrain::Again
        }
    }

    /// Sends the desk's next question, says its lines, tells the apps that the record moved.
    fn settle(&mut self, now: u64) {
        while let Some((ask, number)) = self.desk().next_ask() {
            let mut request = [0; REQUEST_MAX];
            let (peer, len) = ask.encode(number, &mut request);
            let to = match peer {
                Peer::Settings => self.at.settingsd,
                Peer::Vault => self.at.keystored,
                Peer::Entropy => self.at.rngd,
            };
            if exchange::send_call(to, self.at.reply, &request[..len]).is_err() {
                self.desk().unanswered(now);
            }
        }
        for line in self.desk().take_lines() {
            Os.line(&line);
        }
        if self.desk().record_moved() {
            self.tell_apps();
        }
    }

    /// One word to every app; an app that is gone is forgotten. A full queue holds the word already.
    fn tell_apps(&mut self) {
        for app in core::mem::take(&mut self.apps) {
            self.tell(app);
        }
    }

    fn tell(&mut self, app: ReplyCap) {
        match exchange::send_nonblocking(app.slot(), &app::moved()) {
            Ok(()) | Err(IpcError::WouldBlock) => self.apps.push(app),
            Err(_) => app.close(),
        }
    }

    fn on_app(&mut self, request: app::Request, responder: &mut Responder<'_>) {
        match request {
            app::Request::Watch => {
                let Some(app) = responder.take_cap() else { return };
                if self.apps.len() >= APPS_MAX {
                    // Some of them may have ended without a word since.
                    self.tell_apps();
                }
                if self.apps.len() < APPS_MAX {
                    self.tell(app);
                } else {
                    app.close();
                }
            }
            app::Request::State => {
                let state = app::state(self.desk().record());
                let _ = responder.reply(&state);
            }
            app::Request::Scan => {
                let taken = self.desk().user_scan(now_ns());
                let _ = responder.reply(&app::scan(taken));
            }
        }
    }
}

fn on_request<D: Radio>(
    service: &mut Service<D>,
    request: &Request<'_>,
    responder: &mut Responder<'_>,
) {
    if let Some(asked) = app::Request::decode(request.frame) {
        return service.on_app(asked, responder);
    }
    let sender = request.sender_service_id;
    if service.shell.device().chip_frame(request.frame, sender) {
        return;
    }
    let stats = control::parse_request(request.frame) == Ok(control::OP_STATS);
    if stats && control::from_harness(sender) && !service.shell.device().answered() {
        let asker = responder.take_cap().map(|cap| (cap, sender));
        if let Some((earlier, _)) = core::mem::replace(&mut service.asker, asker) {
            earlier.close();
        }
        return;
    }
    match service.shell.request(request.frame, sender, &mut Os) {
        Asked::Answer(answer) => {
            let _ = responder.reply(&answer);
        }
        Asked::Crash => nexus_abi::exit(CRASH_EXIT),
        // The responder closes a moved capability.
        Asked::Nothing => {}
    }
}

/// Follows the settings: a SEND half of the watch channel goes to settingsd, whose registration
/// burst is what stands. Without it the radio stays off.
fn follow_settings(at: &Endpoints) -> bool {
    let mut request = [0u8; 4 + 1 + settings::WATCH_PREFIX_MAX];
    let Some(len) = settings::encode_watch_req(SETTINGS, &mut request) else { return false };
    let Ok(half) = nexus_abi::cap_clone(at.watch.send) else { return false };
    let sent = exchange::send_with_cap(at.settingsd, &request[..len], half).is_ok();
    if !sent {
        let _ = nexus_abi::cap_close(half);
    }
    sent
}

/// The stack introduces this process to the surfaces (RFC-0136): the declared SEND half of its own
/// request endpoint moves there, once per start. This process only receives on it.
fn introduce(at: &Endpoints) -> bool {
    let frame = control::request(control::OP_DESK);
    exchange::send_with_cap(at.stack, &frame, at.own_request).is_ok()
}

/// The members of the loop, in the order they are declared.
const CHIP: usize = 0;
const REPLY: usize = 3;

/// Runs `dev` until this process ends.
pub fn serve<D: Radio>(at: Endpoints, dev: D) -> ! {
    let mut service = Service { shell: Shell::new(dev), at, apps: Vec::new(), asker: None };
    if !follow_settings(&at) {
        Os.line(&alloc::format!("{}: held (no settings)", D::NAME));
    }
    // A driver without a device is nobody to show: the stack takes no desk of one.
    if service.shell.device().stack().is_some() && !introduce(&at) {
        Os.line(&alloc::format!("{}: held (no surface can ask)", D::NAME));
    }
    ServiceLoop::new(D::NAME, at.server, on_request::<D>)
        .with_notifies([
            NotifySource {
                recv_slot: at.chip,
                on_frame: |s: &mut Service<D>, _, _| s.shell.on_irq(),
            },
            NotifySource { recv_slot: at.ring, on_frame: |s, _, _| s.shell.on_ring() },
            NotifySource {
                recv_slot: at.watch.recv,
                on_frame: |s, _, frame| {
                    if let Some((flags, key, value)) = settings::decode_event(frame) {
                        let anew = flags & settings::EVENT_FLAG_RESYNC == 0;
                        s.desk().setting(key, value, anew, now_ns());
                    }
                },
            },
            NotifySource {
                recv_slot: at.reply.recv,
                on_frame: |s, _, frame| s.desk().answer(frame, now_ns()),
            },
        ])
        .with_deadlines(
            at.timer,
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: |s: &Service<D>| s.shell.next_deadline(),
                run: |s: &mut Service<D>, _| s.shell.on_deadline(),
            }],
        )
        .on_notify_closed(|s, index| match index {
            CHIP => s.shell.device().chip_gone(),
            // Only while a question is out: the inbox has no sender between two of them.
            REPLY => s.desk().unanswered(now_ns()),
            _ => {}
        })
        .on_drained(|s, now| s.drained(now))
        .wiping_frames()
        .run(&mut service)
}
