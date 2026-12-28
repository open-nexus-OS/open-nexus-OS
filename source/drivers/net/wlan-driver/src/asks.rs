// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What a WiFi driver asks of other services, as frames: the known networks (settingsd), a
//! network's key (the vault), entropy for the key handshake (rngd). One exchange is out at a time.
//!
//! INVARIANT: what a network is joined with (the key of WPA2, the point of WPA3, or both) is in
//! the answer's frame, which the service loop wipes, and in a [`Use`], whose parts wipe
//! themselves. A part of a length that is none of the three, or a point that is not on the curve,
//! is no answer: the join ends as one without its secret, never with a part of it.

use alloc::vec::Vec;

use nexus_ipc::entropy;
use nexus_wire::settingsd as settings;
use nexus_wire::settingsd::networks::{self, Entry};
use nexus_wire::vault;
use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::control::{Profile, KNOWN_MAX};
use nexus_wlan::crypto::Secret;
use nexus_wlan::record::security_of;
use nexus_wlan::secret::Use;

/// One question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The networks the user keeps.
    Networks,
    /// The key in this item of the vault.
    Key(u32),
    /// Entropy for one join.
    Seed,
}

/// Whom it is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Peer {
    Settings,
    Vault,
    Entropy,
}

/// What came back; `None` = refused, or not what was asked for.
#[derive(Debug)]
pub enum Answer {
    Networks(Option<Vec<Profile>>),
    Key(Option<Use>),
    Seed(Option<Secret<32>>),
}

/// Length of the longest request here.
pub const REQUEST_MAX: usize = 16;

impl Ask {
    /// The request; `nonce` tells one asking of the entropy service from another.
    pub fn encode(self, nonce: u32, out: &mut [u8; REQUEST_MAX]) -> (Peer, usize) {
        let mut put = |peer, bytes: &[u8]| {
            let len = bytes.len().min(REQUEST_MAX);
            out[..len].copy_from_slice(&bytes[..len]);
            (peer, len)
        };
        match self {
            Self::Networks => {
                let request = [settings::MAGIC0, settings::MAGIC1, settings::VERSION];
                let [a, b, c] = request;
                put(Peer::Settings, &[a, b, c, networks::OP_NET_LIST])
            }
            Self::Key(item) => put(Peer::Vault, &vault::encode_item_use(item)),
            Self::Seed => put(Peer::Entropy, &entropy::request(nonce, 32)),
        }
    }

    /// The answer to this question in `frame`; `None` = the frame is not one.
    pub fn decode(self, nonce: u32, frame: &[u8]) -> Option<Answer> {
        match self {
            Self::Networks => {
                let mut list = Vec::new();
                let status = networks::decode_list(frame, |entry| list.extend(profile(&entry)))?;
                Some(Answer::Networks((status == settings::STATUS_OK).then_some(list)))
            }
            Self::Key(_) => {
                let (status, value) = vault::decode_rsp(vault::OP_ITEM_USE, frame)?;
                let used = vault::decode_use_value(value)
                    .filter(|(kind, _)| {
                        status == vault::STATUS_OK && *kind == vault::KIND_NETWORK_KEY
                    })
                    .and_then(|(_, used)| Use::read(used));
                Some(Answer::Key(used))
            }
            Self::Seed => {
                let mut seed = [0u8; 32];
                let filled = entropy::answer(frame, nonce, &mut seed)?;
                Some(Answer::Seed(filled.then(|| Secret::take(&mut seed))))
            }
        }
    }

    /// The answer of a service that died or refused the request.
    pub fn unanswered(self) -> Answer {
        match self {
            Self::Networks => Answer::Networks(None),
            Self::Key(_) => Answer::Key(None),
            Self::Seed => Answer::Seed(None),
        }
    }
}

/// A record as the control reads it. A kind of security this version does not know, or a number
/// beyond the last, is no network of ours.
fn profile(entry: &Entry<'_>) -> Option<Profile> {
    let id = Some(entry.id).filter(|id| usize::from(*id) < KNOWN_MAX)?;
    Some(Profile {
        id,
        name: Name::new(entry.which.name)?,
        security: security_of(entry.which.security)?,
        auto: entry.auto,
        address: Addr(entry.address),
        item: entry.item,
    })
}
