// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The link machine against the model PHY: negotiation, the backoff while down, silence on an
//! up link, a pulled cable, a PHY that stops answering.

use emacd::mdio::{Mdio, Poll};
use emacd::phy::{self, Event, Next, Phy, BACKOFF_MAX_NS, BACKOFF_MIN_NS};
use emacd::regs::Speed;

use super::model::{Model, ModelPhy, BOARD_PHY_ID};

/// Run the machine from `outcome` until it asks to wait or goes quiet, completing each MDIO
/// operation against the model. Returns the edges seen, the last `Next` and the operations run.
fn run(phy: &mut Phy, model: &Model, mut outcome: phy::Outcome) -> (Vec<Event>, Next, usize) {
    let mut events = Vec::new();
    let mut ops = 0;
    let mut mdio = Mdio::new();
    loop {
        events.extend(outcome.event);
        match outcome.next {
            Next::Mdio(op) => {
                ops += 1;
                assert!(mdio.start(model, op));
                let result = loop {
                    match mdio.poll(model) {
                        Poll::Busy => continue,
                        done => break done,
                    }
                };
                outcome = phy.on_mdio(result);
            }
            other => return (events, other, ops),
        }
    }
}

/// Bring the link up: id, advertise, restart, then status reads on the backoff until the model
/// completes negotiation; the edge carries 1000 full (the partner's GBSR) and the machine goes
/// quiet — no read of an up link.
fn bring_up(phy: &mut Phy, model: &Model) -> Vec<Event> {
    let first = phy.begin();
    let (mut events, mut next, _) = run(phy, model, first);
    let mut waits = 0;
    while let Next::Wait { .. } = next {
        waits += 1;
        assert!(waits < 32, "negotiation never finished");
        let outcome = phy.on_wait();
        let (more, n, _) = run(phy, model, outcome);
        events.extend(more);
        next = n;
    }
    assert_eq!(next, Next::Quiet);
    events
}

#[test]
fn negotiation_brings_the_link_up_at_the_best_common_mode() {
    let model = Model::new(ModelPhy::board(1));
    let mut phy = Phy::new(1);
    let events = bring_up(&mut phy, &model);
    assert_eq!(events, vec![Event::Up { speed: Speed::Mbit1000, full_duplex: true }]);
    assert_eq!(phy.id(), BOARD_PHY_ID);
    assert!(phy.is_up());
    let regs = model.phy.borrow().regs;
    assert_eq!(regs[phy::GBCR as usize], phy::GBCR_ADVERTISE);
    assert_eq!(regs[phy::ANAR as usize], phy::ANAR_ADVERTISE);
}

/// While down the status is read with a doubling backoff that stops at its cap.
#[test]
fn a_down_link_is_read_on_a_doubling_backoff_up_to_the_cap() {
    let mut model_phy = ModelPhy::board(1);
    model_phy.negotiate_reads = u32::MAX;
    let model = Model::new(model_phy);
    let mut phy = Phy::new(1);
    let first = phy.begin();
    let (_, mut next, _) = run(&mut phy, &model, first);
    let mut seen = Vec::new();
    for _ in 0..6 {
        let Next::Wait { ns } = next else { panic!("{next:?}") };
        seen.push(ns);
        let outcome = phy.on_wait();
        next = run(&mut phy, &model, outcome).1;
    }
    assert_eq!(seen[0], BACKOFF_MIN_NS);
    assert!(seen.windows(2).all(|w| w[1] == (w[0] * 2).min(BACKOFF_MAX_NS)), "{seen:?}");
    assert_eq!(*seen.last().unwrap(), BACKOFF_MAX_NS);
}

/// Silence on an up link with the cable in: one status read, still up, quiet again. A pulled
/// cable: the read finds no link — one `Down` edge, then the backoff; re-plugged: `Up` again.
#[test]
fn silence_reads_the_status_once_and_a_pulled_cable_is_one_down_edge() {
    let model = Model::new(ModelPhy::board(1));
    let mut phy = Phy::new(1);
    bring_up(&mut phy, &model);
    let outcome = phy.on_silence();
    let (events, next, ops) = run(&mut phy, &model, outcome);
    assert_eq!((events.len(), next, ops), (0, Next::Quiet, 1));
    model.phy.borrow_mut().cable = false;
    let outcome = phy.on_silence();
    let (events, next, _) = run(&mut phy, &model, outcome);
    assert_eq!(events, vec![Event::Down]);
    assert_eq!(next, Next::Wait { ns: BACKOFF_MIN_NS });
    model.phy.borrow_mut().cable = true;
    let outcome = phy.on_wait();
    let (events, next, _) = run(&mut phy, &model, outcome);
    assert_eq!(events, vec![Event::Up { speed: Speed::Mbit1000, full_duplex: true }]);
    assert_eq!(next, Next::Quiet);
}

/// A PHY that reads all ones: ONE `Gone` edge however often it is probed, the probe repeated on
/// the capped backoff, the link never up; when it answers again it negotiates as new.
#[test]
fn test_reject_phy_gone() {
    let mut model_phy = ModelPhy::board(1);
    model_phy.gone = true;
    let model = Model::new(model_phy);
    let mut phy = Phy::new(1);
    let first = phy.begin();
    let (mut events, mut next, _) = run(&mut phy, &model, first);
    for _ in 0..8 {
        assert!(matches!(next, Next::Wait { ns } if ns <= BACKOFF_MAX_NS), "{next:?}");
        let outcome = phy.on_wait();
        let (more, n, ops) = run(&mut phy, &model, outcome);
        assert_eq!(ops, 1, "one probe per backoff");
        events.extend(more);
        next = n;
    }
    assert_eq!(events, vec![Event::Gone { read: Some(0xffff) }]);
    assert!(!phy.is_up());
    model.phy.borrow_mut().gone = false;
    let mut waits = 0;
    while let Next::Wait { .. } = next {
        waits += 1;
        assert!(waits < 32);
        let outcome = phy.on_wait();
        let (more, n, _) = run(&mut phy, &model, outcome);
        events.extend(more);
        next = n;
    }
    assert_eq!(events.last(), Some(&Event::Up { speed: Speed::Mbit1000, full_duplex: true }));
}

/// The wrong MDIO address floats high: the same as a gone PHY, never a link.
#[test]
fn test_reject_phy_at_an_address_nobody_answers() {
    let model = Model::new(ModelPhy::board(1));
    let mut phy = Phy::new(7);
    let first = phy.begin();
    let (events, next, _) = run(&mut phy, &model, first);
    assert_eq!(events, vec![Event::Gone { read: Some(0xffff) }]);
    assert!(matches!(next, Next::Wait { .. }));
}

#[test]
fn the_resolution_takes_the_best_mode_both_ends_advertise() {
    use emacd::phy::resolve;
    assert_eq!(resolve(1 << 11, 0), Some((Speed::Mbit1000, true)));
    assert_eq!(resolve(0, 0x01e1), Some((Speed::Mbit100, true)));
    assert_eq!(resolve(0, 0x00a1), Some((Speed::Mbit100, false)));
    assert_eq!(resolve(0, 0x0061), Some((Speed::Mbit10, true)));
    assert_eq!(resolve(0, 0x0021), Some((Speed::Mbit10, false)));
    assert_eq!(resolve(0, 0x0001), None, "no common mode: not up");
}
