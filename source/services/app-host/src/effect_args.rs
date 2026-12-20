// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The DSL effect host's argument readers and its one send that takes no reply — split out of
//! `effect_host.rs` (structure-gate).

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use nexus_dsl_runtime::Value;

pub(crate) fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
        _ => None,
    }
}

pub(crate) fn str_of(v: &Value) -> Option<&str> {
    match v {
        Value::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

/// A `Bool` argument. Strict: a non-Bool yields `None` so the caller's
/// `unwrap_or` default applies, rather than coercing an Int and quietly
/// meaning something the app did not write.
pub(crate) fn bool_of(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

/// The trailing optional filter of `files.list` / `files.count` — `query`, `showHidden`, `kind`
/// (RFC-0084 Phase 6, RFC-0133): absent ones default to no filter; a wrong type is the default
/// too (the strict readers above).
pub(crate) fn list_filter(args: &[Value]) -> crate::file_filter::ListFilter<'_> {
    crate::file_filter::ListFilter {
        query: args.first().and_then(str_of).unwrap_or(""),
        show_hidden: args.get(1).and_then(bool_of).unwrap_or(false),
        kind: args.get(2).and_then(str_of).unwrap_or(""),
    }
}

/// Bounded fire-and-forget send on a provisioned SEND slot (no reply awaited).
pub(crate) fn send_fire_and_forget(send_slot: u32, req: &[u8]) -> bool {
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, req.len() as u32);
    // KERNEL-PARKED on a full queue, no deadline (RFC-0093 §7): queue space or the
    // peer's death ends the wait — the old NONBLOCK + yield_() spin is the
    // syscall-storm pattern RFC-0083 removes everywhere.
    nexus_abi::ipc_send_v1(send_slot, &hdr, req, 0, 0).is_ok()
}
