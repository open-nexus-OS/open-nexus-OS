// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the clipboardd service on the OS target. Runs `nexus_ipc::service_loop`
//! over the declared server slots init pinned (no route ask), says
//! `clipboardd: ready` once the history and the gate exist, then answers one
//! request at a time through [`crate::answer::Clipboard::answer`] with the
//! kernel-attributed sender id.
//! Replies ride the moved reply cap; a focus push (fire-and-forget, no cap) is
//! never answered, and no reply is ever a blocking send without a cap — a
//! client that did not wait for one must not wedge the authority.
//! The loop's one declared deadline is the end of a secret, armed only while one is held. What a
//! secret passed through is wiped: the request buffer after every frame, the reply buffer after a
//! paste of it (the loop answers on the cap at once, so no copy of the reply waits anywhere).
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the loop is QEMU-proven (`clipboardd: ready`, the selftest's
//!   `SELFTEST: clipboard gate ok`, the visible lane's `SELFTEST: ui v7 clipboard ok`)

extern crate alloc;

use alloc::vec::Vec;

use nexus_ipc::service_loop::{DeadlineKind, DeadlineSource, Request, Responder, ServiceLoop};
use nexus_service_topology::slots::clipboardd as topo;
use nexus_wire::clipboardd as wire;
use zeroize::Zeroize as _;

use crate::answer::{self, Clipboard, Line, Outcome};
use crate::secret::NO_CLOCK;

pub type Result<T> = core::result::Result<T, &'static str>;

/// Denials and foreign focus pushes logged per boot; the rest are counted
/// silently (a misbehaving client must not flood the log).
const NOISY_LINES_MAX: u32 = 8;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

/// What the loop's request handler works on.
struct State {
    clipboard: Clipboard,
    /// ONE reply buffer for the service lifetime.
    out: Vec<u8>,
    noisy: u32,
}

/// The loop is `nexus_ipc::service_loop` over the request endpoint and one deadline.
/// It never returns: a disconnected or defective endpoint ends the process there, with a line.
pub fn service_main_loop() -> Result<()> {
    let mut state = State {
        clipboard: Clipboard::new(nexus_abi::service_id_from_name(b"windowd")),
        out: alloc::vec![0u8; wire::REPLY_MAX_BYTES],
        noisy: 0,
    };
    let _ = nexus_service_entry::ready("clipboardd: ready");
    nexus_abi::service_verdict_flush("clipboardd");
    ServiceLoop::new("clipboardd", topo::SERVER, on_request)
        .with_deadlines(
            topo::TIMER,
            // The design fixes it (RFC-0094 "A secret"): a minute to paste it.
            [DeadlineSource {
                kind: DeadlineKind::Design,
                slack_ns: 0,
                next: |state: &State| state.clipboard.deadline(),
                run: |state: &mut State, now_ns| {
                    state.clipboard.on_deadline(now_ns);
                    say_secret_end(state);
                },
            }],
        )
        .wiping_frames()
        .run(&mut state)
}

fn say_secret_end(state: &mut State) {
    if let Some(end) = state.clipboard.take_secret_end() {
        let mut line = Line::new();
        if answer::end_marker(end, &mut line) {
            emit(line.as_str());
        }
    }
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let now_ns = nexus_abi::nsec().unwrap_or(NO_CLOCK);
    let sender = request.sender_service_id;
    let (n, outcome) = state.clipboard.answer(request.frame, sender, now_ns, &mut state.out);
    say_secret_end(state);
    let bounded = matches!(outcome, Outcome::Denied { .. } | Outcome::FocusRejected);
    if !bounded || state.noisy < NOISY_LINES_MAX {
        state.noisy += u32::from(bounded);
        let mut line = Line::new();
        if answer::marker(&outcome, &mut line) {
            emit(line.as_str());
        }
    }
    if let Outcome::Restored { proof: true, .. } = outcome {
        emit(answer::SELFTEST_UI_V7_CLIPBOARD_OK);
    }
    // No cap, no reply; a cap with nothing to say is closed by the loop.
    if n > 0 {
        let _ = responder.reply(&state.out[..n]);
    }
    if outcome == Outcome::SecretRead {
        // The slice: a `Vec`'s own `zeroize` would also empty the one reply buffer.
        state.out.as_mut_slice().zeroize();
    }
}
