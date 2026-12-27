// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's probe (RFC-0138 part 1): an item that names this process gives it its
//!   `use` part, one that names another does not, and nothing gives a `reveal` part.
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
use nexus_wire::vault as wire;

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
/// and gets nothing. The op that will show a `reveal` part to a person does not exist yet.
pub(crate) fn use_denied(client: &KernelClient) -> bool {
    let Ok(id) = put(client, nexus_abi::service_id_from_name(b"demo.testsvc")) else {
        return false;
    };
    let denied = about(client, wire::OP_ITEM_USE, id)
        .is_ok_and(|(status, value)| status == wire::STATUS_DENY && value.is_empty());
    let mut reveal = [wire::MAGIC0, wire::MAGIC1, wire::VERSION, wire::OP_ITEM_REVEAL, 0, 0, 0, 0];
    reveal[4..].copy_from_slice(&id.to_le_bytes());
    let no_reveal = ask(client, wire::OP_ITEM_REVEAL, &reveal)
        .is_ok_and(|(status, value)| status == wire::STATUS_UNSUPPORTED && value.is_empty());
    deleted(client, id) && denied && no_reveal
}
