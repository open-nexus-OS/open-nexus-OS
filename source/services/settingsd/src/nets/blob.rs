// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The known networks on the disk (`/state/settingsd/networks`): one blob, written whole.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: The bytes outlive an update: another form takes another version byte
//! TEST_COVERAGE: tests/networks.rs
//!
//! `N X N 1 | n | (id, security, auto, address[6], item:u32le, name_len, name) * n
//!  | r | item:u32le * r`

use alloc::vec::Vec;

use nexus_wire::codec::Reader;
use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::control::{Profile, KNOWN_MAX};
use nexus_wlan::record::{security_number, security_of};
use nexus_wlan::scan::Security;

use super::{Item, Known, Networks};

const HEAD: [u8; 4] = *b"NXN\x01";

impl Networks {
    /// The blob: every network that outlives this start, and the items still to delete.
    #[must_use]
    pub fn to_blob(&self) -> Vec<u8> {
        let kept = || self.list.iter().filter(|known| known.kept).map(|known| &known.profile);
        let mut out = Vec::from(HEAD);
        out.push(kept().count() as u8);
        for profile in kept() {
            out.extend_from_slice(&[
                profile.id,
                security_number(profile.security),
                u8::from(profile.auto),
            ]);
            out.extend_from_slice(&profile.address.0);
            out.extend_from_slice(&profile.item.to_le_bytes());
            out.push(profile.name.as_bytes().len() as u8);
            out.extend_from_slice(profile.name.as_bytes());
        }
        let retired = || self.retired.iter().filter(|item| item.kept);
        out.push(retired().count() as u8);
        for item in retired() {
            out.extend_from_slice(&item.id.to_le_bytes());
        }
        out
    }

    /// Reads a blob. `None` when it is not one whole, two of its networks are one, or an item is
    /// named twice.
    #[must_use]
    pub fn from_blob(blob: &[u8]) -> Option<Self> {
        let mut r = Reader::new(blob);
        if r.take_bytes(HEAD.len())? != HEAD {
            return None;
        }
        let mut nets = Self::new();
        for _ in 0..count(&mut r)? {
            let known = Known { profile: profile(&mut r)?, kept: true };
            let same = |other: &Known| {
                let (a, b) = (&other.profile, &known.profile);
                a.id == b.id
                    || (a.name == b.name && a.security == b.security)
                    || (b.item != 0 && a.item == b.item)
            };
            if nets.list.iter().any(same) {
                return None;
            }
            nets.list.push(known);
        }
        for _ in 0..count(&mut r)? {
            // An item to delete is one no record names: deleting it must cost no network its key.
            let named = |item: &u32| nets.list.iter().any(|known| known.profile.item == *item);
            let id = r.take_u32le().filter(|item| *item != 0 && !named(item))?;
            nets.retired.push(Item { id, kept: true });
        }
        r.finish_exact()?;
        Some(nets)
    }
}

fn count(r: &mut Reader<'_>) -> Option<u8> {
    r.take_u8().filter(|count| usize::from(*count) <= KNOWN_MAX)
}

fn profile(r: &mut Reader<'_>) -> Option<Profile> {
    let id = r.take_u8().filter(|id| usize::from(*id) < KNOWN_MAX)?;
    let security = security_of(r.take_u8()?).filter(|kind| *kind != Security::Unsupported)?;
    let auto = match r.take_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let address = Addr(r.take_bytes(6)?.try_into().ok()?);
    let item = r.take_u32le()?;
    let name = Name::new(r.take_len8_bytes(1, nexus_wlan::addr::NAME_MAX)?)?;
    // What `save` never writes: a borrowed address, a secret where none is, none where one is,
    // an open network joined unasked.
    let own = address.0[0] & 0b11 == 0b10;
    let secret = (item != 0) == (security != Security::Open);
    let asked = !(auto && security == Security::Open);
    (own && secret && asked).then_some(Profile { id, name, security, auto, address, item })
}
