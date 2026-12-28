// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The WiFi chip's driver and the SD host's owner ended, and back (TASK-0248 P2, RFC-0134,
//! RFC-0135). The harness ends `wifid` twice and `sdhostd` once, each with the chip running and no
//! register written. A dead `wifid` comes back over an open that resets the chip; a dead `sdhostd`
//! takes `wifid` with it (its doorbell ends), resets both hosts of the page, claims it — which
//! frees what the dead one had named to them — and the chip's driver starts on the new one.
//!
//! Every wait ends by an answer or a death. The question goes into the queue behind the crash
//! request, so only a new instance answers it: the dead one's ends with it, and the next ask for
//! the route parks until init has the new one. `wifid` answers once its firmware did. A service
//! that init never started answers nothing and never dies: the harness's FAIL witness ends that
//! wait. init's record must show exactly these restarts.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the board profile; `scripts/check-wlan.sh` judges the services', the
//!   kernel's and init's own lines in order

use nexus_driverkit::{netring::control as net, sdio::control as sdio};
use nexus_ipc::exchange;
use nexus_ipc::route::NonceMismatchBudget;
use nexus_ipc::timer::Waitset;

use super::pinched_restart::{resolve, restart_count};
use crate::markers::emit_line;
use crate::os_lite::settings_watch::probe_timer;

/// The FAIL witness of one answer: init's backoff, the page's resets, the chip's start.
const ANSWER_MS: u64 = 15_000;

/// How a question ended.
enum Heard {
    Answer,
    /// The instance it reached is gone.
    Death,
    Nothing,
}

/// Asks on a channel of its own, whose one sender is the service: its death ends the wait, and an
/// answer behind the witness reaches nobody else.
fn asked(send: u32, frame: &[u8]) -> Heard {
    let Some(reply) = exchange::mint_reply_channel(NonceMismatchBudget::new(64)) else {
        return Heard::Nothing;
    };
    let heard = if exchange::send_with_cap(send, frame, reply.send).is_ok() {
        listen(reply.recv)
    } else {
        let _ = nexus_abi::cap_close(reply.send);
        Heard::Death
    };
    let _ = nexus_abi::cap_close(reply.recv);
    heard
}

/// Whether the instance behind `send` is gone: it was asked to end, and what is asked behind that
/// dies with it. The wait is its last.
pub(crate) fn died(send: u32) -> bool {
    matches!(asked(send, &net::request(net::OP_STATS)), Heard::Death)
}

fn listen(recv: u32) -> Heard {
    let Ok(mut timer) = probe_timer() else {
        return Heard::Nothing;
    };
    let heard = match Waitset::over(&[recv, timer.recv_slot()]) {
        Ok(waiter) => {
            timer.arm_in(ANSWER_MS * 1_000_000);
            let heard = loop {
                match waiter.wait() {
                    // A frame, or the end: the receive returns at once.
                    Ok(0) => {
                        break match exchange::recv_reply(recv, &mut [0u8; 16]) {
                            Ok(_) => Heard::Answer,
                            Err(_) => Heard::Death,
                        }
                    }
                    Ok(_) if timer.drain() => break Heard::Nothing,
                    Ok(_) => {}
                    Err(_) => break Heard::Nothing,
                }
            };
            waiter.close();
            heard
        }
        Err(_) => Heard::Nothing,
    };
    timer.disarm();
    let _ = timer.drain();
    timer.close();
    heard
}

/// A service under test: its name, its requests, its route's capability.
struct Victim {
    name: &'static str,
    ask: [u8; 4],
    crash: [u8; 4],
    route: Option<u32>,
}

impl Victim {
    /// Waits until an instance answers; `false` = init gave the service up, or never started it.
    fn serves(&mut self) -> bool {
        loop {
            let Some(send) = resolve(self.name, &mut self.route) else {
                return false;
            };
            match asked(send, &self.ask) {
                Heard::Answer => return true,
                Heard::Death => {}
                Heard::Nothing => return false,
            }
        }
    }

    /// Asks the instance that serves to end.
    fn end(&self) -> bool {
        self.route.is_some_and(|send| exchange::send_request(send, &self.crash).is_ok())
    }
}

fn restarts(chip: &mut Victim, host: &mut Victim) -> bool {
    let before = (restart_count(chip.name), restart_count(host.name));
    for _ in 0..2 {
        if !(chip.serves() && chip.end()) {
            return false;
        }
    }
    if !(chip.serves() && host.serves() && host.end() && host.serves() && chip.serves()) {
        return false;
    }
    let after = (restart_count(chip.name), restart_count(host.name));
    after == (before.0 + 3, before.1 + 1)
}

/// The proof.
pub(crate) fn restart_proof() {
    let mut chip = Victim {
        name: "wifid",
        ask: net::request(net::OP_STATS),
        crash: net::request(net::OP_SELFTEST_CRASH),
        route: None,
    };
    let frame = |frame: sdio::Frame| {
        let ([a, b, c, d, ..], _) = frame.encode();
        [a, b, c, d]
    };
    let mut host = Victim {
        name: "sdhostd",
        ask: frame(sdio::Frame::Stats),
        crash: frame(sdio::Frame::SelftestCrash),
        route: None,
    };
    emit_line(if restarts(&mut chip, &mut host) {
        crate::markers::M_SELFTEST_WLAN_DRIVER_RESTART_OK
    } else {
        crate::markers::M_SELFTEST_WLAN_DRIVER_RESTART_FAIL
    });
}
