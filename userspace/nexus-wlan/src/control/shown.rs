// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What the control says of itself: the state record, made anew from what it knows.

use alloc::vec::Vec;

use super::{same_network, Control, Phase};
use crate::record::{Failure, Radio, Record, Seen, State, SEEN_MAX};
use crate::regulatory::Band;

impl Control {
    /// The state record; its generation is one higher when anything in it changed.
    pub fn record(&mut self) -> &Record {
        let joined = match self.phase {
            Phase::Joined { id, .. } => self.profile(id),
            _ => None,
        };
        let mut record = Record {
            radio: if self.phase == Phase::Off { Radio::Off } else { Radio::On },
            state: match self.phase {
                Phase::Off => State::Idle,
                // A look every few seconds does not move the record.
                Phase::Idle { .. } | Phase::Looking { .. } => match self.failure {
                    Failure::None => State::Idle,
                    _ => State::Failed,
                },
                Phase::Scanning => State::Scanning,
                Phase::Secret { .. } | Phase::Joining { .. } => State::Joining,
                Phase::Joined { .. } => State::Joined,
            },
            error: self.failure,
            band: match self.phase {
                Phase::Joined { band, .. } => Some(band),
                _ => None,
            },
            signal: if joined.is_some() { self.signal } else { 0 },
            joined: None,
            generation: self.shown.generation,
            networks: Vec::new(),
        };
        for network in self.networks.iter().take(SEEN_MAX) {
            let known = self.profiles.iter().find(|p| same_network(p, network));
            let here = joined.is_some_and(|profile| same_network(&profile, network));
            if here {
                record.joined = Some(record.networks.len() as u8);
            }
            record.networks.push(Seen {
                name: network.name,
                signal: if here { self.signal } else { network.signal },
                security: network.security,
                known: known.is_some(),
                joined: here,
                auto: known.is_some_and(|profile| profile.auto),
                five: network.channel.band() == Band::Five,
            });
        }
        if record != self.shown {
            record.generation = record.generation.wrapping_add(1);
            self.shown = record;
        }
        &self.shown
    }
}
