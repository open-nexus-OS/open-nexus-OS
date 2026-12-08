// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the loop's side of a DSL effect's service call (TASK-0367 P5): the calls the
//! effects asked go out before the loop sleeps, a reply on the `@reply` inbox ends the call its
//! sender has in flight (`svc_calls.rs`), the effect runs on to its value or its next call
//! (`effect_replay.rs`) and the plan resumes in the view — its damage settles like a dispatch's.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the order `svc_calls_tests.rs`, the plan `effects_pending.rs` (host); QEMU the
//!   app ladder (`apphost: ui wait (`)

use super::DslApp;
use crate::effect_host::{raw_marker, FILES_REPLY_BUF};
use crate::svc_calls::Ended;
use alloc::vec::Vec;
use nexus_dsl_runtime::{ResumeAnswer, Ticket, Value};

/// Replies refused for naming no call are said once per process (a peer's noise is no log flood).
static REFUSED_SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

impl DslApp {
    /// Whether a call waits to go out — the loop sends before it sleeps.
    pub(super) fn calls_owed(&self) -> bool {
        self.host.replay.calls.borrow().owed()
    }

    /// Reads the replies that arrived, sends what waits, and resumes every plan whose effect came
    /// to its value. `true` when the model changed.
    pub(super) fn calls_woke(&mut self) -> bool {
        let mut ended: Vec<Ended<crate::effect_replay::Job>> = Vec::new();
        let mut buf = alloc::vec![0u8; FILES_REPLY_BUF];
        while let Some((n, sid)) = crate::svc_call::recv_reply(&mut buf) {
            match self.host.replay.calls.borrow_mut().answer(sid, &buf[..n]) {
                Some(e) => ended.push(e),
                None => {
                    if !REFUSED_SAID.swap(true, core::sync::atomic::Ordering::Relaxed) {
                        raw_marker("apphost: reply refused (no call in flight to its sender)");
                    }
                }
            }
        }
        let mut changed = false;
        loop {
            self.host.replay.calls.borrow_mut().pump(crate::svc_call::send_call, &mut ended);
            if ended.is_empty() {
                break;
            }
            for e in core::mem::take(&mut ended) {
                if let Some((ticket, result)) = self.host.advance(e) {
                    changed |= self.dispatched(|app| {
                        let damage = app.resume(ticket, result);
                        app.settle(damage)
                    });
                }
            }
        }
        crate::ui_wait::note_pending(self.view.pending_plans());
        changed
    }

    /// The plan waiting on `ticket` resumes with `result`; the layout waits for `settle`.
    fn resume(
        &mut self,
        ticket: u64,
        result: Result<Value, u32>,
    ) -> Option<nexus_dsl_runtime::Damage> {
        let tokens = super::tokens_for(self.theme_mode);
        let device = super::device_for(
            self.shell_profile,
            self.w,
            &self.locale_tag,
            &self.keymap,
            self.theme_mode,
        );
        let locale = super::app_locale!(self);
        let answer = ResumeAnswer::Call(result);
        self.view.resume(Ticket(ticket), answer, tokens, &device, &locale, &mut self.host).ok()
    }
}
