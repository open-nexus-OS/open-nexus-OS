// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The page's claim: only after every host behind it was reset and read back.

use sdhostd::page::{claimed, NotClaimed};
use storage_sdhci::{Error, Stage};
use storage_sdhci_model::{k1, machine, ModelBus, Shared, SimPlatform};

/// The host control register: bus width, speed and the kind of DMA, set by a driver at work.
const HOST_CTRL: usize = 0x28;

fn two() -> (Shared, Shared) {
    let (a, b) = (machine(k1()), machine(k1()));
    for m in [&a, &b] {
        // The driver before this one died with its DMA set up.
        m.borrow_mut().write(HOST_CTRL, 0x1E);
    }
    (a, b)
}

fn buses(a: &Shared, b: &Shared) -> [ModelBus; 2] {
    [ModelBus(a.clone()), ModelBus(b.clone())]
}

#[test]
fn both_resets_are_read_back_before_the_claim() {
    let (a, b) = two();
    let mut platform = SimPlatform { m: a.clone(), irq: false };
    let seen = claimed(buses(&a, &b), &mut platform, |_| {
        // At the claim nothing of the driver before is left in either host.
        Some([&a, &b].map(|m| m.borrow_mut().read(HOST_CTRL)))
    });
    assert_eq!(seen, Ok([0, 0]));
}

#[test]
fn test_reject_the_claim_when_one_host_does_not_come_to_rest() {
    for stuck in 0..2 {
        let (a, b) = two();
        [&a, &b][stuck].borrow_mut().faults.reset_never_clears = true;
        let mut platform = SimPlatform { m: [&a, &b][stuck].clone(), irq: false };
        let mut asked = false;
        let end = claimed(buses(&a, &b), &mut platform, |_| {
            asked = true;
            Some(())
        });
        let error = Error::Timeout(Stage::Reset);
        assert_eq!(end, Err(NotClaimed::Reset { host: stuck, error }));
        assert!(!asked, "the kernel was asked with a host still at work");
    }
}

#[test]
fn test_reject_a_page_without_a_host_and_a_refused_claim() {
    let (a, b) = two();
    let mut platform = SimPlatform { m: a.clone(), irq: false };
    let none: [ModelBus; 0] = [];
    assert_eq!(claimed(none, &mut platform, |_| Some(())), Err(NotClaimed::NoHost));
    let end = claimed::<_, _, ()>(buses(&a, &b), &mut platform, |_| None);
    assert_eq!(end, Err(NotClaimed::Refused));
}
