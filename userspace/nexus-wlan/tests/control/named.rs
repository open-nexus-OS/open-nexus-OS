// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A network the user names while another is joined, or none: looked for before anything is given
//! up, said when it is not in reach.

use super::*;

/// Joined to network 1, and only that one was heard.
fn at_home() -> Desk {
    let mut desk = Desk::new(&[profile(1), profile(2)], Want::Auto);
    desk.scanned(&[network(1, -40)]);
    desk.secret(1, true);
    desk.joined();
    desk.now += 60 * SECOND;
    desk
}

/// A phone's hotspot that was just switched on: nobody heard it yet when the user taps it. Leaving
/// at once would only lead back to the network at home (seen on the board, 2026-12-29).
#[test]
fn a_named_network_nobody_heard_is_looked_for_before_the_connection_goes() {
    let both = [profile(1), profile(2)];
    for again in [false, true] {
        let mut desk = at_home();
        desk.wish(true, &both, Want::Network(2));
        if again {
            // The driver says both of one tap; it is one scan.
            desk.control.again(desk.now, &mut desk.out);
        }
        assert_eq!(desk.take(), [Command::Scan]);
        assert_eq!(desk.control.record().state, State::Joined, "the connection stays");
        desk.now += 4 * SECOND;
        let found = [network(1, -40), network(2, -70)];
        assert_eq!(desk.scanned(&found), [Command::Leave, Command::AskSecret(2)]);
        assert_eq!(desk.secret(2, true), [Command::Join(both[1])]);
        desk.joined();
        assert_eq!(desk.control.record().error, Failure::None);
    }
}

#[test]
fn a_named_network_out_of_reach_is_said_and_the_connection_stays() {
    let both = [profile(1), profile(2)];
    let mut desk = at_home();
    desk.wish(true, &both, Want::Network(2));
    assert_eq!(desk.take(), [Command::Scan]);
    desk.now += 4 * SECOND;
    assert_eq!(desk.scanned(&[network(1, -40)]), []);
    let record = desk.control.record().clone();
    assert_eq!((record.state, record.error), (State::Joined, Failure::NotInReach));
    assert_eq!(record.joined, Some(0));

    // Named again it is looked for again, and what was said before is taken back meanwhile.
    desk.now += 10 * SECOND;
    desk.control.again(desk.now, &mut desk.out);
    assert_eq!(desk.take(), [Command::Scan]);
    assert_eq!(desk.control.record().error, Failure::None);
    desk.now += 4 * SECOND;
    let old = [heard_at(&[network(1, -40)], desk.now), vec![network(2, -70)]].concat();
    assert_eq!(desk.scanned_with_old(&old), [], "heard long ago is not heard");

    // A scan for the list is no word about the network: it was named once, and the user stayed.
    desk.now += 10 * SECOND;
    desk.control.user_scan(desk.now, &mut desk.out).unwrap();
    assert_eq!(desk.take(), [Command::Scan]);
    assert_eq!(desk.scanned(&[network(1, -40), network(2, -70)]), []);
}

/// The scan that runs already says it; a changed mind takes the search back.
#[test]
fn a_network_named_during_a_scan_waits_for_its_end() {
    let both = [profile(1), profile(2)];
    for back in [false, true] {
        let mut desk = at_home();
        desk.control.user_scan(desk.now, &mut desk.out).unwrap();
        assert_eq!(desk.take(), [Command::Scan]);
        desk.now += SECOND;
        desk.wish(true, &both, Want::Network(2));
        if back {
            desk.wish(true, &both, Want::Network(1));
        }
        assert_eq!(desk.take(), []);
        desk.now += SECOND;
        let went = desk.scanned(&[network(1, -40), network(2, -70)]);
        let to_it = [Command::Leave, Command::AskSecret(2)];
        assert_eq!(went, if back { &[][..] } else { &to_it[..] });
    }
}

/// With nothing joined the scan comes first too; what is there otherwise is joined after it.
#[test]
fn without_a_connection_the_named_network_is_looked_for_before_another_is_joined() {
    let manual = Profile { auto: false, ..profile(1) };
    let known = [manual, profile(2), profile(3)];
    let mut desk = Desk::new(&known, Want::Auto);
    assert_eq!(desk.scanned(&[network(1, -40)]), []);
    desk.now += SECOND;
    desk.wish(true, &known, Want::Network(2));
    assert_eq!(desk.take(), [Command::Scan]);
    desk.now += 4 * SECOND;
    assert_eq!(desk.scanned(&[network(1, -40), network(3, -50)]), [Command::AskSecret(3)]);
    desk.secret(3, true);
    desk.joined();
    assert_eq!(desk.control.record().error, Failure::NotInReach);
}
