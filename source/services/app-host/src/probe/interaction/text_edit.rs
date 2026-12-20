// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! app-host `DslApp`: the focused field's editing commands (TASK-0067B, RFC-0075
//! amendment; the word commands and undo/redo since TASK-0346 P2). The keyboard's editing
//! commands become the runtime's caret/selection edits (`View::edit_text`), its history
//! (`View::undo_text`/`redo_text`) or clipboard calls: copy
//! and cut write the selection to clipboardd over this app's `CLIPBOARD` route, paste reads
//! the newest item (clipboardd allows it because this app's window has focus) and inserts it
//! at the caret. A password field never yields its text (`View::selected_text`). Markers
//! never carry text, and each fires once per process (like `apphost: text commit applied`):
//! a line per copy would log when the user copies. A chord that finds effect calls in flight
//! on the shared reply inbox waits its turn: it is owed (`svc_calls::Owe`) and runs on the
//! reply that leaves the table idle (`probe/calls.rs`) — a wait would take that reply.

use super::super::*;
use nexus_dsl_runtime::{Damage, EditCommand, EditResult};
use nexus_wire::imed as ime;

/// The re-read's damage joined with the edit's result: the larger wins, so one relayout —
/// after the last use of the frame's locale — covers both.
fn with_reread(changed: Option<Damage>, edit: EditResult) -> EditResult {
    match (changed, edit) {
        (Some(Damage::Layout), _) => EditResult::Value(Damage::Layout),
        (_, EditResult::Value(d)) => EditResult::Value(d),
        (Some(Damage::Paint), _) => EditResult::Value(Damage::Paint),
        (_, other) => other,
    }
}

/// The runtime command of an imed editing action (`None` = a clipboard action or unknown).
fn command_of(action: u8) -> Option<EditCommand> {
    Some(match action {
        ime::ACTION_LEFT => EditCommand::Left,
        ime::ACTION_RIGHT => EditCommand::Right,
        ime::ACTION_HOME => EditCommand::Home,
        ime::ACTION_END => EditCommand::End,
        ime::ACTION_SELECT_LEFT => EditCommand::SelectLeft,
        ime::ACTION_SELECT_RIGHT => EditCommand::SelectRight,
        ime::ACTION_SELECT_HOME => EditCommand::SelectHome,
        ime::ACTION_SELECT_END => EditCommand::SelectEnd,
        ime::ACTION_SELECT_ALL => EditCommand::SelectAll,
        ime::ACTION_BACKSPACE => EditCommand::Backspace,
        ime::ACTION_DELETE => EditCommand::Delete,
        ime::ACTION_WORD_LEFT => EditCommand::WordLeft,
        ime::ACTION_WORD_RIGHT => EditCommand::WordRight,
        ime::ACTION_SELECT_WORD_LEFT => EditCommand::SelectWordLeft,
        ime::ACTION_SELECT_WORD_RIGHT => EditCommand::SelectWordRight,
        ime::ACTION_DELETE_WORD_BACK => EditCommand::DeleteWordBack,
        ime::ACTION_DELETE_WORD_FORWARD => EditCommand::DeleteWordForward,
        _ => return None,
    })
}

/// The owed form of a clipboard chord (`None`: not one — it never waits on the inbox).
fn owed_chord(action: u8) -> Option<crate::svc_calls::Owe> {
    use crate::svc_calls::Owe;
    match action {
        ime::ACTION_COPY => Some(Owe::Copy),
        ime::ACTION_CUT => Some(Owe::Cut),
        ime::ACTION_PASTE => Some(Owe::Paste),
        _ => None,
    }
}

impl DslApp {
    /// One editing action on the focused field; returns re-render need.
    pub(crate) fn edit_action(&mut self, action: u8) -> bool {
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale = super::super::app_locale!(self);
        if let Some(work) = owed_chord(action) {
            if crate::svc_call::calls_out() {
                self.host.replay.calls.borrow_mut().owe(work);
                crate::ui_wait::note_deferred();
                return false;
            }
        }
        let result = match (command_of(action), action) {
            (Some(cmd), _) => self.view.edit_text(tokens, &device, &locale, &mut self.host, cmd),
            (None, ime::ACTION_COPY | ime::ACTION_CUT) => {
                let Some(text) = self.view.selected_text() else {
                    return false;
                };
                if !self.host.clipboard_copy(&text) {
                    raw_marker("apphost: text copy FAIL");
                    return false;
                }
                if crate::proof_line::TEXT_COPY.claim() {
                    raw_marker("apphost: text copy ok");
                }
                // A history this page shows re-reads at once (`on ClipboardChanged`).
                let changed = self
                    .view
                    .fire_trigger(tokens, &device, &locale, &mut self.host, "ClipboardChanged")
                    .ok()
                    .flatten();
                // A copy leaves the field alone, and so does a cut the clipboard could not
                // hold whole (over the item bound it stored the head — removing the rest
                // would lose text): then only the re-read repaints.
                let whole = nexus_wire::clipboardd::item_text(&text).len() == text.len();
                let edit = if action == ime::ACTION_CUT && whole {
                    self.view.cut_selection(tokens, &device, &locale, &mut self.host)
                } else {
                    Ok(EditResult::None)
                };
                edit.map(|e| with_reread(changed, e))
            }
            (None, ime::ACTION_PASTE) => {
                let Some(text) = self.host.clipboard_paste_text() else {
                    return false;
                };
                if crate::proof_line::TEXT_PASTE.claim() {
                    raw_marker("apphost: text paste ok");
                }
                // A paste is an undo step of its own (TASK-0346 P2), never part of a typing run.
                self.view
                    .paste_text(tokens, &device, &locale, &mut self.host, &text)
                    .map(|d| d.map_or(EditResult::None, EditResult::Value))
            }
            (None, ime::ACTION_UNDO) => {
                self.view.undo_text(tokens, &device, &locale, &mut self.host)
            }
            (None, ime::ACTION_REDO) => {
                self.view.redo_text(tokens, &device, &locale, &mut self.host)
            }
            _ => return false,
        };
        match result {
            Ok(EditResult::Value(Damage::Layout)) => {
                self.relayout_bounded();
                true
            }
            Ok(EditResult::Value(_) | EditResult::Caret) => true,
            Ok(EditResult::None) => false,
            Err(e) => {
                raw_marker(&alloc::format!("apphost: text action ERR {e:?}"));
                false
            }
        }
    }
}
