// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `svc.session.users` and `svc.session.active` — what sessiond's `OP_GET_STATE` says,
//! as the greeter reads it. Split out of `effect_host.rs` (module-size ratchet).
//! `svc.session.login` is not here: it proves its secret to the vault first and is a chain of
//! legs (`effect_vault/call.rs`, RFC-0138).
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `apphost: dsl svc session.users ok`, `… session.active ok`

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use crate::effect_host::{
    raw_marker, AppEffectHost, ERR_SVC_SHAPE, ERR_SVC_UNAVAILABLE, ERR_SVC_UNKNOWN, REPLY_BUF,
};
use alloc::vec::Vec;
use nexus_dsl_runtime::Value;

impl AppEffectHost {
    /// `svc.session.users()` → `List<SessionUser{ id, label }>`. Records, not
    /// bare strings: `login` needs the user ID while the UI shows the display
    /// name, and collapsing the two made the greeter render the id.
    pub(crate) fn session_users(&self) -> Result<Value, u32> {
        let (Some(id_sym), Some(label_sym)) = (self.id_sym, self.label_sym) else {
            raw_marker("apphost: dsl svc session.users FAIL (no id/label symbol)");
            return Err(ERR_SVC_SHAPE);
        };
        let send_slot = Self::svc_send_slot("session").ok_or(ERR_SVC_UNKNOWN)?;
        let mut req = [0u8; 4];
        nexus_abi::sessiond::encode_get_state(&mut req);
        let mut resp = [0u8; REPLY_BUF];
        let Some(len) = self.call_reply(send_slot, &req, &mut resp)? else {
            raw_marker("apphost: dsl svc session.users FAIL (sessiond unreachable)");
            return Err(ERR_SVC_UNAVAILABLE);
        };
        let rows: Vec<Value> = crate::effect_parse::parse_session_users(&resp[..len])
            .into_iter()
            .map(|(id, label)| {
                // Records are FIELD-SORTED by symbol id (the `Value::Record`
                // contract).
                let mut fields =
                    alloc::vec![(id_sym, Value::Str(id)), (label_sym, Value::Str(label))];
                fields.sort_by_key(|(sym, _)| *sym);
                Value::Record(fields)
            })
            .collect();
        raw_marker("apphost: dsl svc session.users ok");
        Ok(Value::List(rows))
    }

    /// `svc.session.active()` → `Str`: the user id sessiond would log in by
    /// default. The AUTHORITY answers — the DSL cannot index a list, and a
    /// client-side "just take the first one" would be exactly the kind of
    /// local guess `docs/dev/ui/shell/session.md` forbids.
    pub(crate) fn session_active(&self) -> Result<Value, u32> {
        let send_slot = Self::svc_send_slot("session").ok_or(ERR_SVC_UNKNOWN)?;
        let mut req = [0u8; 4];
        nexus_abi::sessiond::encode_get_state(&mut req);
        let mut resp = [0u8; REPLY_BUF];
        let Some(len) = self.call_reply(send_slot, &req, &mut resp)? else {
            raw_marker("apphost: dsl svc session.active FAIL (sessiond unreachable)");
            return Err(ERR_SVC_UNAVAILABLE);
        };
        let Some(active) = crate::effect_parse::parse_session_active(&resp[..len]) else {
            // No users registered, or a malformed frame: an empty id is the
            // honest answer ("nobody is the default"), never a fabricated one.
            raw_marker("apphost: dsl svc session.active none");
            return Ok(Value::Str(alloc::string::String::new()));
        };
        raw_marker("apphost: dsl svc session.active ok");
        Ok(Value::Str(active))
    }
}
