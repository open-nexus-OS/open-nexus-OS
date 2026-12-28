// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's probe (RFC-0138): an item that names this process gives it its `use`
//!   part, one that names another does not; and who holds none of the rights around the login
//!   password gets no list, no `reveal` part, no grant and no word about a login.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — policy phase.
//!
//! Every value here is made up. The items are deleted at the end, whatever was found.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md, docs/adr/0117

extern crate alloc;

use alloc::vec::Vec;

use nexus_ipc::{exchange, KernelClient};
use nexus_wire::vault::{self as wire, user};

const KIND: u8 = 0xFE;
const LABEL: &[u8] = b"selftest";
const USE: &[u8] = &[0xA5; 32];
const REVEAL: &[u8] = b"made up for the selftest";

/// One request; the status and the answer's value.
fn ask(client: &KernelClient, op: u8, req: &[u8]) -> Result<(u8, Vec<u8>), ()> {
    let (send_slot, recv_slot) = client.slots();
    exchange::send_request(send_slot, req).map_err(|_| ())?;
    let mut buf = [0u8; wire::RSP_MAX_LEN];
    let len = exchange::recv_response(recv_slot, &mut buf).map_err(|_| ())?;
    let (status, value) = wire::decode_rsp(op, buf.get(..len).ok_or(())?).ok_or(())?;
    Ok((status, value.to_vec()))
}

/// Stores an item for `reader`; its id, if the disk has it.
fn put(client: &KernelClient, reader: u64) -> Result<u32, ()> {
    let readers = wire::Readers::new(&[reader]).ok_or(())?;
    let item = wire::ItemPut { kind: KIND, readers, label: LABEL, use_part: USE, reveal: REVEAL };
    let mut req = [0u8; wire::ITEM_PUT_MAX_LEN];
    let len = wire::encode_item_put(&item, &mut req).ok_or(())?;
    match ask(client, wire::OP_ITEM_PUT, &req[..len])? {
        (wire::STATUS_OK, value) => match wire::decode_put_value(&value) {
            Some((id, true)) => Ok(id),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

/// What a request about an item is answered.
fn about(client: &KernelClient, op: u8, id: u32) -> Result<(u8, Vec<u8>), ()> {
    let req = match op {
        wire::OP_ITEM_USE => wire::encode_item_use(id),
        _ => wire::encode_item_del(id),
    };
    ask(client, op, &req)
}

fn deleted(client: &KernelClient, id: u32) -> bool {
    about(client, wire::OP_ITEM_DEL, id).is_ok_and(|(status, _)| status == wire::STATUS_OK)
}

/// An item of this process that names it: its part comes back as it went in, and once the item
/// is deleted there is none.
pub(crate) fn item_use(client: &KernelClient) -> bool {
    let own = nexus_abi::service_id_from_name(b"selftest-client");
    let Ok(id) = put(client, own) else { return false };
    let got = about(client, wire::OP_ITEM_USE, id).is_ok_and(|(status, value)| {
        status == wire::STATUS_OK && wire::decode_use_value(&value) == Some((KIND, USE))
    });
    let gone = deleted(client, id)
        && about(client, wire::OP_ITEM_USE, id)
            .is_ok_and(|(status, value)| status == wire::STATUS_NOT_FOUND && value.is_empty());
    got && gone
}

/// An item of this process that names another service: this one stored it, holds the capability,
/// and gets nothing.
pub(crate) fn use_denied(client: &KernelClient) -> bool {
    let Ok(id) = put(client, nexus_abi::service_id_from_name(b"demo.testsvc")) else {
        return false;
    };
    let denied = refused(client, wire::OP_ITEM_USE, &wire::encode_item_use(id));
    deleted(client, id) && denied
}

/// Neither the names of what is saved nor a saved secret, its own item's included: showing one
/// is Settings' right, for a person who proved the password.
pub(crate) fn reveal_denied(client: &KernelClient) -> bool {
    let own = nexus_abi::service_id_from_name(b"selftest-client");
    let Ok(id) = put(client, own) else { return false };
    let mut req = [0u8; wire::RSP_MAX_LEN];
    let reveal = user::encode_item_reveal(id, &user::Grant::NONE, &mut req)
        .is_some_and(|len| refused(client, wire::OP_ITEM_REVEAL, &req[..len]));
    let list = refused(client, wire::OP_ITEM_LIST, &user::encode_item_list(0));
    deleted(client, id) && reveal && list
}

/// No password is tried or set from here: neither is counted, and none is asked for.
pub(crate) fn prove_denied(client: &KernelClient) -> bool {
    let mut req = [0u8; wire::RSP_MAX_LEN];
    let prove =
        user::Prove { purpose: user::Purpose::Reveal, user: b"", password: b"made up as well" };
    let proved = user::encode_prove(&prove, &mut req)
        .is_some_and(|len| refused(client, wire::OP_PROVE, &req[..len]));
    let set = user::UserSet { grant: user::Grant::NONE, new: b"made up as well" };
    let kept = user::encode_user_set(&set, &mut req)
        .is_some_and(|len| refused(client, wire::OP_USER_SET, &req[..len]));
    proved && kept
}

/// Whether a login is one is told to the session's owner alone.
pub(crate) fn login_check_denied(client: &KernelClient) -> bool {
    let prover = nexus_abi::service_id_from_name(b"selftest-client");
    let check = user::LoginCheck { prover, user: b"nobody", grant: user::Grant::NONE };
    let mut req = [0u8; wire::RSP_MAX_LEN];
    user::encode_login_check(&check, &mut req)
        .is_some_and(|len| refused(client, wire::OP_LOGIN_CHECK, &req[..len]))
}

/// The vault says no, and nothing else.
fn refused(client: &KernelClient, op: u8, req: &[u8]) -> bool {
    ask(client, op, req)
        .is_ok_and(|(status, value)| status == wire::STATUS_DENY && value.is_empty())
}
