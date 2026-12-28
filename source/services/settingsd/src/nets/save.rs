// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `NET_SAVE` (RFC-0136): a passphrase becomes what the network is joined with (the key
//!   of WPA2 and the point of WPA3 for a WPA2 network, the point alone for a WPA3 one, the key
//!   alone for 64 digits), that and the passphrase become one item of the vault, and the record
//!   keeps the item's number. The only place settingsd holds a secret.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/networks.rs (every refusal changes nothing and puts no item; a canary
//!   passphrase and its key through every record, blob and `Debug`)
//!
//! INVARIANTS:
//!   - The passphrase stays where the request frame holds it: it is lent to the derivation and to
//!     the vault, never copied. What comes of it is one buffer, wiped when `save` returns.
//!   - Everything that can refuse without the vault refuses before the item is put; the records
//!     change only after the vault answered. A refusal leaves no item that no record names.
//!   - An item is named by one network. A replaced one goes to `retired`; `saved()` deletes it.
//!
//! ADR: docs/adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md

use nexus_wlan::addr::Addr;
use nexus_wlan::secret::{self, Use};
use zeroize::Zeroizing;

use super::{parts, wire, Item, Known, Networks, No, Profile, Security, World, KNOWN_MAX};

// What a driver is given of a network fits the vault's part for it.
const _: () = assert!(secret::USE_MAX <= nexus_wire::vault::MAX_USE_LEN);

/// What `NET_SAVE` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    /// What `net.wlan.join` names the network by.
    pub id: u8,
    /// The network outlives this start.
    pub kept: bool,
}

impl Networks {
    /// Keeps the network `which` with its passphrase; an open network has none. A network already
    /// known keeps its id and its address and gets the new secret.
    pub fn save(
        &mut self,
        which: &wire::Which<'_>,
        passphrase: &[u8],
        world: &mut impl World,
    ) -> Result<Saved, No> {
        let (name, security) = parts(which)?;
        let known = self.at(which).ok();

        if security == Security::Open {
            if !passphrase.is_empty() {
                return Err(No::BadPassphrase);
            }
            // Nothing of an open network can change by saving it again.
            if let Some(at) = known {
                let Known { profile, kept } = self.list[at];
                return Ok(Saved { id: profile.id, kept });
            }
            let (id, address) = self.fresh(world)?;
            let profile = Profile { id, name, security, auto: false, address, item: 0 };
            self.list.push(Known { profile, kept: true });
            return Ok(Saved { id, kept: true });
        }

        // From here to the end `used` is the only secret settingsd holds: the key of WPA2, the
        // point of WPA3, or both. Every `?` below wipes it.
        let mut used = Zeroizing::new([0u8; secret::USE_MAX]);
        let len = Use::derive(passphrase, name.as_bytes(), security)
            .map_err(|_| No::BadPassphrase)?
            .write(&mut used);
        let used = used.get(..len).ok_or(No::Unavailable)?;
        let (id, address, old) = match known {
            Some(at) => {
                let Known { profile, kept } = self.list[at];
                (profile.id, profile.address, Item { id: profile.item, kept })
            }
            None => {
                let (id, address) = self.fresh(world)?;
                (id, address, Item { id: 0, kept: false })
            }
        };
        if old.id != 0 && self.retired.len() >= KNOWN_MAX {
            return Err(No::Unavailable);
        }

        let item = world.put_item(name.as_bytes(), used, passphrase)?;
        // A vault that answers with no item, or with one another network names, did not store
        // this one: taking it would let forgetting one network delete the other's secret.
        let taken = |other: &Known| other.profile.id != id && other.profile.item == item.id;
        if item.id == 0 || self.list.iter().any(taken) {
            return Err(No::Unavailable);
        }

        // The item is this network's from here on: it is on no list of items to delete, and the
        // one it replaces is. A vault that kept the number replaced the item itself.
        self.retired.retain(|retired| retired.id != item.id);
        if old.id != 0 && old.id != item.id {
            self.retired.push(old);
        }
        let profile = Profile { id, name, security, auto: true, address, item: item.id };
        let record = Known { profile, kept: item.kept };
        match known {
            Some(at) => self.list[at] = record,
            None => self.list.push(record),
        }
        Ok(Saved { id, kept: item.kept })
    }

    /// The id and the address of a network not known yet. The address is the station's own in
    /// this network: random, locally administered, not a group.
    fn fresh(&self, world: &mut impl World) -> Result<(u8, Addr), No> {
        let id = self.free_id().ok_or(No::Full)?;
        let mut address = [0u8; 6];
        if !world.random(&mut address) {
            return Err(No::Unavailable);
        }
        address[0] = address[0] & !0b11 | 0b10;
        Ok((id, Addr(address)))
    }
}
