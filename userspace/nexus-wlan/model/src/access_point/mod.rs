// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a model access point: beacons, authentication, association, the other side of the key
//! handshake with its repeats, group rekey, protected management frames, a channel switch. It is
//! written against the standard on its own: it shares the crate's hashes and ciphers, whose
//! vectors are published ones, and no handshake code.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use alloc::vec;
use alloc::vec::Vec;

use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::cipher::{bip_seal, ccmp_header, ccmp_open, ccmp_seal, read_ccmp_header};
use nexus_wlan::crypto::{PairKeys, Secret};
use nexus_wlan::frame::{Header, Kind, Subtype};
use nexus_wlan::ie::{find, id};

use crate::air::MILLISECOND;
use crate::net::{Net, ROUTER_MAC};

mod config;
mod keys;
mod sae;
mod script;

pub use config::{Config, Protection, Sae};

/// Where the station stands with this access point.
#[derive(Default)]
struct Guest {
    addr: Addr,
    associated: bool,
    element: Vec<u8>,
    protected: bool,
    /// WPA3's exchange with it, and the key its key handshake proves (WPA2's, or the exchange's).
    sae: Option<sae::Entered>,
    key: Option<Secret<32>>,
    nonce: [u8; 32],
    /// The keys of the handshake that runs, and the ones in use.
    candidate: Option<PairKeys>,
    keys: Option<PairKeys>,
    step: Step,
    /// A frame to send again, at most this often.
    repeat: Option<Repeat>,
    sent: u64,
    received: u64,
    /// What was said over the query procedure.
    asked: Option<u16>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Step {
    #[default]
    None,
    /// Message 1 is out.
    First,
    /// Message 3 is out.
    Third,
    Done,
    /// The first group message is out.
    Group,
}

struct Repeat {
    at: u64,
    left: u8,
}

/// What an access point has counted, for the tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub associations: u32,
    pub handshakes: u32,
    pub rekeys: u32,
    pub wrong_checks: u32,
    /// Exchanges of WPA3 in which the station proved the password.
    pub exchanges: u32,
    pub goodbyes: u32,
    pub query_answers: u32,
    pub probes: u32,
}

pub struct AccessPoint {
    pub config: Config,
    pub counts: Counts,
    /// It neither hears nor sends.
    pub off: bool,
    /// Answers every association with this status.
    pub refuse: Option<u16>,
    /// It never sends message 3 a second time, or any other repeat.
    guest: Guest,
    sae: sae::Side,
    counter: u64,
    group: [Secret<16>; 2],
    group_index: u8,
    group_sent: u64,
    management: [Secret<16>; 2],
    management_sent: u64,
    next_beacon: u64,
    switch: Option<(u8, u8, bool)>,
    script: script::Script,
    entropy: u64,
    pub out: Vec<Vec<u8>>,
    /// Every frame for the station or to all but beacons, as somebody listening keeps it.
    pub recorded: Vec<Vec<u8>>,
    sequence: u16,
    /// The number of flow 0's last frame.
    flow: u16,
    pub aggregates_granted: bool,
    /// So many fourth messages of a key handshake do not get through.
    pub fourth_lost: u8,
    /// The network behind it, if it has one.
    pub behind: Option<Net>,
    /// Ethernet payloads the station sent, decrypted, that the network behind did not answer.
    pub delivered: Vec<Vec<u8>>,
}

const BEACON: u64 = 102_400_000;

impl AccessPoint {
    #[must_use]
    pub fn new(config: Config) -> AccessPoint {
        let entropy = u64::from(config.addr.0[5]) << 8;
        let mut own = AccessPoint {
            config,
            counts: Counts::default(),
            off: false,
            refuse: None,
            guest: Guest::default(),
            sae: sae::Side::default(),
            counter: 0,
            group: [Secret::new([0; 16]), Secret::new([0; 16])],
            group_index: 1,
            group_sent: 0x20,
            management: [Secret::new([0; 16]), Secret::new([0; 16])],
            management_sent: 0x10,
            next_beacon: 0,
            switch: None,
            script: script::Script::default(),
            entropy,
            out: Vec::new(),
            recorded: Vec::new(),
            sequence: 0,
            flow: 4090,
            aggregates_granted: false,
            fourth_lost: 0,
            behind: None,
            delivered: Vec::new(),
        };
        own.group = [own.fresh_key(), own.fresh_key()];
        own.management = [own.fresh_key(), own.fresh_key()];
        own
    }

    fn fresh(&mut self) -> [u8; 32] {
        self.entropy += 1;
        let mut out = [0; 32];
        nexus_wlan::crypto::kdf_sha256(&self.entropy.to_le_bytes(), b"model", &[], &mut out);
        out
    }

    fn fresh_key(&mut self) -> Secret<16> {
        Secret::read(&self.fresh()[..16]).unwrap()
    }

    // ---- what a test does to it ---------------------------------------------------------------

    /// Changes the group's keys, and tells the station.
    pub fn rekey_group(&mut self, now: u64) {
        self.group_index = 3 - self.group_index;
        let at = usize::from(self.group_index - 1);
        self.group[at] = self.fresh_key();
        self.management[at] = self.fresh_key();
        self.group_sent = 0;
        self.management_sent = 0;
        // A station still in its first handshake gets the new keys with that.
        if self.guest.step != Step::Done {
            return;
        }
        self.guest.step = Step::Group;
        self.guest.repeat = Some(Repeat { at: now, left: 4 });
    }

    /// Changes the pair key: a whole handshake under the old one.
    pub fn rekey_pair(&mut self, now: u64) {
        if self.guest.step == Step::Done {
            self.begin_keys(now);
        }
    }

    /// Throws the station out, as the standard says it is done here.
    pub fn throw_out(&mut self, reason: u16) {
        let mut frame = self.management(Subtype::Deauthentication, self.guest.addr);
        frame.extend_from_slice(&reason.to_le_bytes());
        self.send_alone(frame);
        self.guest = Guest::default();
    }

    /// Throws everybody out with one frame to all.
    pub fn throw_all_out(&mut self, reason: u16) {
        let mut frame = self.management(Subtype::Deauthentication, Addr::BROADCAST);
        frame.extend_from_slice(&reason.to_le_bytes());
        if self.guest.protected {
            self.management_sent += 1;
            let at = usize::from(self.group_index - 1);
            let index = 3 + u16::from(self.group_index);
            let check =
                bip_seal(&self.management[at], &frame, index, self.management_sent).unwrap();
            frame.extend_from_slice(&check);
        }
        self.transmit(frame);
        self.guest = Guest::default();
    }

    /// It restarts: every station is forgotten, nobody is told.
    pub fn forget(&mut self) {
        self.guest = Guest::default();
    }

    pub fn switch_channel(&mut self, channel: u8, beacons: u8, quiet: bool) {
        self.switch = Some((channel, beacons, quiet));
    }

    /// Asks the station whether it still holds the keys.
    pub fn ask(&mut self, number: u16) {
        self.guest.asked = Some(number);
        let mut frame = self.management(Subtype::Action, self.guest.addr);
        frame.extend_from_slice(&[8, 0]);
        frame.extend_from_slice(&number.to_le_bytes());
        self.send_alone(frame);
    }

    #[must_use]
    pub fn in_use(&self) -> bool {
        self.guest.associated && self.guest.step == Step::Done
    }

    /// The traffic key in use, for a test that forges with it or compares it.
    #[must_use]
    pub fn traffic_key(&self) -> Option<Secret<16>> {
        self.guest.keys.as_ref().map(|keys| keys.traffic.clone())
    }

    /// Sends an Ethernet payload to the station (or, `all`, to everybody).
    pub fn send_data(&mut self, kind: u16, payload: &[u8], all: bool) {
        let to = if all { Addr::BROADCAST } else { self.guest.addr };
        let mut frame = vec![0x08, 0x02, 0, 0];
        frame.extend_from_slice(&to.0);
        frame.extend_from_slice(&self.config.addr.0);
        frame.extend_from_slice(&ROUTER_MAC);
        frame.extend_from_slice(&[0, 0]);
        let mut body = vec![0xaa, 0xaa, 3, 0, 0, 0];
        body.extend_from_slice(&kind.to_be_bytes());
        body.extend_from_slice(payload);
        self.seal_and_send(frame, body, all);
    }

    /// Asks to send flow 0 in aggregates of up to `size` frames, from the flow's next number on.
    pub fn offer_aggregates(&mut self, size: u16) {
        let mut frame = self.management(Subtype::Action, self.guest.addr);
        let start = (self.flow + 1) & 0xfff;
        frame.extend_from_slice(&[3, 0, 0x33]);
        frame.extend_from_slice(&(2 | size << 6).to_le_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&(start << 4).to_le_bytes());
        self.send_alone(frame);
    }

    /// Sends the next frame of flow 0; `lost`: it never gets through, whatever is repeated.
    pub fn send_in_flow(&mut self, payload: &[u8], lost: bool) {
        self.flow = (self.flow + 1) & 0xfff;
        let mut frame = vec![0x88, 0x02, 0, 0];
        frame.extend_from_slice(&self.guest.addr.0);
        frame.extend_from_slice(&self.config.addr.0);
        frame.extend_from_slice(&[2, 0, 0, 0, 9, 9, 0, 0, 0, 0]);
        let body = [&[0xaa, 0xaa, 3, 0, 0, 0, 8, 0], payload].concat();
        self.seal_and_send(frame, body, false);
        if lost {
            self.out.pop();
        }
    }

    /// Says that it gave up everything sent in flow 0 so far.
    pub fn give_up(&mut self) {
        let start = ((self.flow + 1) & 0xfff) << 4;
        let to = self.guest.addr;
        let head = [&[0x84, 0, 0, 0][..], &to.0, &self.config.addr.0, &[4, 0]].concat();
        self.out.push([&head[..], &start.to_le_bytes()].concat());
    }

    // ---- the frames ---------------------------------------------------------------------------

    /// Numbers a frame and puts it on the air. The ciphers leave the number out of their check.
    fn transmit(&mut self, mut frame: Vec<u8>) {
        let number = if frame[0] == 0x88 {
            self.flow
        } else {
            self.sequence = (self.sequence + 1) & 0xfff;
            self.sequence
        };
        frame[22..24].copy_from_slice(&(number << 4).to_le_bytes());
        if frame[0] != 0x80 {
            self.recorded.push(frame.clone());
        }
        self.out.push(frame);
    }

    fn management(&self, subtype: Subtype, to: Addr) -> Vec<u8> {
        let bits = match subtype {
            Subtype::AssociationResponse => 1,
            Subtype::ProbeResponse => 5,
            Subtype::Beacon => 8,
            Subtype::Disassociation => 10,
            Subtype::Authentication => 11,
            Subtype::Deauthentication => 12,
            Subtype::Action => 13,
            _ => unreachable!("the model sends no {subtype:?}"),
        };
        let mut frame = vec![bits << 4, 0, 0, 0];
        frame.extend_from_slice(&to.0);
        frame.extend_from_slice(&self.config.addr.0);
        frame.extend_from_slice(&self.config.addr.0);
        frame.extend_from_slice(&[0, 0]);
        frame
    }

    /// Sends a management frame to the station: encrypted when both sides protect them.
    fn send_alone(&mut self, mut frame: Vec<u8>) {
        if self.guest.protected && self.guest.keys.is_some() {
            let body = frame.split_off(24);
            frame[1] |= 0x40;
            self.seal_and_send(frame, body, false);
        } else {
            self.transmit(frame);
        }
    }

    fn seal_and_send(&mut self, mut frame: Vec<u8>, mut body: Vec<u8>, all: bool) {
        let (key, index, packet) = if all && self.config.encrypted() {
            self.group_sent += 1;
            let at = usize::from(self.group_index - 1);
            (Some(self.group[at].clone()), self.group_index, self.group_sent)
        } else {
            self.guest.sent += 1;
            (self.guest.keys.as_ref().map(|keys| keys.traffic.clone()), 0, self.guest.sent)
        };
        if let Some(key) = key {
            frame[1] |= 0x40;
            let check = ccmp_seal(&key, &frame, packet, &mut body).unwrap();
            frame.extend_from_slice(&ccmp_header(packet, index));
            frame.extend_from_slice(&body);
            frame.extend_from_slice(&check);
        } else {
            frame.extend_from_slice(&body);
        }
        self.transmit(frame);
    }

    fn beacon(&self, subtype: Subtype, to: Addr) -> Vec<u8> {
        let mut frame = self.management(subtype, to);
        frame.extend_from_slice(&[0; 8]);
        frame.extend_from_slice(&100u16.to_le_bytes());
        let private = if self.config.encrypted() { 0x10 } else { 0 };
        frame.extend_from_slice(&(0x0001u16 | private).to_le_bytes());
        frame.extend_from_slice(&[0, self.config.name.len() as u8]);
        frame.extend_from_slice(&self.config.name);
        frame.extend_from_slice(&[1, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]);
        if self.config.channel <= 14 {
            frame.extend_from_slice(&[3, 1, self.config.channel]);
        }
        if let Some(country) = self.config.country {
            frame.extend_from_slice(&[7, 6, country[0], country[1], b' ']);
            frame.extend_from_slice(&[self.config.channel, 1, 20]);
        }
        frame.extend_from_slice(&self.config.security_element());
        frame.extend_from_slice(&self.config.extension_element());
        if let Some((channel, left, quiet)) = self.switch {
            frame.extend_from_slice(&[37, 3, u8::from(quiet), channel, left]);
        }
        frame.extend_from_slice(&self.config.extra);
        frame
    }

    /// Time passes: beacons and repeats.
    pub fn tick(&mut self, now: u64) {
        self.run_script(now);
        if self.off {
            return;
        }
        if now >= self.next_beacon {
            self.next_beacon = now + BEACON;
            let beacon = self.beacon(Subtype::Beacon, Addr::BROADCAST);
            self.transmit(beacon);
            if let Some((channel, left, quiet)) = self.switch {
                self.switch = if left == 0 {
                    self.config.channel = channel;
                    None
                } else {
                    Some((channel, left - 1, quiet))
                };
            }
        }
        if self.guest.repeat.as_ref().is_some_and(|repeat| repeat.at <= now) {
            let left = self.guest.repeat.take().map_or(0, |repeat| repeat.left);
            if left == 0 {
                // The station never answered: thrown out, reason "handshake timed out".
                self.throw_out(15);
                return;
            }
            self.send_key_message();
            self.guest.repeat = Some(Repeat { at: now + 1_000 * MILLISECOND, left: left - 1 });
        }
    }

    /// When [`AccessPoint::tick`] has something to do.
    #[must_use]
    pub fn next(&self) -> u64 {
        if self.off {
            return self.script_next();
        }
        let repeat = self.guest.repeat.as_ref().map_or(u64::MAX, |repeat| repeat.at);
        self.next_beacon.min(repeat).min(self.script_next())
    }

    /// A frame of the station arrived.
    pub fn receive(&mut self, frame: &[u8], now: u64) {
        let Some(header) = Header::parse(frame) else { return };
        if self.off || !(header.receiver == self.config.addr || header.receiver.is_group()) {
            return;
        }
        if header.kind == Kind::Data
            && !(self.guest.associated && header.transmitter == self.guest.addr)
        {
            // "Data from somebody who is not associated here": in the clear, there is no key.
            let mut answer = self.management(Subtype::Deauthentication, header.transmitter);
            answer.extend_from_slice(&[7, 0]);
            return self.transmit(answer);
        }
        let mut whole = frame.to_vec();
        if header.protected {
            let keys = self.guest.keys.clone();
            let Some(keys) = keys.filter(|_| header.transmitter == self.guest.addr) else {
                return;
            };
            let body = &frame[header.len..];
            let Some((packet, _)) = read_ccmp_header(body) else { return };
            let Some((text, check)) = body[8..].split_last_chunk::<8>() else { return };
            let mut text = text.to_vec();
            if packet <= self.guest.received
                || !ccmp_open(&keys.traffic, &frame[..header.len], packet, &mut text, check)
            {
                self.counts.wrong_checks += 1;
                return;
            }
            self.guest.received = packet;
            whole.truncate(header.len);
            whole.extend_from_slice(&text);
        }
        let body = &whole[header.len..];
        match header.kind {
            Kind::Management => self.asked(&header, body, now),
            Kind::Data => self.data(&header, body, now),
            _ => {}
        }
    }

    fn asked(&mut self, header: &Header, body: &[u8], now: u64) {
        let from = header.transmitter;
        let known = self.guest.addr == from;
        match header.management() {
            Subtype::ProbeRequest => {
                let name = find(body, id::NAME, 0..=32).map_or(&[][..], |element| element.data);
                if name.is_empty() || name == self.config.name {
                    self.counts.probes += 1;
                    let answer = self.beacon(Subtype::ProbeResponse, from);
                    self.transmit(answer);
                }
            }
            Subtype::Authentication if body.starts_with(&[3, 0]) => self.sae(from, body),
            Subtype::Authentication => {
                let keep = known && self.guest.protected && self.guest.keys.is_some();
                if known && self.guest.associated && !keep {
                    // As a real one was heard to do (2026-12-27): first the old connection ends.
                    let mut end = self.management(Subtype::Disassociation, from);
                    end.extend_from_slice(&[1, 0]);
                    self.transmit(end);
                }
                if !keep {
                    self.guest = Guest { addr: from, ..Guest::default() };
                }
                let mut answer = self.management(Subtype::Authentication, from);
                answer.extend_from_slice(&[0, 0, 2, 0, 0, 0]);
                self.transmit(answer);
            }
            Subtype::AssociationRequest if known => self.associate(from, body, now),
            Subtype::Deauthentication if known => {
                if self.guest.protected && self.guest.keys.is_some() && !header.protected {
                    return;
                }
                self.counts.goodbyes += 1;
                self.guest = Guest::default();
            }
            Subtype::Action if known && body.len() >= 5 && body[..2] == [3, 0] => {
                let mut answer = self.management(Subtype::Action, from);
                answer.extend_from_slice(&[3, 1, body[2], 0, 0, body[3], body[4], 0, 0]);
                self.send_alone(answer);
            }
            Subtype::Action if known && body.len() >= 5 && body[..2] == [3, 1] => {
                self.aggregates_granted = body[3..5] == [0, 0];
            }
            Subtype::Action if known && body.len() >= 4 && body[0] == 8 => {
                let number = u16::from_le_bytes([body[2], body[3]]);
                if body[1] == 1 && self.guest.asked == Some(number) {
                    self.guest.asked = None;
                    self.counts.query_answers += 1;
                } else if body[1] == 0 {
                    let mut answer = self.management(Subtype::Action, from);
                    answer.extend_from_slice(&[8, 1]);
                    answer.extend_from_slice(&number.to_le_bytes());
                    self.send_alone(answer);
                }
            }
            _ => {}
        }
    }

    fn associate(&mut self, from: Addr, body: &[u8], now: u64) {
        let mut answer = self.management(Subtype::AssociationResponse, from);
        let element = find(&body[4..], id::RSN, 2..=255).map(|element| element.whole.to_vec());
        let fits = self.config.encrypted() == element.is_some();
        let status = match self.refuse {
            Some(status) => status,
            None if self.guest.protected && self.guest.keys.is_some() => 30,
            None if !fits => 40,
            None => match self.way_in(element.as_deref()) {
                Some(status) => status,
                None => return,
            },
        };
        answer.extend_from_slice(&[1, 0]);
        answer.extend_from_slice(&status.to_le_bytes());
        answer.extend_from_slice(&0xc001u16.to_le_bytes());
        answer.extend_from_slice(&[1, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]);
        answer.extend_from_slice(&self.config.extra);
        if status == 30 {
            // Come back in 300 units; meanwhile it asks for the keys and hears nothing.
            answer.extend_from_slice(&[56, 5, 3]);
            answer.extend_from_slice(&300u32.to_le_bytes());
            self.transmit(answer);
            // What it proved in WPA3's exchange stands when it comes back.
            self.guest = Guest { addr: from, sae: self.guest.sae.take(), ..Guest::default() };
            return;
        }
        self.transmit(answer);
        if status != 0 {
            return;
        }
        self.counts.associations += 1;
        self.guest.associated = true;
        // Its security element and, behind it, its extension element: its second key message
        // must carry the same.
        self.guest.element = element.unwrap_or_default();
        let extension = find(&body[4..], id::RSN_MORE, 1..=255);
        self.guest.element.extend_from_slice(extension.map_or(&[], |element| element.whole));
        self.guest.protected = self.guest.element.get(20).is_some_and(|bits| bits & 0x80 != 0);
        if self.config.encrypted() {
            self.begin_keys(now);
        } else {
            self.guest.step = Step::Done;
        }
    }

    fn data(&mut self, header: &Header, body: &[u8], now: u64) {
        if header.transmitter != self.guest.addr || !self.guest.associated || body.len() < 8 {
            return;
        }
        let kind = u16::from_be_bytes([body[6], body[7]]);
        if kind == 0x888e {
            self.key_message(&body[8..], now);
        } else if self.guest.step == Step::Done && (header.protected || !self.config.encrypted()) {
            match self.behind.as_mut().and_then(|net| net.receive(kind, &body[8..])) {
                Some(answer) => self.send_data(answer.kind, &answer.payload, answer.all),
                None => self.delivered.push(body[8..].to_vec()),
            }
        }
    }

    /// The name it goes by.
    #[must_use]
    pub fn name(&self) -> Name {
        Name::new(&self.config.name).unwrap()
    }
}
