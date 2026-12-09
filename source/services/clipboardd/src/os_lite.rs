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
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the loop is QEMU-proven (`clipboardd: ready`, the selftest's
//!   `SELFTEST: clipboard gate ok`, the visible lane's `SELFTEST: ui v7 clipboard ok`)

extern crate alloc;

use alloc::vec::Vec;

use nexus_ipc::service_loop::{Request, Responder, ServiceLoop};
use nexus_wire::clipboardd as wire;

use crate::answer::{self, Clipboard, Line, Outcome};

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

/// The loop is `nexus_ipc::service_loop` (request endpoint only: the blocking one-trap form).
/// It never returns: a disconnected or defective endpoint ends the process there, with a line.
pub fn service_main_loop() -> Result<()> {
    let mut state = State {
        clipboard: Clipboard::new(nexus_abi::service_id_from_name(b"windowd")),
        out: alloc::vec![0u8; wire::REPLY_MAX_BYTES],
        noisy: 0,
    };
    let _ = nexus_service_entry::ready("clipboardd: ready");
    nexus_abi::service_verdict_flush("clipboardd");
    ServiceLoop::new("clipboardd", nexus_service_topology::slots::clipboardd::SERVER, on_request)
        .run(&mut state)
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let (n, outcome) =
        state.clipboard.answer(request.frame, request.sender_service_id, &mut state.out);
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
}
