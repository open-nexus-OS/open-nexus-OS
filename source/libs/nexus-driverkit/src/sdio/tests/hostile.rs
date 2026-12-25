// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A client that keeps to nothing: it never takes its completions back, or it writes
//! whatever it likes into its ring. The host answers or ends the object; it never leaves the
//! function's window and the data area, and it never spins.

use alloc::vec;

use nexus_abi::SharedMem;

use super::{rd32, Raw};
use crate::sdio::host::Next;
use crate::sdio::ops::{self, Kind, Op, Status, OP_BYTES};
use crate::sdio::{layout, SLOTS};

/// Runs the host's loop until it sleeps; `false` = the object ended.
fn settle(raw: &mut Raw) -> bool {
    loop {
        match raw.host.pass(&mut raw.card).map(|pass| pass.next) {
            Ok(Next::Sleep) => return true,
            Ok(Next::Again) => {}
            Ok(Next::At(ns)) => raw.card.ns = ns,
            Err(_) => return false,
        }
    }
}

/// Completions never taken: the object ends, the host neither spins nor writes over them.
#[test]
fn test_reject_more_operations_out_than_the_ring_holds() {
    let mut raw = Raw::new();
    let one = Op { flags: ops::END, ..rd32() }.encode();
    let mut rounds = 0;
    loop {
        let n = raw.req.free().unwrap().min(100) as usize;
        raw.put(&vec![one; n]);
        if !settle(&mut raw) {
            break;
        }
        rounds += 1;
        assert!(rounds < 20);
    }
    assert_eq!(raw.card.did.len() as u32, SLOTS);
    assert!(!settle(&mut raw), "the object stays void");
}

/// The operations that wait for the interrupt count too: their completions have a place kept.
#[test]
fn test_reject_operations_that_would_take_the_held_ones_place() {
    let mut raw = Raw::new();
    let held = [
        Op { a: 2, ..Op::new(Kind::OnIrq) }.encode(),
        rd32().encode(),
        Op { flags: ops::END, ..rd32() }.encode(),
    ];
    raw.put(&held);
    assert!(settle(&mut raw));
    // One answered, two owed: that leaves 253.
    let one = Op { flags: ops::END, ..rd32() }.encode();
    for n in [200, 53] {
        raw.put(&vec![one; n]);
        assert!(settle(&mut raw));
    }
    raw.host.on_card_irq();
    assert!(settle(&mut raw));
    let done = raw.take();
    assert_eq!(done.len() as u32, SLOTS);
    assert_eq!(done.iter().filter(|d| d.from_irq()).count(), 2);
    assert!(done.iter().all(|d| d.status == Status::Ok));
}

/// Every byte pattern a client can put in a slot is answered, and nothing outside the function's
/// window and the data area is touched.
#[test]
fn test_reject_whatever_a_client_writes() {
    let mut raw = Raw::new();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..20_000u32 {
        let mut slot = [0u8; OP_BYTES];
        for chunk in slot.chunks_mut(8) {
            // Small numbers now and then, or nothing would ever pass the first check.
            let word = if next() % 3 == 0 { next() } else { next() & 0x0000_0207_0001_0F0F };
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        slot[0] = (next() % 12) as u8;
        slot[1] &= 1;
        slot[2..4].copy_from_slice(&((next() % 16) as u16).to_le_bytes());
        slot[28..].fill(0);
        raw.put(&[slot]);
        raw.card.line = round % 5 == 0;
        if raw.card.line && raw.card.irq_on {
            raw.host.on_card_irq();
        }
        assert!(settle(&mut raw));
        raw.take();
        raw.card.did.clear();
    }
    assert_eq!(raw.mem.refused(), 0);
    let stats = raw.host.stats();
    assert!(stats.refused > 1000 && stats.ops - stats.refused > 1000, "{stats:?}");
}

/// The producer's index moved beyond what the client may have written.
#[test]
fn test_reject_an_index_that_runs_ahead() {
    let mut raw = Raw::new();
    let [req, ..] = layout(super::DATA).unwrap();
    raw.mem.store32(req + 64, SLOTS + 1);
    assert!(!settle(&mut raw));
    assert_eq!(raw.card.did, []);
}
