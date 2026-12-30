// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which network the radio is on: the user's wish first, then the strongest known one,
//! never an open one unasked, never a wrong key twice, and a scan of its own only while there is
//! no network.

use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::control::{Busy, Command, Control, Outcome, Profile, Want};
use nexus_wlan::record::{Failure, Radio, State};
use nexus_wlan::regulatory::{Band, Channel};
use nexus_wlan::scan::{Network, Security};
use proptest::prelude::*;

/// The network the user names (RFC-0136, "The named network").
mod named;

const SECOND: u64 = 1_000_000_000;

fn name(id: u8) -> Name {
    Name::new(&[b'n', b'0' + id]).unwrap()
}

fn profile(id: u8) -> Profile {
    let address = Addr([2, 0, 0, 0, 0, id]);
    let security = Security::Passphrase;
    Profile { id, name: name(id), security, auto: true, address, item: 100 + u32::from(id) }
}

fn network(id: u8, signal: i8) -> Network {
    let channel = Channel::from_number(if id % 2 == 0 { 6 } else { 36 }).unwrap();
    let addr = Addr([2, 0, 0, 0, 1, id]);
    let security = Security::Passphrase;
    Network { name: name(id), security, sae: false, signal, channel, addr, heard: 0 }
}

/// The networks as a scan that ends at `now` heard them.
fn heard_at(networks: &[Network], now: u64) -> Vec<Network> {
    networks.iter().map(|network| Network { heard: now, ..*network }).collect()
}

struct Desk {
    control: Control,
    now: u64,
    out: Vec<Command>,
}

impl Desk {
    fn new(profiles: &[Profile], want: Want) -> Desk {
        let mut desk = Desk { control: Control::new(), now: 0, out: Vec::new() };
        desk.wish(true, profiles, want);
        assert_eq!(desk.take(), [Command::RadioOn, Command::Scan]);
        desk
    }

    fn take(&mut self) -> Vec<Command> {
        core::mem::take(&mut self.out)
    }

    fn wish(&mut self, radio: bool, profiles: &[Profile], want: Want) {
        self.control.wish(radio, profiles, want, self.now, &mut self.out);
    }

    /// A scan or a look ends now and heard all of `networks`.
    fn scanned(&mut self, networks: &[Network]) -> Vec<Command> {
        self.control.scanned(heard_at(networks, self.now), self.now, &mut self.out);
        self.take()
    }

    /// It ends now; `networks` stand in the radio's table as last heard at their own instants.
    fn scanned_with_old(&mut self, networks: &[Network]) -> Vec<Command> {
        self.control.scanned(networks.to_vec(), self.now, &mut self.out);
        self.take()
    }

    /// Joined to network 1, then lost at `SECOND` past the join.
    fn lost(look: bool) -> Desk {
        let mut desk = Desk::new(&[profile(1), profile(2)], Want::Auto);
        desk.scanned(&[network(1, -40)]);
        desk.secret(1, true);
        desk.joined();
        desk.now += SECOND;
        let first = if look { Command::Look } else { Command::Scan };
        assert_eq!(desk.outcome(Outcome::Lost { look }), [first]);
        desk
    }

    fn secret(&mut self, id: u8, given: bool) -> Vec<Command> {
        self.control.secret(id, given, self.now, &mut self.out);
        self.take()
    }

    fn outcome(&mut self, outcome: Outcome) -> Vec<Command> {
        self.control.outcome(outcome, self.now, &mut self.out);
        self.take()
    }

    fn joined(&mut self) {
        let outcome = Outcome::Joined { band: Band::Five, signal: -50 };
        assert_eq!(self.outcome(outcome), []);
    }

    /// Lets time pass to the next deadline.
    fn wait(&mut self) -> Vec<Command> {
        self.now = self.control.next_deadline().expect("nothing is waited for");
        self.control.tick(self.now, &mut self.out);
        self.take()
    }
}

#[test]
fn the_strongest_known_network_is_joined() {
    let mut desk = Desk::new(&[profile(1), profile(2)], Want::Auto);
    let networks = [network(3, -30), network(2, -40), network(1, -60)];
    assert_eq!(desk.scanned(&networks), [Command::AskSecret(2)]);
    assert_eq!(desk.secret(2, true), [Command::Join(profile(2))]);
    desk.joined();
    let record = desk.control.record().clone();
    assert_eq!((record.radio, record.state, record.joined), (Radio::On, State::Joined, Some(1)));
    assert_eq!((record.band, record.signal), (Some(Band::Five), -50));
    assert!(record.networks[1].joined && record.networks[1].known);
    assert!(!record.networks[0].known && !record.networks[2].joined);
    assert_eq!(desk.control.next_deadline(), None, "joined, the radio is left alone");
}

#[test]
fn the_users_choice_comes_first_and_moves_the_station() {
    let both = [profile(1), profile(2)];
    let mut desk = Desk::new(&both, Want::Network(1));
    let networks = [network(2, -40), network(1, -60)];
    assert_eq!(desk.scanned(&networks), [Command::AskSecret(1)]);
    assert_eq!(desk.secret(1, true), [Command::Join(profile(1))]);
    desk.joined();
    desk.wish(true, &both, Want::Network(2));
    assert_eq!(desk.take(), [Command::Leave, Command::AskSecret(2)]);
    // The same wish again changes nothing.
    assert_eq!(desk.secret(2, true), [Command::Join(profile(2))]);
    desk.joined();
    desk.wish(true, &both, Want::Network(2));
    desk.wish(true, &both, Want::Auto);
    assert_eq!(desk.take(), []);
}

#[test]
fn test_reject_open_network_nobody_chose() {
    let open = Profile { security: Security::Open, ..profile(1) };
    let heard = Network { security: Security::Open, ..network(1, -30) };
    let mut desk = Desk::new(&[open], Want::Auto);
    assert_eq!(desk.scanned(&[heard]), []);
    desk.wish(true, &[open], Want::Network(1));
    assert_eq!(desk.take(), [Command::Join(open)]);
    // The same name with another kind of security is another network.
    let mut desk = Desk::new(&[profile(1)], Want::Network(1));
    assert_eq!(desk.scanned(&[heard]), []);
}

#[test]
fn test_reject_second_try_with_a_wrong_key() {
    let mut desk = Desk::new(&[profile(1)], Want::Network(1));
    assert_eq!(desk.scanned(&[network(1, -40)]), [Command::AskSecret(1)]);
    desk.secret(1, true);
    assert_eq!(desk.outcome(Outcome::Failed(Failure::WrongKey)), []);
    let record = desk.control.record();
    assert_eq!((record.state, record.error), (State::Failed, Failure::WrongKey));
    // Its own scans go on and leave the network alone.
    for _ in 0..3 {
        assert_eq!(desk.wait(), [Command::Scan]);
        assert_eq!(desk.scanned(&[network(1, -40)]), []);
    }
    // The user saves it again (another key: the record changes), and it is worth a try.
    let again = Profile { address: Addr([2, 0, 0, 0, 0, 0x99]), ..profile(1) };
    desk.wish(true, &[again], Want::Network(1));
    assert_eq!(desk.take(), [Command::AskSecret(1)]);
}

#[test]
fn an_old_failure_is_judged_anew_after_every_scan() {
    let mut desk = Desk::new(&[profile(1)], Want::Network(1));
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.outcome(Outcome::Failed(Failure::Timeout));
    assert_eq!(desk.control.record().error, Failure::Timeout);
    desk.wait();
    desk.scanned(&[]);
    let record = desk.control.record();
    assert_eq!((record.state, record.error), (State::Failed, Failure::NotInReach));
    // A network nobody asked for by name is simply not there.
    desk.wish(true, &[profile(1)], Want::Auto);
    desk.scanned(&[]);
    let record = desk.control.record();
    assert_eq!((record.state, record.error), (State::Idle, Failure::None));
}

#[test]
fn after_a_failure_the_next_network_is_tried_and_the_failure_stays_said() {
    let mut desk = Desk::new(&[profile(1), profile(2)], Want::Network(1));
    assert_eq!(desk.scanned(&[network(1, -40), network(2, -60)]), [Command::AskSecret(1)]);
    desk.secret(1, true);
    let next = desk.outcome(Outcome::Failed(Failure::WrongKey));
    assert_eq!(next, [Command::AskSecret(2)]);
    desk.secret(2, true);
    desk.joined();
    let record = desk.control.record();
    assert_eq!((record.state, record.error), (State::Joined, Failure::WrongKey));
}

#[test]
fn scans_of_its_own_come_further_and_further_apart() {
    let mut desk = Desk::new(&[profile(1)], Want::Auto);
    let mut gaps = Vec::new();
    for _ in 0..7 {
        assert_eq!(desk.scanned(&[]), []);
        let before = desk.now;
        assert_eq!(desk.wait(), [Command::Scan]);
        gaps.push((desk.now - before) / SECOND);
    }
    assert_eq!(gaps, [5, 10, 20, 40, 80, 80, 80]);
    // A lost connection is worth a quick look.
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    assert_eq!(desk.outcome(Outcome::Lost { look: false }), [Command::Scan]);
    desk.scanned(&[]);
    let before = desk.now;
    desk.wait();
    assert_eq!(desk.now - before, 5 * SECOND);
}

#[test]
fn a_scan_the_user_asks_for_has_its_limits() {
    let mut desk = Desk::new(&[profile(1)], Want::Auto);
    assert_eq!(desk.control.user_scan(0, &mut desk.out), Err(Busy), "one is running");
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    assert_eq!(desk.control.user_scan(SECOND, &mut desk.out), Ok(()));
    assert_eq!(desk.take(), [Command::Scan]);
    assert_eq!(desk.scanned(&[network(1, -40), network(2, -70)]), [], "it stays joined");
    assert_eq!(desk.control.record().networks.len(), 2);
    assert_eq!(desk.control.user_scan(5 * SECOND, &mut desk.out), Err(Busy));
    assert_eq!(desk.control.user_scan(6 * SECOND, &mut desk.out), Ok(()));
}

#[test]
fn without_a_key_or_an_answer_the_network_is_passed_over() {
    let mut desk = Desk::new(&[profile(1), profile(2)], Want::Auto);
    assert_eq!(desk.scanned(&[network(1, -40), network(2, -60)]), [Command::AskSecret(1)]);
    assert_eq!(desk.secret(2, true), [], "an answer nobody asked for");
    assert_eq!(desk.wait(), [Command::AskSecret(2)], "settingsd did not answer");
    assert_eq!(desk.secret(2, false), []);
    assert_eq!(desk.control.record().state, State::Failed);
}

#[test]
fn off_is_off() {
    let mut desk = Desk::new(&[profile(1)], Want::Auto);
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    desk.wish(false, &[profile(1)], Want::Auto);
    assert_eq!(desk.take(), [Command::RadioOff]);
    assert_eq!(desk.control.next_deadline(), None);
    let record = desk.control.record();
    assert_eq!((record.radio, record.networks.len()), (Radio::Off, 0));
    assert_eq!(desk.outcome(Outcome::Lost { look: true }), []);
    assert_eq!(desk.scanned(&[network(1, -40)]), [], "a scan that ends after the switch");
    assert_eq!(desk.control.user_scan(60 * SECOND, &mut desk.out), Err(Busy));
}

#[test]
fn a_forgotten_network_is_left() {
    let mut desk = Desk::new(&[profile(1)], Want::Auto);
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    desk.wish(true, &[], Want::Auto);
    assert_eq!(desk.take(), [Command::Leave, Command::Scan]);
}

#[test]
fn the_generation_moves_only_with_the_record() {
    let mut desk = Desk::new(&[profile(1)], Want::Auto);
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    let first = desk.control.record().generation;
    assert_eq!(desk.control.record().generation, first);
    desk.control.signal(-52);
    assert_eq!(desk.control.record().generation, first, "two decibels are noise");
    desk.control.signal(-55);
    assert_eq!(desk.control.record().generation, first + 1);
}

proptest! {
    /// Whatever happens: one command at a time to the radio, never an open or refused network, and
    /// always something that will go on. A connection is left only at a wish, or for the network
    /// the user named once a scan heard it.
    #[test]
    fn it_never_gets_stuck(steps in prop::collection::vec((0u8..9, 0u8..4, any::<bool>()), 1..200)) {
        let mut desk = Desk::new(&[profile(1), profile(2)], Want::Auto);
        let mut scanning = true;
        let mut joining = false;
        let mut named = None;
        for (step, id, flag) in steps {
            let mut wished = false;
            let mut found = None;
            match step {
                0 | 1 if scanning => {
                    scanning = false;
                    found = named.filter(|named| [id, 3].contains(named));
                    let networks = heard_at(&[network(id, -40), network(3, -30)], desk.now);
                    desk.control.scanned(networks, desk.now, &mut desk.out);
                }
                7 if desk.control.record().state == State::Joined => {
                    desk.control.outcome(Outcome::Lost { look: flag }, desk.now, &mut desk.out);
                }
                2 | 3 => desk.control.secret(id, flag, desk.now, &mut desk.out),
                4 if joining => {
                    joining = false;
                    let outcome = if flag {
                        Outcome::Joined { band: Band::Two, signal: -40 }
                    } else {
                        Outcome::Failed(Failure::Timeout)
                    };
                    desk.control.outcome(outcome, desk.now, &mut desk.out);
                }
                5 => {
                    wished = true;
                    named = (!flag).then_some(id);
                    desk.wish(true, &[profile(1), profile(id)], named.map_or(Want::Auto, Want::Network));
                }
                6 => drop(desk.control.user_scan(desk.now, &mut desk.out)),
                _ => {
                    if let Some(deadline) = desk.control.next_deadline() {
                        desk.now = deadline;
                        desk.control.tick(deadline, &mut desk.out);
                    }
                }
            }
            let commands = desk.take();
            if !wished && commands.contains(&Command::Leave) {
                let named = found.map(|named| vec![Command::Leave, Command::AskSecret(named)]);
                prop_assert_eq!(Some(&commands), named.as_ref(), "left for nothing");
            }
            for command in commands {
                match command {
                    Command::Scan | Command::Look => scanning = true,
                    Command::Join(profile) => {
                        prop_assert!(profile.security == Security::Passphrase);
                        joining = true;
                    }
                    Command::Leave => joining = false,
                    _ => {}
                }
            }
            let state = desk.control.record().state;
            let waits = desk.control.next_deadline().is_some();
            prop_assert!(scanning || joining || waits || state == State::Joined, "stuck in {:?}", state);
        }
    }
}

#[test]
fn asked_for_again_a_refused_network_gets_another_try() {
    let known = [profile(1), profile(2)];
    let mut desk = Desk::new(&known, Want::Network(1));
    assert_eq!(desk.scanned(&[network(1, -50), network(2, -60)]), [Command::AskSecret(1)]);
    assert_eq!(desk.secret(1, true), [Command::Join(known[0])]);
    // Its key is wrong: the other one stands in.
    assert_eq!(desk.outcome(Outcome::Failed(Failure::WrongKey)), [Command::AskSecret(2)]);
    desk.secret(2, true);
    desk.outcome(Outcome::Joined { band: Band::Two, signal: -60 });
    // The same settings are no new word of the user's; the wish said again is one.
    desk.wish(true, &known, Want::Network(1));
    assert_eq!(desk.take(), []);
    desk.control.again(desk.now, &mut desk.out);
    assert_eq!(desk.take(), [Command::Leave, Command::AskSecret(1)]);
    // Said while it is being joined, or once it is: nothing to do.
    desk.control.again(desk.now, &mut desk.out);
    desk.secret(1, true);
    desk.outcome(Outcome::Joined { band: Band::Five, signal: -50 });
    desk.control.again(desk.now, &mut desk.out);
    assert_eq!(desk.take(), []);
}

// ---- the way back (RFC-0136, "The look") ------------------------------------------------------

#[test]
fn after_a_loss_a_look_then_everything_then_both_by_their_own_clocks() {
    let mut desk = Desk::lost(true);
    let lost = desk.now;
    // The look heard nothing: the network's row still stands in the table, from before the loss.
    assert_eq!(desk.scanned_with_old(&[network(1, -40)]), [Command::Scan]);
    assert_eq!(desk.scanned_with_old(&[network(1, -40)]), []);
    assert_eq!(desk.control.record().networks.len(), 1, "a look takes no network off the list");
    assert_eq!(desk.control.next_deadline(), Some(lost + 3 * SECOND), "the next look");
    assert_eq!(desk.wait(), [Command::Look]);
    assert_eq!(desk.control.record().state, State::Idle, "a look does not move the record");
    assert_eq!(desk.scanned_with_old(&[network(1, -40)]), []);
    assert_eq!(desk.control.next_deadline(), Some(lost + 5 * SECOND), "the scan of everything");
    assert_eq!(desk.wait(), [Command::Scan]);
    // It is back: the look that hears it joins it.
    assert_eq!(desk.scanned_with_old(&[network(1, -40)]), []);
    assert_eq!(desk.wait(), [Command::Look]);
    assert_eq!(desk.scanned(&[network(1, -45)]), [Command::AskSecret(1)]);
    assert_eq!(desk.secret(1, true), [Command::Join(profile(1))]);
    desk.joined();
    assert_eq!(desk.control.next_deadline(), None, "joined: no look, no scan");
}

#[test]
fn test_reject_join_of_a_row_not_heard_in_this_look() {
    let mut desk = Desk::lost(true);
    // Network 1 as it was heard a moment before the loss, network 2 in an older scan.
    let stale = [Network { heard: desk.now - 1, ..network(1, -40) }, network(2, -50)];
    assert_eq!(desk.scanned_with_old(&stale), [Command::Scan], "the look joins neither");
    assert_eq!(desk.scanned_with_old(&stale), [], "the scan joins neither");
    assert_eq!(desk.control.awaits(), None, "no key is asked for");
    assert_eq!(desk.wait(), [Command::Look]);
    // Heard at the very instant this look began: that is in it.
    let fresh = [Network { heard: desk.now, ..network(1, -40) }, network(2, -50)];
    assert_eq!(desk.scanned_with_old(&fresh), [Command::AskSecret(1)]);
}

#[test]
fn looks_end_ten_minutes_after_the_loss() {
    let mut desk = Desk::lost(true);
    let lost = desk.now;
    assert_eq!(desk.scanned(&[]), [Command::Scan]);
    desk.scanned(&[]);
    let (mut looks, mut last, mut over) = (1, lost, Vec::new());
    while desk.now < lost + 3_600 * SECOND {
        if desk.wait() == [Command::Look] {
            looks += 1;
            last = desk.now;
        }
        desk.scanned(&[]);
        if desk.control.looks_over() {
            over.push(desk.now);
        }
    }
    assert!(
        last <= lost + 600 * SECOND && last > lost + 590 * SECOND,
        "{}",
        (last - lost) / SECOND
    );
    assert!(looks <= 201, "at most one look in three seconds: {looks}");
    assert_eq!(over, [last], "said once, when the last look ended");
    // From then on only the scan of everything, at its longest gap.
    let before = desk.now;
    assert_eq!(desk.wait(), [Command::Scan]);
    assert_eq!(desk.now - before, 80 * SECOND);
}

#[test]
fn a_look_does_not_move_the_scan_gap() {
    let scans = |look: bool| {
        let mut desk = Desk::lost(look);
        let lost = desk.now;
        let mut at = Vec::new();
        // The first look or scan ends; with a look, the scan of everything follows at once.
        let mut commands = desk.scanned(&[]);
        while at.len() < 6 {
            if commands.is_empty() {
                commands = desk.wait();
            }
            if commands == [Command::Scan] && desk.now > lost {
                at.push((desk.now - lost) / SECOND);
            }
            commands = desk.scanned(&[]);
        }
        at
    };
    assert_eq!(scans(false), [5, 15, 35, 75, 155, 235]);
    assert_eq!(scans(true), scans(false), "with looks every three seconds in between");
}

#[test]
fn a_loss_with_no_remembered_channel_skips_the_look() {
    let mut desk = Desk::lost(false);
    assert_eq!(desk.scanned(&[]), []);
    let before = desk.now;
    assert_eq!(desk.wait(), [Command::Scan], "no look in between");
    assert_eq!(desk.now - before, 5 * SECOND);
}

#[test]
fn a_look_gives_way_to_the_user() {
    // A scan the user asks for takes the place of the look that runs.
    let mut desk = Desk::lost(true);
    assert_eq!(desk.control.user_scan(desk.now, &mut desk.out), Ok(()));
    assert_eq!(desk.take(), [Command::Scan]);
    assert_eq!(desk.control.record().state, State::Scanning);
    // Another wish ends the looks; the network heard is joined without one.
    let mut desk = Desk::lost(true);
    desk.wish(true, &[profile(1), profile(2)], Want::Network(2));
    assert_eq!(desk.take(), [Command::Scan]);
    assert_eq!(desk.scanned(&[network(2, -50)]), [Command::AskSecret(2)]);
    // The lost network forgotten: nothing is looked for.
    let mut desk = Desk::lost(true);
    desk.wish(true, &[profile(2)], Want::Auto);
    assert_eq!(desk.take(), [Command::Scan]);
    desk.scanned(&[]);
    let before = desk.now;
    assert_eq!(desk.wait(), [Command::Scan]);
    assert_eq!(desk.now - before, 10 * SECOND, "no look in three seconds");
    // Off: nothing at all.
    let mut desk = Desk::lost(true);
    desk.wish(false, &[profile(1)], Want::Auto);
    assert_eq!(desk.take(), [Command::RadioOff]);
    assert_eq!(desk.control.next_deadline(), None);
    assert!(!desk.control.looks_over(), "ended by the user, not by time");
}

#[test]
fn a_scan_that_ends_after_the_radio_went_off_shows_nothing() {
    let mut desk = Desk::new(&[], Want::Auto);
    desk.wish(false, &[], Want::Auto);
    assert_eq!(desk.take(), [Command::RadioOff]);
    assert_eq!(desk.scanned(&[network(1, -50)]), []);
    assert!(desk.control.record().networks.is_empty());
}
