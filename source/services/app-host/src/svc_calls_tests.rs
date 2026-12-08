// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the order of an app's service calls sent without waiting (`svc_calls.rs`,
//! TASK-0367 P5) — one call in flight per service, a reply accepted only from the service a
//! call is out to, backpressure kept, a gone service ending its call.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file (host)

use crate::svc_calls::{Calls, Ended, Sent};

const FILES: (u32, u64) = (16, 0xF11E);
const SETTINGS: (u32, u64) = (14, 0x5E77);

fn sends(calls: &mut Calls<&'static str>, outcome: Sent) -> (Vec<u32>, Vec<Ended<&'static str>>) {
    let mut sent = Vec::new();
    let mut ended = Vec::new();
    calls.pump(
        |slot, _| {
            sent.push(slot);
            outcome
        },
        &mut ended,
    );
    (sent, ended)
}

#[test]
fn one_call_in_flight_per_service_the_next_goes_when_the_reply_came() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    calls.ask(FILES.0, FILES.1, vec![2], "load");
    calls.ask(SETTINGS.0, SETTINGS.1, vec![3], "get");
    let (sent, ended) = sends(&mut calls, Sent::Out);
    assert_eq!(sent, [FILES.0, SETTINGS.0], "the second files call waits for the first's reply");
    assert!(ended.is_empty());
    let first = calls.answer(FILES.1, &[9]).expect("the files call in flight");
    assert_eq!((first.finish, first.reply), ("list", Some(vec![9])));
    let (sent, _) = sends(&mut calls, Sent::Out);
    assert_eq!(sent, [FILES.0], "now the second goes out");
    assert_eq!(calls.answer(FILES.1, &[]).map(|e| e.finish), Some("load"));
    assert_eq!(calls.answer(SETTINGS.1, &[]).map(|e| e.finish), Some("get"));
    let (sent, _) = sends(&mut calls, Sent::Out);
    assert!(sent.is_empty(), "nothing is left");
}

#[test]
fn test_reject_effect_reply_from_a_service_not_asked() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    assert!(calls.answer(FILES.1, &[]).is_none(), "nothing is in flight before the pump");
    let _ = sends(&mut calls, Sent::Out);
    assert!(calls.answer(SETTINGS.1, &[7]).is_none(), "a service nobody asked");
    assert!(calls.answer(0, &[7]).is_none(), "no identity");
    assert!(calls.answer(FILES.1, &[7]).is_some(), "the asked service still ends its call");
    assert!(calls.answer(FILES.1, &[7]).is_none(), "a second reply ends nothing");
}

#[test]
fn a_full_queue_keeps_the_call_first_in_its_line() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    calls.ask(FILES.0, FILES.1, vec![2], "load");
    assert!(calls.owed(), "asked: the loop sends before it sleeps");
    let (sent, ended) = sends(&mut calls, Sent::Full);
    assert_eq!(sent, [FILES.0], "a full queue stops the service's line for this pass");
    assert!(ended.is_empty());
    assert!(!calls.owed(), "a call kept by a full queue does not keep the loop awake");
    let (sent, _) = sends(&mut calls, Sent::Out);
    assert_eq!(sent, [FILES.0]);
    assert_eq!(calls.answer(FILES.1, &[]).map(|e| e.finish), Some("list"), "the order kept");
}

#[test]
fn a_gone_service_ends_its_calls_with_no_reply() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    calls.ask(FILES.0, FILES.1, vec![2], "load");
    let (_, ended) = sends(&mut calls, Sent::Gone);
    let got: Vec<(&str, bool)> = ended.iter().map(|e| (e.finish, e.reply.is_none())).collect();
    assert_eq!(got, [("list", true), ("load", true)], "each ends at once, the Err arm runs");
    let (sent, _) = sends(&mut calls, Sent::Out);
    assert!(sent.is_empty(), "nothing is left");
}
