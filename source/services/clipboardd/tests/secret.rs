// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0094 "A secret" host proofs, through the same `answer` the service loop runs: who can paste
//! it and for how long, that no list, restore or line knows it, and that the history is as it was
//! after each of its ends. (That an end overwrites the bytes is `src/secret.rs`'s own test.)

use clipboardd::answer::{end_marker, marker, Clipboard, Line, Outcome};
use clipboardd::secret::{End, LIFE_NS, NO_CLOCK};
use nexus_wire::clipboardd as wire;

const WINDOWD: u64 = 0x5749_4e44;
const SHELL: u64 = 0x5348;
const KEYBOARD: u64 = 0x4b42;
const APP: u64 = 0xA9;
const OTHER_APP: u64 = 0xB7;
const SETTINGS: u64 = 0x5E77;

const T0: u64 = 5_000_000_000;
/// Synthetic.
const SECRET: &str = "gulls-at-noon";
const KIWI: &str = "kiwi";
const PLUM: &str = "plum";

struct Desk {
    c: Clipboard,
    now: u64,
}

impl Desk {
    /// Two items in the history, the app in front, a secret on top.
    fn with_secret() -> (Self, u64) {
        let mut desk = Self { c: Clipboard::new(WINDOWD), now: T0 };
        desk.call(&wire::encode_focus(APP, SHELL, KEYBOARD), WINDOWD);
        desk.write(KIWI);
        desk.write(PLUM);
        let (status, seq) = desk.write_secret(SETTINGS, SECRET);
        assert_eq!(status, wire::STATUS_OK);
        (desk, seq)
    }

    fn call(&mut self, frame: &[u8], sender: u64) -> (Vec<u8>, Outcome) {
        let mut out = [0u8; wire::REPLY_MAX_BYTES];
        let (n, outcome) = self.c.answer(frame, sender, self.now, &mut out);
        (out[..n].to_vec(), outcome)
    }

    fn write(&mut self, text: &str) -> u64 {
        let mut req = [0u8; wire::REQUEST_MAX_BYTES];
        let n = wire::encode_write(text, &mut req).expect("encodes");
        let (reply, _) = self.call(&req[..n], APP);
        wire::decode_seq_reply(wire::OP_WRITE, &reply).expect("seq reply").1
    }

    fn write_secret(&mut self, sender: u64, text: &str) -> (u8, u64) {
        let mut req = [0u8; wire::REQUEST_MAX_BYTES];
        let n = wire::encode_write_secret(text, &mut req).expect("encodes");
        let (reply, _) = self.call(&req[..n], sender);
        wire::decode_seq_reply(wire::OP_WRITE_SECRET, &reply).expect("seq reply")
    }

    fn read(&mut self, sender: u64, seq: u64) -> (u8, String) {
        let (reply, _) = self.call(&wire::encode_read(seq), sender);
        let (status, _, text) = wire::decode_read_reply(wire::OP_READ, &reply).expect("read reply");
        (status, text.to_string())
    }

    fn list(&mut self, query: &str) -> Vec<String> {
        let mut req = [0u8; wire::REQUEST_MAX_BYTES];
        let n = wire::encode_list(query, &mut req).expect("encodes");
        let (reply, _) = self.call(&req[..n], SHELL);
        assert!(!holds(&reply, SECRET), "nowhere in the frame");
        let (_, _, packed) = wire::decode_list_reply(wire::OP_LIST, &reply).expect("list reply");
        wire::unpack_list_entries(packed).map(|e| e.preview.to_string()).collect()
    }

    fn restore(&mut self, seq: u64) -> u8 {
        let (reply, _) = self.call(&wire::encode_restore(seq), SHELL);
        wire::decode_seq_reply(wire::OP_RESTORE, &reply).expect("seq reply").0
    }
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

fn ok(text: &str) -> (u8, String) {
    (wire::STATUS_OK, text.to_string())
}

const EMPTY: (u8, String) = (wire::STATUS_EMPTY, String::new());

#[test]
fn whoever_may_paste_gets_the_secret_while_it_lives() {
    let (mut desk, _) = Desk::with_secret();
    for reader in [APP, SHELL, KEYBOARD] {
        assert_eq!(desk.read(reader, 0), ok(SECRET), "as often as it is pasted");
    }
    desk.now = T0 + LIFE_NS - 1;
    assert_eq!(desk.read(APP, 0), ok(SECRET));
    assert_eq!(desk.c.deadline(), Some(T0 + LIFE_NS), "a paste does not lengthen its time");
    assert_eq!(desk.c.take_secret_end(), None);
}

#[test]
fn test_reject_secret_in_clipboard_list() {
    let (mut desk, _) = Desk::with_secret();
    assert_eq!(desk.list(""), [PLUM, KIWI]);
    assert!(desk.list("gulls").is_empty(), "a search does not find it either");
    assert_eq!(desk.read(APP, 0), ok(SECRET), "a look at the history does not end it");
}

#[test]
fn test_reject_restore_of_a_secret() {
    let (mut desk, seq) = Desk::with_secret();
    assert_eq!(desk.read(APP, seq), EMPTY, "a secret has no handle");
    assert_eq!(desk.restore(seq), wire::STATUS_EMPTY);
    assert_eq!(desk.list(""), [PLUM, KIWI]);
    let next = desk.write("fig");
    assert!(next > seq, "no item ever gets the seq a secret had");
    assert_eq!(desk.read(SHELL, seq), EMPTY);
}

#[test]
fn test_reject_secret_read_after_60_s() {
    assert_eq!(LIFE_NS, 60_000_000_000);
    // The loop was busy: nobody ran the deadline, the read itself finds it over.
    let (mut desk, _) = Desk::with_secret();
    desk.now = T0 + LIFE_NS;
    assert_eq!(desk.read(APP, 0), ok(PLUM), "the newest item of the history");
    assert_eq!(desk.c.take_secret_end(), Some(End::Time));
    // The deadline alone, without any request.
    let (mut desk, _) = Desk::with_secret();
    let due = desk.c.deadline().expect("armed while a secret is held");
    desk.c.on_deadline(due);
    assert_eq!((desk.c.take_secret_end(), desk.c.deadline()), (Some(End::Time), None));
    assert_eq!(desk.read(APP, 0), ok(PLUM));
    assert_eq!(desk.list(""), [PLUM, KIWI]);
}

#[test]
fn test_reject_secret_read_without_focus() {
    let (mut desk, _) = Desk::with_secret();
    let denied = (wire::STATUS_DENIED, String::new());
    for stranger in [OTHER_APP, SETTINGS, 0] {
        assert_eq!(desk.read(stranger, 0), denied, "not even who wrote it");
    }
    desk.call(&wire::encode_focus(OTHER_APP, SHELL, KEYBOARD), WINDOWD);
    assert_eq!(desk.read(APP, 0), denied, "the focus moved on");
    // Before windowd named anybody.
    let mut desk = Desk { c: Clipboard::new(WINDOWD), now: T0 };
    assert_eq!(desk.write_secret(SETTINGS, SECRET).0, wire::STATUS_OK);
    assert_eq!(desk.read(SETTINGS, 0), denied);
}

#[test]
fn test_reject_a_replaced_secret() {
    let (mut desk, _) = Desk::with_secret();
    desk.write("fig");
    assert_eq!(desk.c.take_secret_end(), Some(End::Replaced));
    assert_eq!(desk.read(APP, 0), ok("fig"));
    assert_eq!(desk.list(""), ["fig", PLUM, KIWI]);

    let (mut desk, _) = Desk::with_secret();
    let oldest = desk.c.history().iter().last().map(|item| item.seq).expect("an item");
    assert_eq!(desk.restore(oldest), wire::STATUS_OK);
    assert_eq!(desk.c.take_secret_end(), Some(End::Replaced));
    assert_eq!(desk.read(APP, 0), ok(KIWI));

    let (mut desk, _) = Desk::with_secret();
    desk.now += 1;
    assert_eq!(desk.write_secret(SETTINGS, "terns").0, wire::STATUS_OK);
    assert_eq!(desk.c.take_secret_end(), Some(End::Replaced));
    assert_eq!(desk.read(APP, 0), ok("terns"), "one slot: the later secret");
    assert_eq!(desk.list(""), [PLUM, KIWI], "the history is as it was");
}

#[test]
fn test_reject_a_cleared_secret() {
    let (mut desk, _) = Desk::with_secret();
    let (reply, _) = desk.call(&wire::encode_clear(), APP);
    assert_eq!(wire::decode_status(wire::OP_CLEAR, &reply), Some(wire::STATUS_DENIED));
    assert_eq!(desk.read(APP, 0), ok(SECRET), "a refused clear ends nothing");
    desk.call(&wire::encode_clear(), KEYBOARD);
    assert_eq!(desk.c.take_secret_end(), Some(End::Cleared));
    assert_eq!(desk.read(APP, 0), EMPTY);
    assert!(desk.list("").is_empty());
}

#[test]
fn test_reject_a_secret_from_nobody_and_without_a_clock() {
    let (mut desk, _) = Desk::with_secret();
    assert_eq!(desk.write_secret(0, "terns").0, wire::STATUS_DENIED);
    assert_eq!(desk.read(APP, 0), ok(SECRET), "a refused write ends nothing");
    desk.now = NO_CLOCK;
    assert_eq!(desk.write_secret(SETTINGS, "terns").0, wire::STATUS_UNSUPPORTED);
    assert_eq!(desk.read(APP, 0), ok(PLUM), "what cannot be measured is over");
    // A frame that lies about its length.
    let lie = [b'C', b'B', 1, wire::OP_WRITE_SECRET, 200, b'x'];
    assert_eq!(desk.call(&lie, SETTINGS).1, Outcome::Malformed);
}

#[test]
fn the_lines_say_that_and_why_never_what() {
    let mut c = Clipboard::new(WINDOWD);
    let mut req = [0u8; wire::REQUEST_MAX_BYTES];
    let n = wire::encode_write_secret(SECRET, &mut req).expect("encodes");
    let mut out = [0u8; wire::REPLY_MAX_BYTES];
    let (_, outcome) = c.answer(&req[..n], SETTINGS, T0, &mut out);
    let mut line = Line::new();
    assert!(marker(&outcome, &mut line));
    assert_eq!(line.as_str(), "clipboardd: secret held");
    let (_, outcome) = c.answer(&wire::encode_read(0), SETTINGS, T0, &mut out);
    assert_eq!(outcome, Outcome::Denied { op: "read" });
    assert!(!marker(&Outcome::SecretRead, &mut Line::new()), "a paste has no line");
    for (end, why) in [(End::Time, "time"), (End::Replaced, "replaced"), (End::Cleared, "cleared")]
    {
        let mut line = Line::new();
        assert!(end_marker(end, &mut line));
        assert_eq!(line.as_str(), format!("clipboardd: secret ended (why={why})"));
    }
}
