// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One MDIO transaction: started once, polled on the deadline, bounded.

use emacd::mdio::{Mdio, Op, Poll, MAX_POLLS};
use emacd::regs::{MDIO_CONTROL, MDIO_DATA};

use super::model::{Model, ModelPhy, BOARD_PHY_ID};

fn finish(mdio: &mut Mdio, model: &Model) -> (Poll, u32) {
    let mut polls = 0;
    loop {
        polls += 1;
        match mdio.poll(model) {
            Poll::Busy => continue,
            done => return (done, polls),
        }
    }
}

#[test]
fn a_read_returns_the_register_after_the_busy_bit_clears() {
    let model = Model::new(ModelPhy::board(1));
    let mut mdio = Mdio::new();
    assert!(mdio.start(&model, Op::Read { phy: 1, reg: 2 }));
    assert!(mdio.busy());
    let (done, polls) = finish(&mut mdio, &model);
    assert_eq!(done, Poll::Done(Some((BOARD_PHY_ID >> 16) as u16)));
    assert_eq!(polls, 2, "the model's latency: two busy reads");
    assert!(!mdio.busy());
}

#[test]
fn a_write_lands_in_the_phy_and_a_second_start_waits_for_the_first() {
    let model = Model::new(ModelPhy::board(1));
    let mut mdio = Mdio::new();
    assert!(mdio.start(&model, Op::Write { phy: 1, reg: 4, value: 0x05e1 }));
    assert!(!mdio.start(&model, Op::Read { phy: 1, reg: 4 }), "never overwrites one in flight");
    assert_eq!(finish(&mut mdio, &model).0, Poll::Done(None));
    assert_eq!(model.phy.borrow().regs[4], 0x05e1);
    assert_eq!(model.word(MDIO_DATA), 0x05e1);
}

/// A controller that never clears its busy bit ends the transaction after `MAX_POLLS` polls —
/// 10 ms on the deadline — and the machine is free for the next one.
#[test]
fn test_reject_mdio_busy_forever_times_out_bounded() {
    let mut phy = ModelPhy::board(1);
    phy.latency = u32::MAX;
    let model = Model::new(phy);
    let mut mdio = Mdio::new();
    mdio.start(&model, Op::Read { phy: 1, reg: 1 });
    let (done, polls) = finish(&mut mdio, &model);
    assert_eq!((done, polls), (Poll::TimedOut, MAX_POLLS));
    assert!(!mdio.busy());
    assert_ne!(model.word(MDIO_CONTROL), 0);
}
