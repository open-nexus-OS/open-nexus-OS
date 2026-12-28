// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the loop's side of a DSL effect's service call (TASK-0367 P5): the calls the
//! effects asked go out before the loop sleeps, a reply on the `@reply` inbox ends the call its
//! sender has in flight (`svc_calls.rs`), the effect runs on to its value or its next call
//! (`effect_replay.rs`) and the plan resumes in the view — its damage settles like a dispatch's.
//! A waiting exchange that found calls in flight left its work owed (`svc_calls::Owe`): it runs
//! here, on the reply that leaves the table idle — never on a timer.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the order `svc_calls_tests.rs`, the plan `effects_pending.rs` (host); QEMU the
//!   app ladder (`apphost: ui wait (`)

use super::DslApp;
use crate::effect_host::{raw_marker, FILES_REPLY_BUF};
use crate::svc_calls::{Ended, Owe};
use alloc::vec::Vec;
use nexus_dsl_runtime::{ResumeAnswer, Ticket, Value};

/// Replies refused for naming no call are said once per process (a peer's noise is no log flood).
static REFUSED_SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

impl DslApp {
    /// Whether a call waits to go out — the loop sends before it sleeps.
    pub(super) fn calls_owed(&self) -> bool {
        self.host.replay.calls.borrow().owed()
    }

    /// Reads the replies that arrived, runs the work owed to an idle call table, sends what
    /// waits, and resumes every plan whose effect came to its value. `true` when the model
    /// changed.
    ///
    /// The flight list changes only here (`answer`, `pump`), and after each change its state is
    /// mirrored into `svc_call::note_table`: a waiting exchange starts only while no call is in
    /// flight on the shared inbox (`svc_calls.rs`).
    pub(super) fn calls_woke(&mut self) -> bool {
        let mut ended: Vec<Ended<crate::effect_replay::Job>> = Vec::new();
        let mut buf = alloc::vec![0u8; FILES_REPLY_BUF];
        while let Some((n, sid)) = crate::svc_call::recv_reply(&mut buf) {
            // A chain's leg first (RFC-0138): its next leg stands in line only while its plan
            // still waits, and its reply — a grant, a secret — is overwritten here.
            let view = &self.view;
            let waits = |ticket| view.waits_on(Ticket(ticket));
            if self.host.replay.calls.borrow_mut().chain_answer(sid, &buf[..n], waits) {
                zeroize::Zeroize::zeroize(&mut buf[..n]);
                continue;
            }
            match self.host.replay.calls.borrow_mut().answer(sid, &buf[..n]) {
                Some(e) => ended.push(e),
                None => {
                    if !REFUSED_SAID.swap(true, core::sync::atomic::Ordering::Relaxed) {
                        raw_marker("apphost: reply refused (no call in flight to its sender)");
                    }
                }
            }
        }
        self.note_table();
        // The replies are read and nothing is sent yet: the one moment the table can be idle.
        let mut changed = self.owed_run();
        for (ticket, result) in self.host.vault_parked() {
            changed |= self.resumed(ticket, result);
        }
        // Before the first pump: a chain's last step may be a waiting exchange of its own.
        changed |= self.chains_over();
        loop {
            self.host.replay.calls.borrow_mut().pump(crate::svc_call::send_call, &mut ended);
            self.note_table();
            let chains = self.chains_over();
            changed |= chains;
            if ended.is_empty() && !chains && !self.calls_owed() {
                break;
            }
            for e in core::mem::take(&mut ended) {
                if let Some((ticket, result)) = self.host.advance(e) {
                    changed |= self.resumed(ticket, result);
                }
            }
        }
        crate::ui_wait::note_pending(self.view.pending_plans());
        changed
    }

    /// The chains that came to their end resume their plans (`effect_vault/host.rs`). `true`
    /// when the model changed.
    fn chains_over(&mut self) -> bool {
        let over = self.host.replay.calls.borrow_mut().chains_over();
        let mut changed = false;
        for (ticket, chain) in over {
            if let Some(result) = self.host.vault_over(ticket, chain) {
                changed |= self.resumed(ticket, result);
            }
        }
        changed
    }

    /// Resumes the plan waiting on `ticket` and settles its damage like a dispatch's.
    fn resumed(&mut self, ticket: u64, result: Result<Value, u32>) -> bool {
        self.dispatched(|app| {
            let damage = app.resume(ticket, result);
            app.settle(damage)
        })
    }

    /// Mirrors whether a call is in flight for the waiting exchange's gate (`svc_call.rs`).
    fn note_table(&self) {
        crate::svc_call::note_table(self.host.replay.calls.borrow().idle());
    }

    /// Runs the work a waiting exchange put off while calls were in flight — once each, and
    /// only now that the table is idle (`Calls::due`): the app record's write (one write of
    /// the newest snapshot, named by the latest reason), the clipboard's chords (copy and cut
    /// before paste, as typed), the clock's tick. `true` when the model changed.
    fn owed_run(&mut self) -> bool {
        use nexus_wire::imed as ime;
        let due = self.host.replay.calls.borrow_mut().due();
        if due.has(Owe::SaveCompositor) {
            super::persist::save(self, super::persist::Reason::Compositor);
        } else if due.has(Owe::SaveHidden) {
            super::persist::save(self, super::persist::Reason::Hidden);
        }
        let mut changed = false;
        for (work, action) in [
            (Owe::Copy, ime::ACTION_COPY),
            (Owe::Cut, ime::ACTION_CUT),
            (Owe::Paste, ime::ACTION_PASTE),
        ] {
            if due.has(work) {
                changed |= self.edit_action(action);
            }
        }
        changed | (due.has(Owe::Tick) && self.dispatched(Self::clock_tick))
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
