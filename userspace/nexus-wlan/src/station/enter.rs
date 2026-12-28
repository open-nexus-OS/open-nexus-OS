// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the way into a network: which way an access point is entered (open, with the key of
//! WPA2, or by WPA3's exchange), the authentication and the association. The way is chosen once
//! for an access point, from the kind the network was saved as, what the access point offers and
//! what the join holds, and nothing changes it afterwards: a network saved as WPA3 has no way but
//! WPA3, and an exchange that failed does not become a WPA2 join of the same access point.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1, P6)
//! TEST_COVERAGE: model/tests/join.rs, model/tests/sae.rs (against the model access point)

use alloc::vec::Vec;

use crate::addr::Addr;
use crate::frame::{self, AssociationResponse, Authentication, Beacon};
use crate::ie::{find, Choice, KeyManagement, EXTENSION};
use crate::rates::Capabilities;
use crate::record::Failure;
use crate::regulatory::Band;
use crate::rsn::{Handshake, Setup};
use crate::sae::{self, Exchange};
use crate::scan::{Row, Security};
use crate::secret::NetworkKey;

use super::{Action, Attempt, Join, Partner, Phase, Station};
use super::{ANSWER_WAIT, MILLISECOND, TRIES};

/// An answer of WPA3's exchange: an access point computes before it sends one.
const SAE_WAIT: u64 = 1_000 * MILLISECOND;
/// The whole key handshake: an access point repeats its message once a second, four times.
const KEYS_WAIT: u64 = 5_000 * MILLISECOND;
/// The longest an access point may ask to come back later.
const COME_BACK_MAX: u64 = 2_000 * MILLISECOND;
/// Status "refused for now, come back".
const STATUS_COME_BACK: u16 = 30;
const TIMEOUT_ELEMENT: u8 = 56;

/// Whether the join holds what its kind of network is entered with at all.
pub(super) fn holds_what_it_needs(join: &Join) -> bool {
    match join.security {
        Security::Open => true,
        Security::Passphrase => join.key.is_some() || join.point.is_some(),
        Security::Sae => join.point.is_some(),
        Security::Unsupported => false,
    }
}

/// The way `row` is entered with what `join` holds; `Ok(None)`: without a key. `Err`: this access
/// point offers no way that the join holds the secret for.
pub(super) fn choice(join: &Join, row: &Row) -> Result<Option<Choice>, Failure> {
    if join.security == Security::Open {
        return Ok(None);
    }
    let offer = row.rsn.ok_or(Failure::Unsupported)?;
    // WPA3 wherever it is offered and its point is here. A network saved as WPA3 has no other way.
    if row.sae && join.point.is_some() {
        return Ok(Some(Choice { management: KeyManagement::Sae, protection: true }));
    }
    let keyed = join.security == Security::Passphrase && join.key.is_some();
    if !keyed || !(offer.passphrase || offer.passphrase_sha256) {
        return Err(Failure::Unsupported);
    }
    // The older hash only where the network offers nothing newer.
    let management = match offer.passphrase_sha256 {
        true => KeyManagement::PassphraseSha256,
        false => KeyManagement::Passphrase,
    };
    Ok(Some(Choice { management, protection: offer.protection_capable }))
}

/// WPA3's exchange with `access_point` when that is the way in; `counter` moves on with it.
/// `Err`: it is the way in and cannot be begun.
pub(super) fn exchange(
    join: &Join,
    choice: Option<Choice>,
    access_point: Addr,
    counter: &mut u64,
) -> Result<Option<Exchange>, ()> {
    if choice.map(|choice| choice.management) != Some(KeyManagement::Sae) {
        return Ok(None);
    }
    let point = join.point.as_ref().ok_or(())?;
    let exchange = Exchange::new(point, &join.seed, counter, join.address, access_point);
    exchange.map(Some).ok_or(())
}

/// The first frame to `access_point` and how long its answer may take.
pub(super) fn first_frame(
    join: &Join,
    sae: Option<&Exchange>,
    access_point: Addr,
) -> (Vec<u8>, u64) {
    match sae {
        Some(exchange) => {
            (frame::authentication(join.address, access_point, &exchange.first()), SAE_WAIT)
        }
        None => (frame::authentication_request(join.address, access_point), ANSWER_WAIT),
    }
}

impl Attempt {
    /// The key the key handshake proves: the exchange's when WPA3 is the way in, and then never
    /// the join's.
    fn network_key(&self) -> Option<NetworkKey> {
        match (self.choice?.management, &self.sae) {
            (KeyManagement::Sae, Some(exchange)) => exchange.key(),
            (KeyManagement::Sae, None) | (_, Some(_)) => None,
            (_, None) => self.join.key.clone(),
        }
    }

    /// Our security extension element: WPA3 sends one, nothing else does.
    fn extension(&self) -> &'static [u8] {
        match self.sae {
            Some(_) => &EXTENSION,
            None => &[],
        }
    }
}

impl Station {
    /// The way the access point of the attempt under way is entered, as a kind of security: a
    /// network saved with WPA2 is entered with WPA3 where that is offered.
    #[must_use]
    pub fn enters(&self) -> Option<Security> {
        let attempt = self.attempt.as_ref()?;
        Some(match attempt.choice.map(|choice| choice.management) {
            None => Security::Open,
            Some(KeyManagement::Sae) => Security::Sae,
            Some(_) => Security::Passphrase,
        })
    }

    pub(super) fn authenticated(&mut self, body: &[u8], now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        let Some(exchange) = &mut attempt.sae else {
            let Phase::Authenticating { .. } = attempt.phase else { return };
            let Some(answer) = Authentication::parse(body) else { return };
            if (answer.algorithm, answer.step) != (0, 2) {
                return;
            }
            if answer.status != 0 {
                return self.failed(Failure::Refused, now, out);
            }
            attempt.phase = Phase::Associating { tries: TRIES, until: now + ANSWER_WAIT };
            return self.ask_association(out);
        };
        // While the exchange runs, and behind it: a confirm of ours may not have arrived.
        let running = match attempt.phase {
            Phase::Authenticating { tries, .. } => Some(tries),
            Phase::Associating { .. } => None,
            _ => return,
        };
        let (station, access_point) = (attempt.join.address, attempt.row.addr);
        match exchange.receive(body) {
            Ok(sae::Step::Send(body)) => {
                if let Some(tries) = running {
                    attempt.phase = Phase::Authenticating { tries, until: now + SAE_WAIT };
                }
                self.send(frame::authentication(station, access_point, &body), false, out);
            }
            Ok(sae::Step::Again(body)) => {
                self.send(frame::authentication(station, access_point, &body), false, out);
            }
            Ok(sae::Step::Accepted) => {
                attempt.phase = Phase::Associating { tries: TRIES, until: now + ANSWER_WAIT };
                self.ask_association(out);
            }
            Err(rejected) => {
                // A refusal that ends the exchange ends the try at this access point: the next
                // one, or the end; never this one again another way.
                if let Some(failure) = rejected.failure().filter(|_| running.is_some()) {
                    self.failed(failure, now, out);
                }
            }
        }
    }

    /// The answer to an authentication frame did not come in time.
    pub(super) fn authentication_deadline(&mut self, tries: u8, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        let (station, access_point) = (attempt.join.address, attempt.row.addr);
        let (request, tries, wait) = match &mut attempt.sae {
            // The exchange counts its own tries: a token demand takes one too.
            Some(exchange) => match exchange.deadline() {
                Ok(body) => (frame::authentication(station, access_point, &body), tries, SAE_WAIT),
                Err(failure) => return self.failed(failure, now, out),
            },
            None if tries <= 1 => return self.failed(Failure::Timeout, now, out),
            None => (frame::authentication_request(station, access_point), tries - 1, ANSWER_WAIT),
        };
        attempt.phase = Phase::Authenticating { tries, until: now + wait };
        self.send(request, false, out);
    }

    pub(super) fn ask_association(&self, out: &mut Vec<Action>) {
        let Some(attempt) = &self.attempt else { return };
        let band = attempt.span.primary().band();
        let mut extra = attempt.element.clone();
        extra.extend_from_slice(match band {
            Band::Two => &self.radio.two,
            Band::Five => &self.radio.five,
        });
        extra.extend_from_slice(attempt.extension());
        // "Infrastructure", short slots, and "encrypts" when the network does.
        let mut capability = 0x0001 | attempt.row.capability & 0x0420;
        if attempt.choice.is_some() {
            capability |= Beacon::PRIVACY;
        }
        let request = frame::association_request(
            attempt.join.address,
            attempt.row.addr,
            capability,
            &attempt.join.name,
            &self.radio.capabilities.legacy_rates(band),
            &extra,
        );
        self.send(request, false, out);
    }

    pub(super) fn associated(&mut self, body: &[u8], now: u64, out: &mut Vec<Action>) {
        let radio = self.radio.capabilities;
        let Some(attempt) = &mut self.attempt else { return };
        let Phase::Associating { tries, .. } = attempt.phase else { return };
        let Some(answer) = AssociationResponse::parse(body) else { return };
        if answer.status == STATUS_COME_BACK && tries > 1 {
            // It still holds our keys from before and is asking whether they are in use.
            let wait = find(answer.elements, TIMEOUT_ELEMENT, 5..=5)
                .filter(|element| element.data[0] == 3)
                .and_then(|element| element.data[1..].first_chunk().copied())
                .map_or(ANSWER_WAIT, |units| {
                    u64::from(u32::from_le_bytes(units)).saturating_mul(1_024_000)
                });
            let until = now + wait.min(COME_BACK_MAX);
            attempt.phase = Phase::Associating { tries: tries - 1, until };
            return;
        }
        if answer.status != 0 || answer.number == 0 {
            return self.failed(Failure::Refused, now, out);
        }
        // A way in with a key and no key for it is no way in: it never ends as a join without.
        let key = attempt.network_key();
        if attempt.choice.is_some() && key.is_none() {
            return self.failed(Failure::Unsupported, now, out);
        }
        let told = Capabilities::read(answer.elements);
        if told != Capabilities::default() {
            attempt.common = radio.common(&told);
        }
        out.push(Action::Partner(Some(Partner {
            addr: attempt.row.addr,
            number: answer.number,
            interval: attempt.row.interval,
            common: attempt.common,
            encrypted: attempt.choice.is_some(),
        })));
        let (Some(choice), Some(key)) = (attempt.choice, key) else {
            return self.joined(out);
        };
        attempt.handshake = Handshake::new(Setup {
            key,
            management: choice.management,
            protection: choice.protection,
            access_point: attempt.row.addr,
            station: attempt.join.address,
            our_element: &attempt.element,
            their_element: &attempt.row.rsn_element,
            our_extension: attempt.extension(),
            their_extension: &attempt.row.extension,
        });
        attempt.phase = Phase::Keys { until: now + KEYS_WAIT };
        if attempt.handshake.is_none() {
            self.failed(Failure::Unsupported, now, out);
        }
    }
}
