// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the access point's side of WPA3's exchange (SAE with hash-to-element, group 19),
//! written on its own from the group's parts (`nexus_wlan::sae::group`, whose vectors are the
//! standard's): it reads and writes its frames by hand and shares no state machine with the
//! station. Its scalars come from the model's own seed, so a run repeats.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P6)

use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::crypto::Secret;
use nexus_wlan::frame::Subtype;
use nexus_wlan::sae::group::{Commit, Keys, Peer, Pwe};

use super::{AccessPoint, Guest};

/// An exchange with the station.
pub(super) struct Entered {
    keys: Keys,
    scalar: [u8; 32],
    element: [u8; 64],
    their_scalar: [u8; 32],
    their_element: [u8; 64],
    /// The count of our last confirm, and of the station's last one that held.
    sent: u16,
    seen: u16,
    /// The station's proof held.
    accepted: bool,
    /// The association that followed uses its key.
    pub(super) used: bool,
}

/// What the exchange keeps beside the station.
#[derive(Default)]
pub(super) struct Side {
    demands: u8,
    token: Vec<u8>,
    counter: u64,
}

impl AccessPoint {
    /// An authentication frame of the exchange's algorithm.
    pub(super) fn sae(&mut self, from: Addr, body: &[u8]) {
        let word = |at: usize| body.get(at..at + 2).map(|two| u16::from_le_bytes([two[0], two[1]]));
        match (word(2), word(4)) {
            (Some(1), Some(126)) => self.commit(from, &body[6..]),
            // The other method, which it does not take from a station that could do this one.
            (Some(1), Some(_)) => self.sae_status(from, 1),
            (Some(2), Some(0)) if from == self.guest.addr => self.confirm(&body[6..]),
            _ => {}
        }
    }

    fn sae_status(&mut self, to: Addr, status: u16) {
        let mut answer = self.management(Subtype::Authentication, to);
        answer.extend_from_slice(&[3, 0, 1, 0]);
        answer.extend_from_slice(&status.to_le_bytes());
        answer.extend_from_slice(&[19, 0]);
        self.transmit(answer);
    }

    fn commit(&mut self, from: Addr, rest: &[u8]) {
        let Some(point) = self.config.point.clone() else { return self.sae_status(from, 13) };
        if self.config.sae.refuses_group || rest.get(..2) != Some(&[19, 0]) {
            return self.sae_status(from, 77);
        }
        let Some((scalar, behind)) = rest[2..].split_first_chunk::<32>() else { return };
        let Some((element, behind)) = behind.split_first_chunk::<64>() else { return };
        if self.sae.demands < self.config.sae.tokens {
            // A new token each time, of another length.
            self.sae.demands += 1;
            self.sae.token = self.fresh()[..usize::from(8 + self.sae.demands % 8)].to_vec();
            let mut demand = self.management(Subtype::Authentication, from);
            demand.extend_from_slice(&[3, 0, 1, 0, 76, 0, 19, 0]);
            demand.extend_from_slice(&[255, self.sae.token.len() as u8 + 1, 93]);
            demand.extend_from_slice(&self.sae.token);
            return self.transmit(demand);
        }
        if self.config.sae.tokens > 0 {
            let token = &self.sae.token;
            let carried = [&[255, token.len() as u8 + 1, 93][..], token].concat();
            if behind != carried {
                return;
            }
        }
        // The same commit again is answered with the same commit: ours did not arrive.
        let known = self.guest.addr == from
            && self.guest.sae.as_ref().is_some_and(|entered| {
                entered.their_scalar == *scalar && entered.their_element == *element
            });
        if !known {
            let Ok(peer) = Peer::read(scalar, element) else { return };
            let pwe = Pwe::new(&point, self.config.addr, from);
            let seed = Secret::new(self.fresh());
            let Some(ours) = Commit::new(&pwe, &seed, &mut self.sae.counter) else { return };
            let Some(keys) = ours.keys(&pwe, &peer) else { return };
            let entered = Entered {
                keys,
                scalar: *ours.scalar(),
                element: *ours.element(),
                their_scalar: *scalar,
                their_element: *element,
                sent: 0,
                seen: 0,
                accepted: false,
                used: false,
            };
            // A station whose keys are still in use here keeps them until it proved itself anew.
            if self.guest.addr == from && self.guest.protected && self.guest.keys.is_some() {
                self.guest.sae = Some(entered);
            } else {
                self.guest = Guest { addr: from, sae: Some(entered), ..Guest::default() };
            }
        }
        let Some(entered) = &self.guest.sae else { return };
        let mut answer = self.management(Subtype::Authentication, from);
        answer.extend_from_slice(&[3, 0, 1, 0, 126, 0, 19, 0]);
        answer.extend_from_slice(&entered.scalar);
        answer.extend_from_slice(&entered.element);
        self.transmit(answer);
        self.send_confirm();
    }

    /// Our confirm, with the next count.
    fn send_confirm(&mut self) {
        let Some(entered) = &mut self.guest.sae else { return };
        entered.sent = entered.sent.saturating_add(1);
        let (ours, theirs) =
            ((&entered.scalar, &entered.element), (&entered.their_scalar, &entered.their_element));
        let proof = entered.keys.proof(entered.sent, ours.0, ours.1, theirs.0, theirs.1);
        let count = entered.sent;
        let mut answer = self.management(Subtype::Authentication, self.guest.addr);
        answer.extend_from_slice(&[3, 0, 2, 0, 0, 0]);
        answer.extend_from_slice(&count.to_le_bytes());
        answer.extend_from_slice(&proof);
        self.transmit(answer);
    }

    fn confirm(&mut self, rest: &[u8]) {
        let (Some(entered), Some(count), Some(proof)) =
            (&mut self.guest.sae, rest.first_chunk::<2>(), rest.get(2..34))
        else {
            return;
        };
        let (ours, theirs) =
            ((&entered.scalar, &entered.element), (&entered.their_scalar, &entered.their_element));
        let count = u16::from_le_bytes(*count);
        // A proof that does not hold is a wrong password: no answer, the station's tries run out.
        if entered.keys.proof(count, theirs.0, theirs.1, ours.0, ours.1) != proof {
            self.counts.wrong_checks += 1;
            return;
        }
        if !core::mem::replace(&mut entered.accepted, true) {
            entered.seen = count;
            self.counts.exchanges += 1;
        } else if count > entered.seen && count != u16::MAX {
            // Its confirm again with a later count: ours did not arrive. Answered with the last
            // count, which nobody answers.
            entered.seen = count;
            entered.sent = u16::MAX - 1;
            self.send_confirm();
        }
    }

    /// Which key the association asked for with `element` (the station's security element, or
    /// none) is entered with, as the status it is answered with. `None`: it is not answered: the
    /// station's proof has not arrived, and ours goes out once more.
    pub(super) fn way_in(&mut self, element: Option<&[u8]>) -> Option<u16> {
        self.guest.key = None;
        let Some(element) = element else { return Some(0) };
        if element.get(19) != Some(&8) {
            self.guest.key = self.config.key.clone();
            // "No such key management here."
            return Some(if self.guest.key.is_some() { 0 } else { 43 });
        }
        if element.get(20).is_none_or(|bits| bits & 0x80 == 0) {
            // "Not without protected management frames."
            return Some(31);
        }
        match &mut self.guest.sae {
            Some(entered) if entered.accepted => {
                entered.used = true;
                self.guest.key = Some(entered.keys.key());
                Some(0)
            }
            Some(_) => {
                self.send_confirm();
                None
            }
            None => Some(if self.config.point.is_some() { 1 } else { 43 }),
        }
    }
}
