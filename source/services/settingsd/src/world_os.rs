// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The known networks' [`World`] on the device (RFC-0136): entropy from rngd, items in
//!   keystored's vault (RFC-0138). Both legs answer on the inbox a PUT to statefsd is answered on
//!   too; such an answer is kept for the persister.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the ops over a fake world in tests/networks.rs; QEMU `SELFTEST: wlan sim join ok`
//!
//! INVARIANT: the request with the key and the passphrase is wiped on every path out, and no line
//!   is said here.

use nexus_ipc::{entropy, exchange};
use nexus_service_topology::slots::settingsd as slots;
use nexus_service_topology::{net_drivers, NetMedium};
use nexus_wire::vault;
use zeroize::Zeroizing;

use crate::nets::{Item, No, World};
use crate::store_os::put_outcome;

/// The system behind the known networks' ops.
#[derive(Default)]
pub(crate) struct OsWorld {
    /// The outcome of a PUT whose answer was read on the way.
    pub(crate) put_answer: Option<bool>,
}

impl OsWorld {
    /// One exchange with the vault: what `read` makes of its status and value.
    fn vault<T>(&mut self, op: u8, req: &[u8], read: impl Fn(u8, &[u8]) -> T) -> Option<T> {
        // The answers used here carry no secret (`ITEM_USE` is the driver's).
        let mut buf = [0u8; vault::RSP_MAX_LEN];
        let mut other = |frame: &[u8]| {
            if let Some(ok) = put_outcome(frame) {
                self.put_answer = Some(ok);
            }
        };
        exchange::call_matching(slots::KEYSTORED.send, slots::REPLY, req, &mut buf, |frame| {
            let answer = vault::decode_rsp(op, frame);
            if answer.is_none() {
                other(frame);
            }
            answer.map(|(status, value)| read(status, value))
        })
        .ok()
    }
}

impl World for OsWorld {
    fn random(&mut self, out: &mut [u8]) -> bool {
        entropy::fill(slots::RNGD.send, slots::REPLY, out, |frame| {
            if let Some(ok) = put_outcome(frame) {
                self.put_answer = Some(ok);
            }
        })
    }

    fn put_item(&mut self, label: &[u8], use_part: &[u8], passphrase: &[u8]) -> Result<Item, No> {
        let item = vault::ItemPut {
            kind: vault::KIND_NETWORK_KEY,
            readers: wlan_drivers().ok_or(No::Unavailable)?,
            label,
            use_part,
            reveal: passphrase,
        };
        let mut req = Zeroizing::new([0u8; vault::ITEM_PUT_MAX_LEN]);
        let len = vault::encode_item_put(&item, &mut *req).ok_or(No::Unavailable)?;
        let answer = self.vault(vault::OP_ITEM_PUT, &req[..len], |status, value| match status {
            vault::STATUS_OK => vault::decode_put_value(value).ok_or(No::Unavailable),
            vault::STATUS_FULL => Err(No::Full),
            _ => Err(No::Unavailable),
        });
        let (id, kept) = answer.unwrap_or(Err(No::Unavailable))?;
        Ok(Item { id, kept })
    }

    fn delete_item(&mut self, id: u32) -> Result<(), No> {
        // The vault deletes for the item's owner alone: its refusal is "not one of ours".
        let gone = |status, _: &[u8]| match status {
            vault::STATUS_OK | vault::STATUS_NOT_FOUND => Ok(()),
            vault::STATUS_DENY => Err(No::NotKnown),
            _ => Err(No::Unavailable),
        };
        let answer = self.vault(vault::OP_ITEM_DEL, &vault::encode_item_del(id), gone);
        answer.unwrap_or(Err(No::Unavailable))
    }
}

/// The services a network's key is for: every declared driver of a radio.
fn wlan_drivers() -> Option<vault::Readers> {
    let mut ids = [0u64; vault::MAX_READERS];
    let mut count = 0;
    for driver in net_drivers(NetMedium::Radio) {
        *ids.get_mut(count)? = nexus_abi::service_id_from_name(driver.name().as_bytes());
        count += 1;
    }
    vault::Readers::new(&ids[..count])
}
