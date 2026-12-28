// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the access point's side of the key handshake, written on its own: what it repeats, it
//! repeats with the next counter, as the standard says.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use alloc::vec;
use alloc::vec::Vec;

use nexus_wlan::crypto::{message_check, pair_keys, wrap_key_data, Family, PairKeys};

use super::{AccessPoint, Repeat, Step};

impl AccessPoint {
    pub(super) fn begin_keys(&mut self, now: u64) {
        self.guest.nonce = self.fresh();
        self.guest.candidate = None;
        self.guest.step = Step::First;
        self.guest.repeat = Some(Repeat { at: now, left: 4 });
    }

    /// The station came in by WPA3's exchange: its key frames are that key management's.
    fn by_sae(&self) -> bool {
        self.guest.sae.as_ref().is_some_and(|entered| entered.used)
    }

    fn family(&self) -> Family {
        if self.by_sae() {
            Family::Sha256
        } else {
            self.config.family
        }
    }

    fn version(&self) -> u16 {
        match (self.by_sae(), self.config.family) {
            (true, _) => 0,
            (false, Family::Sha1) => 2,
            (false, Family::Sha256) => 3,
        }
    }

    /// Sends the message the handshake stands at, each time with the next counter.
    pub(super) fn send_key_message(&mut self) {
        self.counter += 1;
        let (bits, confirm, wrap, data) = match self.guest.step {
            Step::First => {
                // In a renewal both sides say that they have keys.
                let secure = if self.guest.keys.is_some() { 0x0200 } else { 0 };
                (0x0088 | secure, None, None, Vec::new())
            }
            Step::Third => {
                let keys = self.guest.candidate.clone().unwrap();
                let mut data = self.config.security_element();
                let extension = self.config.sae.third_extension.clone();
                data.extend_from_slice(&extension.unwrap_or(self.config.extension_element()));
                data.extend_from_slice(&self.group_entries());
                (0x13c8, Some(keys.confirm), Some(keys.wrap), data)
            }
            Step::Group => {
                let Some(keys) = self.guest.keys.clone() else { return };
                (0x1380, Some(keys.confirm), Some(keys.wrap), self.group_entries())
            }
            _ => return,
        };
        let mut frame = vec![2, 3, 0, 0, 2];
        frame.extend_from_slice(&(bits | self.version()).to_be_bytes());
        frame.extend_from_slice(&if bits & 0x0008 != 0 { [0, 16] } else { [0, 0] });
        frame.extend_from_slice(&self.counter.to_be_bytes());
        let nonce = if self.guest.step == Step::Group { [0; 32] } else { self.guest.nonce };
        frame.extend_from_slice(&nonce);
        frame.extend_from_slice(&[0; 16]);
        let received = if wrap.is_some() { self.group_sent } else { 0 };
        frame.extend_from_slice(&received.to_le_bytes());
        frame.extend_from_slice(&[0; 8 + 16]);
        let data = match wrap {
            Some(wrap) => {
                let mut plain = data;
                if !plain.len().is_multiple_of(8) || plain.len() < 16 {
                    plain.push(0xdd);
                    while !plain.len().is_multiple_of(8) || plain.len() < 16 {
                        plain.push(0);
                    }
                }
                let mut out = vec![0; plain.len() + 8];
                wrap_key_data(&wrap, &plain, &mut out).unwrap();
                out
            }
            None => data,
        };
        frame.extend_from_slice(&(data.len() as u16).to_be_bytes());
        frame.extend_from_slice(&data);
        let len = (frame.len() - 4) as u16;
        frame[2..4].copy_from_slice(&len.to_be_bytes());
        if let Some(confirm) = confirm {
            let check = message_check(self.family(), &confirm, &frame);
            frame[81..97].copy_from_slice(&check);
        }
        let to = self.guest.addr;
        let mut head = vec![0x08, 0x02, 0, 0];
        head.extend_from_slice(&to.0);
        head.extend_from_slice(&self.config.addr.0);
        head.extend_from_slice(&self.config.addr.0);
        head.extend_from_slice(&[0, 0]);
        let mut body = vec![0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e];
        body.extend_from_slice(&frame);
        self.seal_and_send(head, body, false);
    }

    fn group_entries(&self) -> Vec<u8> {
        let at = usize::from(self.group_index - 1);
        let mut data = vec![0xdd, 22, 0, 0x0f, 0xac, 1, self.group_index, 0];
        data.extend_from_slice(self.group[at].expose());
        if self.guest.protected {
            data.extend_from_slice(&[0xdd, 28, 0, 0x0f, 0xac, 9, 3 + self.group_index, 0]);
            data.extend_from_slice(&self.management_sent.to_le_bytes()[..6]);
            data.extend_from_slice(self.management[at].expose());
        }
        data
    }

    pub(super) fn key_message(&mut self, frame: &[u8], now: u64) {
        if frame.len() < 99 {
            return;
        }
        let bits = u16::from_be_bytes([frame[5], frame[6]]);
        let counter = u64::from_be_bytes(frame[9..17].try_into().unwrap());
        if counter != self.counter || bits & 0x0100 == 0 {
            return;
        }
        let family = self.family();
        let holds = |keys: &PairKeys| {
            let mut blank = frame.to_vec();
            blank[81..97].fill(0);
            message_check(family, &keys.confirm, &blank) == frame[81..97]
        };
        match self.guest.step {
            // The second message alone carries key data: the station's security element.
            Step::First if bits & 0x0008 != 0 && frame.len() > 99 => {
                let nonce: [u8; 32] = frame[17..49].try_into().unwrap();
                let keys = pair_keys(
                    family,
                    self.guest.key.as_ref().unwrap(),
                    self.config.addr,
                    self.guest.addr,
                    &self.guest.nonce,
                    &nonce,
                );
                // A wrong check is a wrong passphrase: no answer, the repeats run out.
                if !holds(&keys) {
                    self.counts.wrong_checks += 1;
                    return;
                }
                if frame[99..] != self.guest.element {
                    return self.throw_out(17);
                }
                self.guest.candidate = Some(keys);
                self.guest.step = Step::Third;
                self.guest.repeat = Some(Repeat { at: now, left: 4 });
            }
            Step::Third if self.fourth_lost > 0 => self.fourth_lost -= 1,
            Step::Third if bits & 0x0208 == 0x0208 => {
                if !self.guest.candidate.as_ref().is_some_and(holds) {
                    self.counts.wrong_checks += 1;
                    return;
                }
                self.guest.keys = self.guest.candidate.take();
                self.guest.sent = 0;
                self.guest.received = 0;
                self.guest.step = Step::Done;
                self.guest.repeat = None;
                self.counts.handshakes += 1;
            }
            Step::Group
                if bits & 0x0208 == 0x0200 && self.guest.keys.as_ref().is_some_and(holds) =>
            {
                self.guest.step = Step::Done;
                self.guest.repeat = None;
                self.counts.rekeys += 1;
            }
            _ => {}
        }
    }
}
