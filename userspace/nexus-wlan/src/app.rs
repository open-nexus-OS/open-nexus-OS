// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the wire between an app and a WiFi driver (RFC-0136, "App-facing wire"): the app asks to
//! be told, is told that something moved, asks for the state record, and may ask for a scan. The
//! record says everything; nothing here names a network.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: the bytes are RFC-0136's
//! TEST_COVERAGE: tests/record.rs (goldens, `test_reject_*`)

use alloc::vec::Vec;

use crate::record::{Record, RECORD_MAX};

const MAGIC: [u8; 2] = *b"WL";
const VERSION: u8 = 1;
const ANSWER: u8 = 0x80;
/// The one frame nobody asked for: the record moved.
const MOVED: u8 = 0x40;
const OK: u8 = 0;
const BUSY: u8 = 1;
const HEAD: usize = 4;

/// Length of every request.
pub const REQUEST_LEN: usize = HEAD;
/// Bytes of the longest frame to an app.
pub const FRAME_MAX: usize = HEAD + 1 + RECORD_MAX;

/// What an app asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Tell me when the record moves. The SEND half of the app's endpoint moves with it and is kept;
    /// the first word comes at once.
    Watch = 1,
    /// The record as it is now, on the capability that moves with it.
    State = 2,
    /// Look what is in reach.
    Scan = 3,
}

impl Request {
    #[must_use]
    pub fn encode(self) -> [u8; REQUEST_LEN] {
        let [w, l] = MAGIC;
        [w, l, VERSION, self as u8]
    }

    #[must_use]
    pub fn decode(frame: &[u8]) -> Option<Request> {
        [Request::Watch, Request::State, Request::Scan]
            .into_iter()
            .find(|request| request.encode() == frame)
    }
}

/// What an app hears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// The record moved: ask for it. More than one of these says no more than one.
    Moved,
    State(Record),
    /// The answer to a scan asked for: `false` = one runs, or the last one was a moment ago.
    Scan(bool),
}

/// The word that the record moved.
#[must_use]
pub fn moved() -> [u8; HEAD] {
    let [w, l] = MAGIC;
    [w, l, VERSION, MOVED]
}

/// The answer to [`Request::State`].
#[must_use]
pub fn state(record: &Record) -> Vec<u8> {
    let mut out = answer(Request::State, OK).to_vec();
    record.encode(&mut out);
    out
}

/// The answer to [`Request::Scan`].
#[must_use]
pub fn scan(taken: bool) -> [u8; HEAD + 1] {
    answer(Request::Scan, if taken { OK } else { BUSY })
}

fn answer(request: Request, status: u8) -> [u8; HEAD + 1] {
    let [w, l] = MAGIC;
    [w, l, VERSION, request as u8 | ANSWER, status]
}

impl Heard {
    /// Reads a frame of the driver's; `None` = it is none, or its record is not one.
    #[must_use]
    pub fn decode(frame: &[u8]) -> Option<Heard> {
        if frame == moved() {
            return Some(Heard::Moved);
        }
        let (head, rest) = frame.split_first_chunk::<{ HEAD + 1 }>()?;
        if *head == answer(Request::State, OK) {
            return Record::decode(rest).map(Heard::State);
        }
        match rest {
            [] if *head == scan(true) => Some(Heard::Scan(true)),
            [] if *head == scan(false) => Some(Heard::Scan(false)),
            _ => None,
        }
    }
}
