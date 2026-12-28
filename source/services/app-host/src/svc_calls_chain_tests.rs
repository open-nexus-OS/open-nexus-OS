// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a call of several legs in the table of an app's service calls (`svc_calls.rs`,
//! RFC-0138): the next leg goes out after the reply to the one before, to its own service and
//! in that service's line; a reply is taken only from the service the leg went to; a service
//! that dies between the legs ends the chain; a chain whose plan was cancelled gets no further
//! leg and is dropped with what it held.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file (host)

use crate::svc_calls::{Calls, Chain, Ended, Leg, Sent, Step};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use zeroize::Zeroizing;

const VAULT: (u32, u64) = (21, 0x7A01);
const SESSION: (u32, u64) = (12, 0x5E55);

fn leg(to: (u32, u64), req: &[u8]) -> Leg {
    Leg { slot: to.0, sid: to.1, req: Zeroizing::new(req.to_vec()) }
}

/// Prove to the vault, then log in at the session service with what the proof gave.
struct Login {
    proved: bool,
    /// What the chain saw, in order: `Some(reply)` or `None` for a gone service.
    seen: Rc<RefCell<Vec<Option<Vec<u8>>>>>,
    dropped: Rc<Cell<bool>>,
    result: Option<bool>,
}

impl Chain for Login {
    fn step(&mut self, reply: Option<&[u8]>) -> Step {
        self.seen.borrow_mut().push(reply.map(<[u8]>::to_vec));
        match (self.proved, reply) {
            (false, Some([b'g', grant @ ..])) => {
                self.proved = true;
                Step::Leg(leg(SESSION, grant))
            }
            (true, Some(_)) => {
                self.result = Some(true);
                Step::Done
            }
            _ => {
                self.result = Some(false);
                Step::Done
            }
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

type Seen = Rc<RefCell<Vec<Option<Vec<u8>>>>>;

fn login(calls: &mut Calls<&'static str>, ticket: u64) -> (Seen, Rc<Cell<bool>>) {
    let seen = Seen::default();
    let dropped = Rc::new(Cell::new(false));
    let chain = Login { proved: false, seen: seen.clone(), dropped: dropped.clone(), result: None };
    calls.ask_chain(ticket, leg(VAULT, b"prove"), Box::new(chain));
    (seen, dropped)
}

/// One pump: what went out as `(slot, request)`, and the plain calls that ended.
fn pump(
    calls: &mut Calls<&'static str>,
    mut outcome: impl FnMut(u32) -> Sent,
) -> (Vec<(u32, Vec<u8>)>, Vec<Ended<&'static str>>) {
    let mut sent = Vec::new();
    let mut ended = Vec::new();
    calls.pump(
        |slot, req| {
            let how = outcome(slot);
            if how == Sent::Out {
                sent.push((slot, req.to_vec()));
            }
            how
        },
        &mut ended,
    );
    (sent, ended)
}

fn result(over: Vec<(u64, Box<dyn Chain>)>) -> Vec<(u64, Option<bool>)> {
    over.into_iter()
        .map(|(ticket, chain)| {
            let chain = chain.into_any().downcast::<Login>().expect("the chain that was asked");
            (ticket, chain.result)
        })
        .collect()
}

#[test]
fn the_second_leg_goes_out_after_the_reply_to_the_first() {
    let mut calls = Calls::new();
    let (seen, _) = login(&mut calls, 5);
    assert!(calls.owed(), "the loop sends before it sleeps");
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert_eq!(sent, [(VAULT.0, b"prove".to_vec())], "the first leg alone");
    assert!(!calls.idle());
    assert!(calls.chain_answer(VAULT.1, b"gGRANT", |_| true));
    assert!(calls.chains_over().is_empty(), "the plan does not resume between the legs");
    assert!(calls.owed(), "the next leg is new to the loop");
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert_eq!(sent, [(SESSION.0, b"GRANT".to_vec())], "the next leg, to the next service");
    assert!(calls.chain_answer(SESSION.1, b"ok", |_| true));
    assert_eq!(result(calls.chains_over()), [(5, Some(true))]);
    assert!(calls.idle());
    assert_eq!(seen.borrow().len(), 2);
}

#[test]
fn a_leg_stands_in_its_services_line_behind_a_call_in_flight() {
    let mut calls = Calls::new();
    calls.ask(SESSION.0, SESSION.1, vec![1], "users");
    let _ = login(&mut calls, 5);
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert_eq!(sent.len(), 2, "the call and the first leg: two services");
    assert!(calls.chain_answer(VAULT.1, b"gG", |_| true));
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert!(sent.is_empty(), "one call in flight per service: the leg waits for `users`");
    assert_eq!(calls.answer(SESSION.1, &[]).map(|e| e.finish), Some("users"));
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert_eq!(sent, [(SESSION.0, b"G".to_vec())]);
}

#[test]
fn test_reject_leg_reply_from_a_service_not_asked() {
    let mut calls = Calls::new();
    let (seen, _) = login(&mut calls, 5);
    let _ = pump(&mut calls, |_| Sent::Out);
    assert!(!calls.chain_answer(SESSION.1, b"gFORGED", |_| true), "the second leg's service");
    assert!(!calls.chain_answer(0, b"gFORGED", |_| true), "no identity");
    assert!(calls.answer(VAULT.1, b"gFORGED").is_none(), "a leg is no plain call");
    assert!(seen.borrow().is_empty(), "the chain saw none of them");
    assert!(calls.chain_answer(VAULT.1, b"gG", |_| true));
    let _ = pump(&mut calls, |_| Sent::Out);
    assert!(!calls.chain_answer(VAULT.1, b"late", |_| true), "the first leg's service again");
    assert!(calls.chain_answer(SESSION.1, b"ok", |_| true));
}

#[test]
fn a_service_that_dies_between_the_legs_ends_the_chain() {
    let mut calls = Calls::new();
    let (seen, _) = login(&mut calls, 5);
    let _ = pump(&mut calls, |_| Sent::Out);
    assert!(calls.chain_answer(VAULT.1, b"gG", |_| true));
    let (sent, ended) = pump(&mut calls, |_| Sent::Gone);
    assert!(sent.is_empty() && ended.is_empty());
    assert_eq!(result(calls.chains_over()), [(5, Some(false))]);
    assert_eq!(seen.borrow().last(), Some(&None), "the chain heard that nobody answers");
    assert!(calls.idle() && !calls.owed());
}

#[test]
fn a_first_leg_nobody_receives_ends_the_chain_at_once() {
    let mut calls = Calls::new();
    let _ = login(&mut calls, 5);
    let _ = pump(&mut calls, |_| Sent::Gone);
    assert_eq!(result(calls.chains_over()), [(5, Some(false))]);
}

#[test]
fn a_full_queue_keeps_the_leg_for_the_next_pass() {
    let mut calls = Calls::new();
    let _ = login(&mut calls, 5);
    let (sent, _) = pump(&mut calls, |_| Sent::Full);
    assert!(sent.is_empty() && calls.idle());
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert_eq!(sent, [(VAULT.0, b"prove".to_vec())]);
}

#[test]
fn a_chain_cancelled_between_the_legs_sends_no_further_leg_and_is_dropped() {
    let mut calls = Calls::new();
    let (seen, dropped) = login(&mut calls, 5);
    let _ = pump(&mut calls, |_| Sent::Out);
    // A newer trigger of the same event cancelled the plan that waited on ticket 5.
    assert!(calls.chain_answer(VAULT.1, b"gG", |ticket| ticket != 5), "the reply is its own");
    assert!(dropped.get(), "what the chain held is gone with it");
    assert!(seen.borrow().is_empty(), "the grant was never handed to it");
    let (sent, _) = pump(&mut calls, |_| Sent::Out);
    assert!(sent.is_empty(), "no leg to the session service");
    assert!(calls.chains_over().is_empty() && calls.idle());
}

#[test]
fn a_chain_in_flight_at_the_windows_close_is_dropped() {
    use crate::svc_calls::CloseReply;
    let mut calls = Calls::new();
    let (_, dropped) = login(&mut calls, 5);
    let _ = pump(&mut calls, |_| Sent::Out);
    assert_eq!(calls.close_reply(VAULT.1, SESSION.1), CloseReply::Flight);
    assert!(dropped.get());
}
