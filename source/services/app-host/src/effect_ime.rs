// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `svc.ime.*` effect methods (RFC-0075 Phase 2) — OSK key/action
//! injection through imed's DEDICATED osk endpoint (route slot 18 =
//! the authorization; only ime-type bundles hold it). Fire-and-forget
//! NONBLOCK sends; imed replies only to reply-cap probes.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `SELFTEST: ime v2 osk ok` + the interactive OSK proof.

use crate::effect_host::{
    int_of, raw_marker, str_of, AppEffectHost, ERR_SVC_SHAPE, ERR_SVC_UNAVAILABLE, ERR_SVC_UNKNOWN,
};
use nexus_dsl_runtime::Value;

impl AppEffectHost {
    /// The `svc.ime.*` dispatch (the host's `call` hands every `ime` method here).
    pub(crate) fn ime_call(&self, method: &str, args: &[Value]) -> Result<Value, u32> {
        let text = || args.first().and_then(str_of).ok_or(ERR_SVC_SHAPE);
        match method {
            "key" => self.ime_key(text()?),
            "action" => self.ime_action(text()?),
            "select" => self.ime_select(args.first().and_then(int_of).ok_or(ERR_SVC_SHAPE)?),
            "layout" => self.ime_layout(text()?),
            "insert" => self.ime_insert(text()?),
            "cycle" => self.ime_cycle(text()?),
            "rows" => self.ime_rows(text()?, args.get(1).and_then(int_of).ok_or(ERR_SVC_SHAPE)?),
            _ => Err(ERR_SVC_UNKNOWN),
        }
    }

    /// `svc.ime.key(text)` → OSK key injection (RFC-0075 Phase 2): ONE
    /// character to imed's DEDICATED osk endpoint (route slot = the
    /// authorization; only ime-type bundles hold it). Fire-and-forget
    /// NONBLOCK — key delivery is push-shaped; imed replies only to probes.
    fn ime_key(&self, text: &str) -> Result<Value, u32> {
        let ch = text.chars().next().ok_or(ERR_SVC_SHAPE)?;
        let frame = nexus_wire::imed::encode_key(
            nexus_wire::imed::KEY_SOURCE_OSK,
            nexus_wire::imed::KEY_KIND_TEXT,
            u32::from(ch),
            0,
            0,
        );
        self.ime_send(&frame)
    }

    /// `svc.ime.action(name)` → OSK control action ("backspace" | "enter").
    fn ime_action(&self, action: &str) -> Result<Value, u32> {
        let code = match action {
            "backspace" => nexus_wire::imed::ACTION_BACKSPACE,
            "enter" => nexus_wire::imed::ACTION_ENTER,
            _ => return Err(ERR_SVC_SHAPE),
        };
        let frame = nexus_wire::imed::encode_key(
            nexus_wire::imed::KEY_SOURCE_OSK,
            nexus_wire::imed::KEY_KIND_ACTION,
            0,
            code,
            0,
        );
        self.ime_send(&frame)
    }

    /// `svc.ime.select(i)` → commits candidate `i` of the current page.
    fn ime_select(&self, index: i64) -> Result<Value, u32> {
        let index = u8::try_from(index).map_err(|_| ERR_SVC_SHAPE)?;
        let frame = nexus_wire::imed::encode_candidate_select(index);
        self.ime_send(&frame)
    }

    /// `svc.ime.insert(text)` → commits `text` into the focused field (the OSK's clipboard
    /// cards, TASK-0067B). A text longer than one commit (`TEXT_MAX_BYTES`) goes as
    /// consecutive pieces cut on char boundaries; each is a KERNEL-PARKED send, so a full
    /// queue waits instead of dropping a piece out of the middle of the paste.
    fn ime_insert(&self, text: &str) -> Result<Value, u32> {
        let send_slot = Self::svc_send_slot("ime").ok_or(ERR_SVC_UNKNOWN)?;
        if text.is_empty() {
            return Err(ERR_SVC_SHAPE);
        }
        let mut buf = [0u8; 4 + 1 + nexus_wire::imed::TEXT_MAX_BYTES];
        for piece in nexus_wire::imed::insert_chunks(text) {
            let n = nexus_wire::imed::encode_insert(piece, &mut buf).ok_or(ERR_SVC_SHAPE)?;
            let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, n as u32);
            if nexus_abi::ipc_send_v1(send_slot, &hdr, &buf[..n], 0, 0).is_err() {
                raw_marker("apphost: dsl svc ime.insert FAIL (send)");
                return Ok(Value::Bool(false));
            }
        }
        raw_marker("apphost: dsl svc ime.insert ok");
        Ok(Value::Bool(true))
    }

    /// `svc.ime.layout(tag)` → switches the composition engine (globe key).
    fn ime_layout(&self, layout: &str) -> Result<Value, u32> {
        let mut buf = [0u8; 16];
        let n = nexus_wire::imed::encode_set_layout(layout, &mut buf).ok_or(ERR_SVC_SHAPE)?;
        self.ime_send(&buf[..n])
    }

    /// `svc.ime.cycle(current)` → switches to the platform's NEXT layout
    /// (cycle order = the keymaps SSOT — never an app-side if-chain). The
    /// switch is SYSTEM-WIDE: imed persists `input.keymap` and the change
    /// returns as a `KeymapEvent` region push.
    fn ime_cycle(&self, current: &str) -> Result<Value, u32> {
        const ORDER: &[&str] = &["de", "us", "jp", "kr", "zh"];
        let idx = ORDER.iter().position(|l| *l == current).unwrap_or(0);
        let next = ORDER[(idx + 1) % ORDER.len()];
        self.ime_layout(next)
    }

    /// `svc.ime.rows(layout, row)` → the OSK row DATA from the keymaps SSOT
    /// (RFC-0075 Phase 8b): `List<OskKey{label,key,action}>`. Unknown layout
    /// or row = empty list (the app's `List` renders nothing — bounded,
    /// never an error popup for data the platform simply lacks).
    fn ime_rows(&self, layout: &str, row: i64) -> Result<Value, u32> {
        use alloc::string::String;
        let (Some(label_sym), Some(key_sym), Some(action_sym)) =
            (self.label_sym, self.key_sym, self.action_sym)
        else {
            return Err(ERR_SVC_SHAPE); // program never reads the fields
        };
        let Ok(layout) = layout.parse::<keymaps::LayoutId>() else {
            return Ok(Value::List(alloc::vec::Vec::new()));
        };
        let Ok(row) = usize::try_from(row) else {
            return Ok(Value::List(alloc::vec::Vec::new()));
        };
        let rows: alloc::vec::Vec<Value> = keymaps::osk_rows(layout, row)
            .iter()
            .map(|k| {
                let mut fields = alloc::vec![
                    (label_sym, Value::Str(String::from(k.label))),
                    (key_sym, Value::Str(String::from(k.key))),
                    (action_sym, Value::Str(String::from(k.action))),
                ];
                fields.sort_by_key(|(sym, _)| *sym);
                Value::Record(fields)
            })
            .collect();
        Ok(Value::List(rows))
    }

    fn ime_send(&self, frame: &[u8]) -> Result<Value, u32> {
        let send_slot = Self::svc_send_slot("ime").ok_or(ERR_SVC_UNKNOWN)?;
        let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
        let ok =
            nexus_abi::ipc_send_v1(send_slot, &hdr, frame, nexus_abi::IPC_SYS_NONBLOCK, 0).is_ok();
        if !ok {
            raw_marker("apphost: dsl svc ime FAIL (send)");
        }
        Ok(Value::Bool(ok))
    }

    /// Sends a WINDOW control to windowd on the surface request channel
    /// (fire-and-forget NONBLOCK). RFC-0083 P5: only `window.control`
    /// (minimize / close / zoom / mode.*) remains — theme, accent and shell
    /// mode are settings and route to settingsd like every other key; the
    /// legacy CONTROL_THEME/ACCENT/SHELL_PROFILE mapping is deleted.
    pub(crate) fn presentation_control(&self, key: &str, value: &str) -> Result<Value, u32> {
        use nexus_display_proto::client_surface as wire;
        if key != "window.control" {
            raw_marker("apphost: dsl svc settings.set FAIL (not a window control)");
            return Err(ERR_SVC_UNAVAILABLE);
        }
        // App-chrome window controls (the window-kit app menu): windowd acts on the window this
        // frame names among the SENDER's own (RFC-0086: the kernel sender id authorizes, the
        // surface id selects — its full `u32`, never packed into the value byte). No window
        // yet: nothing to control.
        if self.surface_id == 0 {
            raw_marker("apphost: dsl svc settings.set FAIL (no surface id)");
            return Err(ERR_SVC_UNAVAILABLE);
        }
        let (control, v) = match value {
            "minimize" => (wire::CONTROL_WIN_MINIMIZE, 0),
            "close" => (wire::CONTROL_WIN_CLOSE, 0),
            // Chromeless-window drag handle (window-kit chrome row): windowd
            // begins a pointer drag of this window at the current cursor.
            "move" => (wire::CONTROL_WIN_MOVE, 0),
            // zoom / mode.*: one MODE control; AUTO = toggle fullscreen.
            "zoom" => (wire::CONTROL_WIN_MODE, wire::WIN_MODE_AUTO),
            "mode.fullscreen" => (wire::CONTROL_WIN_MODE, wire::WIN_MODE_FULLSCREEN),
            "mode.freeform" => (wire::CONTROL_WIN_MODE, wire::WIN_MODE_FREEFORM),
            "mode.split" => (wire::CONTROL_WIN_MODE, wire::WIN_MODE_SPLIT),
            // TASK-0074 D4: the app-modal edge — windowd refuses input on the
            // sender's OTHER windows while set (`probe/overlay.rs` mirrors
            // the runtime's modal depth here on the 0↔n edge).
            "modal.on" => (wire::CONTROL_WIN_MODAL, 1),
            "modal.off" => (wire::CONTROL_WIN_MODAL, 0),
            // TASK-0066 tiling (the kit's window menu + chords): ONE verb, the
            // zone/arrangement code (windowd `zones::CODE_*`).
            "zone.left-half" => (wire::CONTROL_WIN_ZONE, 1),
            "zone.right-half" => (wire::CONTROL_WIN_ZONE, 2),
            "zone.top-left" => (wire::CONTROL_WIN_ZONE, 5),
            "zone.top-right" => (wire::CONTROL_WIN_ZONE, 6),
            "zone.bottom-left" => (wire::CONTROL_WIN_ZONE, 7),
            "zone.bottom-right" => (wire::CONTROL_WIN_ZONE, 8),
            "zone.fill" => (wire::CONTROL_WIN_ZONE, 9),
            "zone.return" => (wire::CONTROL_WIN_ZONE, 10),
            "zone.left-right" => (wire::CONTROL_WIN_ZONE, 11),
            "zone.top-bottom" => (wire::CONTROL_WIN_ZONE, 12),
            "zone.quarters" => (wire::CONTROL_WIN_ZONE, 13),
            _ => {
                raw_marker("apphost: dsl svc settings.set FAIL (window control)");
                return Err(ERR_SVC_UNAVAILABLE);
            }
        };
        // The verb names this process's own window: another instance of the app carries the
        // same kernel identity, and the compositor must not take its window for ours.
        let frame = wire::encode_surface_control(control, v, self.surface_id);
        // The windowd surface request slot (main.rs WINDOWD_SEND_SLOT).
        const WINDOWD_SEND_SLOT: u32 = nexus_service_topology::slots::app_child::WINDOWD.send;
        let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
        match nexus_abi::ipc_send_v1(
            WINDOWD_SEND_SLOT,
            &hdr,
            &frame,
            nexus_abi::IPC_SYS_NONBLOCK,
            0,
        ) {
            Ok(_) => {
                raw_marker("apphost: dsl svc settings.set control ok");
                Ok(Value::Bool(true))
            }
            Err(_) => {
                raw_marker("apphost: dsl svc settings.set control FAIL (send)");
                Err(ERR_SVC_UNAVAILABLE)
            }
        }
    }
}
