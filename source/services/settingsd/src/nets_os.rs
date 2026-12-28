// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The known networks' ops as requests (RFC-0136): who may ask, what an op changes on the
//!   disk and for the watchers, its answer and its line.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal; the wire is `nexus_wire::settingsd::networks`
//! TEST_COVERAGE: the ops in tests/networks.rs, who may ask in tests/networks/wpa3.rs, the gate in
//!   `gate.rs`; QEMU `SELFTEST: net config denied ok` (the five ops of RFC-0136), `SELFTEST: wlan
//!   sim join ok`
//!
//! INVARIANTS:
//! - A line carries the op, a class and a count; never a name, a passphrase or an address.
//! - A watch delivers no name: the watchers of `net.wlan.networks` are told that something moved.

use alloc::format;

use nexus_wire::settingsd as keys;
use nexus_wire::settingsd::networks::{self as wire, Request};

use crate::desk_os::Desk;
use crate::nets::{self, No};
use crate::persist::Blob;
use crate::registry::{KEY_WLAN_JOIN, KEY_WLAN_NETWORKS};
use crate::world_os::OsWorld;

/// Answers one of the networks' ops into `out` (at least `wire::LIST_MAX_LEN` bytes); its length.
pub(crate) fn handle(desk: &mut Desk, sender: u64, op: u8, frame: &[u8], out: &mut [u8]) -> usize {
    if let Err(why) = admit(desk, sender, op) {
        say(&format!("settingsd: net denied op={} policy={}", word(op), why.word()));
        return short(op, keys::STATUS_DENIED, false, out);
    }
    let Some(request) = wire::decode_request(frame) else {
        return short(op, keys::STATUS_MALFORMED, false, out);
    };
    if !desk.read_networks() {
        return short(op, wire::STATUS_UNAVAILABLE, false, out);
    }
    if request == Request::List {
        let len = wire::encode_list(keys::STATUS_OK, desk.networks.entries(), out);
        return len.unwrap_or_else(|| short(op, wire::STATUS_UNAVAILABLE, false, out));
    }
    match change(desk, &request) {
        Ok(kept) => {
            let known = desk.networks.len();
            say(&format!("settingsd: net {} (known={known} kept={})", word(op), u8::from(kept)));
            short(op, keys::STATUS_OK, kept, out)
        }
        Err(no) => {
            say(&format!("settingsd: net {} refused ({no:?})", word(op)));
            short(op, no.status(), false, out)
        }
    }
}

/// Whether policyd lets the kernel's `sender` ask for `op`: the rule is `nets::admit`.
fn admit(desk: &mut Desk, sender: u64, op: u8) -> Result<(), crate::gate::Refusal> {
    nets::admit(op, |cap| desk.may(Some(cap), sender))
}

/// Does what the request asks. Whether the network outlives this start.
fn change(desk: &mut Desk, request: &Request<'_>) -> Result<bool, No> {
    let mut world = OsWorld::default();
    // The records moved, the network now wanted (`None` = as before), kept.
    let done = match request {
        Request::Save(which, passphrase) => desk
            .networks
            .save(which, passphrase, &mut world)
            .map(|saved| (true, Some(format!("{}", saved.id)), saved.kept)),
        Request::Join(which) => {
            desk.networks.id_of(which).map(|id| (false, Some(format!("{id}")), true))
        }
        Request::Auto(which, auto) => {
            desk.networks.set_auto(which, *auto).map(|moved| (moved, None, true))
        }
        Request::Forget(which) => {
            desk.networks.forget(which, &mut world).map(|id| (true, unwished(desk, Some(id)), true))
        }
        Request::ForgetItem(item) => desk
            .networks
            .forget_item(*item, &mut world)
            .map(|forgotten| (forgotten.moved, unwished(desk, forgotten.network), true)),
        Request::List => Ok((false, None, true)),
    };
    // The vault's exchanges share the inbox with a PUT's answer.
    desk.settle(world.put_answer);
    let (moved, wanted, kept) = done?;
    // The wish first: who follows both reads the records once, with the wish already there.
    if let Some(wanted) = wanted {
        if desk.registry.set(KEY_WLAN_JOIN, &wanted) == Ok(true) {
            desk.persister.mark_dirty(Blob::Prefs);
        }
        // Said again even when it is the same: the user asks for another try.
        desk.tell(KEY_WLAN_JOIN);
    }
    if moved {
        desk.registry.count_up(KEY_WLAN_NETWORKS);
        desk.tell(KEY_WLAN_NETWORKS);
        desk.persister.mark_dirty(Blob::Networks);
    }
    Ok(kept)
}

/// The wish after the network `forgotten` went: back to "whichever is known" when it was the one
/// wanted, as before otherwise.
fn unwished(desk: &Desk, forgotten: Option<u8>) -> Option<alloc::string::String> {
    let id = forgotten?;
    let wanted = desk.registry.get(KEY_WLAN_JOIN) == Some(format!("{id}").as_str());
    wanted.then(|| "auto".into())
}

fn short(op: u8, status: u8, kept: bool, out: &mut [u8]) -> usize {
    // The list's answer without an entry has the same six bytes.
    let rsp = wire::encode_rsp(op, status, kept);
    out[..rsp.len()].copy_from_slice(&rsp);
    rsp.len()
}

const fn word(op: u8) -> &'static str {
    match op {
        wire::OP_NET_SAVE => "save",
        wire::OP_NET_JOIN => "join",
        wire::OP_NET_AUTO => "auto",
        wire::OP_NET_FORGET => "forget",
        wire::OP_NET_FORGET_ITEM => "forget-item",
        _ => "list",
    }
}

fn say(line: &str) {
    let _ = nexus_abi::debug_println(line);
}
