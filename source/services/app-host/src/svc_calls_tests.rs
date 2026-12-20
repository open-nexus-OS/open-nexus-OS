// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the order of an app's service calls sent without waiting (`svc_calls.rs`,
//! TASK-0367 P5) — one call in flight per service, a reply accepted only from the service a
//! call is out to, backpressure kept, a gone service ending its call; a waiting exchange only
//! while the table is idle, owed work handed out once when it is.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file (host)

use crate::svc_calls::{Calls, CloseReply, Ended, Owe, Sent};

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

/// A waiting exchange takes the first message on the shared inbox: it may start only while no
/// call is in flight (the board run's stuck `settings.set`, 2026-12-20).
#[test]
fn a_flight_makes_the_table_busy_and_its_answer_makes_it_idle_again() {
    let mut calls = Calls::new();
    assert!(calls.idle(), "nothing asked");
    calls.ask(SETTINGS.0, SETTINGS.1, vec![1], "set");
    assert!(calls.idle(), "asked but not sent: nothing can come back on the inbox yet");
    let _ = sends(&mut calls, Sent::Out);
    assert!(!calls.idle(), "a call in flight: no waiting exchange may start");
    assert!(calls.answer(SETTINGS.1, &[]).is_some());
    assert!(calls.idle(), "its answer ends the flight");
    calls.ask(FILES.0, FILES.1, vec![2], "list");
    let _ = sends(&mut calls, Sent::Full);
    assert!(calls.idle(), "a call kept by a full queue is not in flight");
    let _ = sends(&mut calls, Sent::Gone);
    assert!(calls.idle(), "a gone service ends its call without a flight");
}

#[test]
fn an_owed_tick_runs_once_when_the_table_is_idle_and_not_while_a_call_is_out() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    calls.ask(SETTINGS.0, SETTINGS.1, vec![2], "set");
    let _ = sends(&mut calls, Sent::Out);
    calls.owe(Owe::Tick);
    calls.owe(Owe::Tick);
    assert!(!calls.due().has(Owe::Tick), "two calls out: the tick waits");
    assert!(calls.answer(FILES.1, &[]).is_some());
    assert!(!calls.due().has(Owe::Tick), "one call still out: the tick still waits");
    assert!(calls.answer(SETTINGS.1, &[]).is_some());
    let due = calls.due();
    assert!(due.has(Owe::Tick), "the table is idle: the owed tick runs");
    assert!(!due.has(Owe::SaveHidden) && !due.has(Owe::SaveCompositor), "only what was owed");
    assert!(!calls.due().has(Owe::Tick), "owed twice, run once");
}

#[test]
fn an_owed_save_keeps_its_reason_until_the_table_is_idle() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    let _ = sends(&mut calls, Sent::Out);
    calls.owe(Owe::SaveHidden);
    calls.owe(Owe::SaveCompositor);
    let early = calls.due();
    assert!(!early.has(Owe::SaveHidden) && !early.has(Owe::SaveCompositor), "a call is out");
    assert!(calls.answer(FILES.1, &[]).is_some());
    let due = calls.due();
    assert!(due.has(Owe::SaveHidden) && due.has(Owe::SaveCompositor) && !due.has(Owe::Tick));
}

/// The board (2026-12-20): a copy chord that waited while a call was out would take that
/// call's reply. It is owed instead — each chord kind once — and handed out with the idle table.
#[test]
fn an_owed_clipboard_chord_runs_when_the_table_is_idle() {
    let mut calls = Calls::new();
    calls.ask(SETTINGS.0, SETTINGS.1, vec![1], "set");
    let _ = sends(&mut calls, Sent::Out);
    calls.owe(Owe::Copy);
    calls.owe(Owe::Paste);
    let early = calls.due();
    assert!(!early.has(Owe::Copy) && !early.has(Owe::Paste), "a call is out: the chords wait");
    assert!(calls.answer(SETTINGS.1, &[]).is_some());
    let due = calls.due();
    assert!(due.has(Owe::Copy) && due.has(Owe::Paste), "the table is idle: both run");
    assert!(!due.has(Owe::Cut) && !due.has(Owe::Tick), "only what was owed");
    assert!(!calls.due().has(Owe::Copy), "a chord runs once");
}

#[test]
fn test_reject_reply_from_a_sender_with_no_flight_changes_nothing() {
    let mut calls = Calls::new();
    calls.ask(FILES.0, FILES.1, vec![1], "list");
    let _ = sends(&mut calls, Sent::Out);
    calls.owe(Owe::Tick);
    assert!(calls.answer(SETTINGS.1, &[7]).is_none(), "refused: no call out to that sender");
    assert!(calls.answer(0, &[7]).is_none(), "refused: no identity");
    assert!(!calls.idle(), "the files call is still in flight");
    assert!(!calls.due().has(Owe::Tick), "a refused reply runs no owed work");
    assert_eq!(calls.answer(FILES.1, &[9]).map(|e| e.reply), Some(Some(vec![9])));
    assert!(calls.due().has(Owe::Tick));
}

/// The app record's write at a close (the process ends after): a call out to the same service
/// is answered first, then the close's own; other replies and strays are dropped.
#[test]
fn a_close_waits_for_its_own_answer_behind_a_call_to_the_same_service() {
    const STATE: (u32, u64) = (18, 0x57A7);
    let mut calls = Calls::new();
    calls.ask(STATE.0, STATE.1, vec![1], "get");
    calls.ask(FILES.0, FILES.1, vec![2], "list");
    let _ = sends(&mut calls, Sent::Out);
    assert_eq!(calls.close_reply(FILES.1, STATE.1), CloseReply::Flight, "ends the files call");
    assert_eq!(calls.close_reply(SETTINGS.1, STATE.1), CloseReply::Stray, "nobody asked");
    assert_eq!(calls.close_reply(0, STATE.1), CloseReply::Stray, "no identity");
    assert_eq!(
        calls.close_reply(STATE.1, STATE.1),
        CloseReply::Flight,
        "the state service answers the call it had first"
    );
    assert!(calls.idle());
    assert_eq!(calls.close_reply(STATE.1, STATE.1), CloseReply::Ours, "then the close's own");
}

/// The many-files loop (`file_batch_run.rs`, RFC-0133) under the replay of `effect_replay.rs`:
/// re-run from the start on every reply, the k-th request a function of the replies before it.
mod batch_replay {
    use crate::file_batch::{encode_origin, BATCH_MAX};
    use crate::file_batch_run::{run, Batch, Exchange, Method};
    use nexus_vfs_types::fileops::{
        decode_rename, decode_write_text, encode_status_reply, OP_COPY, OP_CREATE, OP_MKDIR,
        OP_READ_TEXT, OP_REMOVE, OP_RENAME, OP_STAT, OP_WRITE_TEXT,
    };
    use nexus_vfs_types::{VfsError, CODE_OK};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    const OWED: u32 = u32::MAX - 1;

    /// A synthetic home as vfsd answers it: `None` = a folder, `Some(bytes)` = a file.
    #[derive(Default)]
    struct Disk {
        entries: BTreeMap<String, Option<Vec<u8>>>,
        deny_rename: bool,
        /// The write ops applied, in order.
        writes: Vec<u8>,
    }

    /// The folder holding `path` (`"/"` for an entry of the home root).
    fn parent_of(path: &str) -> &str {
        match path.rfind('/') {
            Some(0) | None => "/",
            Some(at) => &path[..at],
        }
    }

    fn st(result: Result<(), VfsError>) -> Vec<u8> {
        encode_status_reply(result.map_or_else(VfsError::code, |()| CODE_OK))
    }

    impl Disk {
        fn with(dirs: &[&str], files: &[&str]) -> Self {
            let mut disk = Self::default();
            for dir in ["/", "/Papierkorb"].iter().chain(dirs) {
                disk.entries.insert(String::from(*dir), None);
            }
            for file in files {
                disk.entries.insert(String::from(*file), Some(b"x".to_vec()));
            }
            disk
        }

        fn has(&self, path: &str) -> bool {
            self.entries.contains_key(path)
        }

        fn text(&self, path: &str) -> Option<&[u8]> {
            self.entries.get(path).and_then(|e| e.as_deref())
        }

        fn answer(&mut self, req: &[u8]) -> Vec<u8> {
            let (op, payload) = (req[0], &req[1..]);
            let path = String::from_utf8(payload.to_vec()).unwrap_or_default();
            if ![OP_STAT, OP_READ_TEXT].contains(&op) {
                self.writes.push(op);
            }
            match op {
                OP_STAT => match self.entries.get(&path) {
                    Some(entry) => {
                        let mut out = vec![1];
                        out.extend_from_slice(
                            &(entry.as_ref().map_or(0, Vec::len) as u64).to_le_bytes(),
                        );
                        out.extend_from_slice(&u16::from(entry.is_none()).to_le_bytes());
                        out
                    }
                    None => vec![0],
                },
                OP_MKDIR | OP_CREATE if self.has(&path) => st(Err(VfsError::Exists)),
                // As nxfs: an entry needs its folder (`mkdir` makes one level, never parents).
                OP_MKDIR | OP_CREATE if !self.has(parent_of(&path)) => st(Err(VfsError::NotFound)),
                OP_MKDIR | OP_CREATE => {
                    let entry = (op == OP_CREATE).then(Vec::new);
                    self.entries.insert(path, entry);
                    st(Ok(()))
                }
                OP_WRITE_TEXT => {
                    let (path, text) = decode_write_text(payload).expect("a write frame");
                    match self.entries.get_mut(path) {
                        Some(Some(content)) => {
                            content.resize(content.len().max(text.len()), 0);
                            content[..text.len()].copy_from_slice(text.as_bytes());
                            st(Ok(()))
                        }
                        _ => st(Err(VfsError::NotFound)),
                    }
                }
                OP_REMOVE => st(self.entries.remove(&path).map(drop).ok_or(VfsError::NotFound)),
                OP_RENAME | OP_COPY => {
                    let (from, to) = decode_rename(payload).expect("a pair frame");
                    let Some(entry) = self.entries.get(&from).cloned() else {
                        return st(Err(VfsError::NotFound));
                    };
                    if self.has(&to) {
                        return st(Err(VfsError::Exists));
                    }
                    if op == OP_RENAME && self.deny_rename {
                        return st(Err(VfsError::Access));
                    }
                    if op == OP_COPY && entry.is_none() {
                        return st(Err(VfsError::IsDir));
                    }
                    if op == OP_RENAME {
                        let inside = format!("{from}/");
                        let moved: Vec<String> = self
                            .entries
                            .keys()
                            .filter(|k| k.starts_with(&inside))
                            .cloned()
                            .collect();
                        for key in moved {
                            let entry = self.entries.remove(&key).flatten();
                            self.entries.insert(format!("{to}{}", &key[from.len()..]), entry);
                        }
                        self.entries.remove(&from);
                    }
                    self.entries.insert(to, entry);
                    st(Ok(()))
                }
                OP_READ_TEXT => match self.text(&path) {
                    Some(bytes) => [&CODE_OK.to_le_bytes()[..], bytes].concat(),
                    None => st(Err(VfsError::NotFound)),
                },
                _ => st(Err(VfsError::Invalid)),
            }
        }
    }

    /// The replay of one run: the replies so far answer in order, the first missing one records
    /// the request and stops the run.
    struct Replay<'a> {
        asked: &'a [Vec<u8>],
        replies: &'a [Vec<u8>],
        used: Cell<usize>,
        out: RefCell<Option<Vec<u8>>>,
    }

    impl Exchange for Replay<'_> {
        fn exchange(&self, req: &[u8], resp: &mut [u8]) -> Result<usize, u32> {
            assert!(self.out.borrow().is_none(), "a run asked again after it stopped");
            let at = self.used.get();
            let Some(reply) = self.replies.get(at) else {
                *self.out.borrow_mut() = Some(req.to_vec());
                return Err(OWED);
            };
            assert_eq!(self.asked[at], req, "request {at} changed across re-runs");
            self.used.set(at + 1);
            let n = reply.len().min(resp.len());
            resp[..n].copy_from_slice(&reply[..n]);
            Ok(n)
        }
    }

    /// Drives a batch as `effect_replay.rs` does; returns the batch and every request asked.
    fn drive(disk: &mut Disk, method: Method, paths: &[&str], dest: &str) -> (Batch, Vec<Vec<u8>>) {
        let paths: Vec<String> = paths.iter().map(|p| String::from(*p)).collect();
        let (mut asked, mut replies) = (Vec::new(), Vec::new());
        loop {
            let ex = Replay {
                asked: &asked,
                replies: &replies,
                used: Cell::new(0),
                out: RefCell::new(None),
            };
            match run(&ex, method, &paths, dest) {
                Ok(batch) => {
                    assert_eq!(ex.used.get(), replies.len(), "every reply was used");
                    let again = Replay {
                        asked: &asked,
                        replies: &replies,
                        used: Cell::new(0),
                        out: RefCell::new(None),
                    };
                    let rerun = run(&again, method, &paths, dest);
                    assert!(
                        again.out.borrow().is_none(),
                        "a re-run after the last reply asks nothing"
                    );
                    assert_eq!(rerun.as_ref(), Ok(&batch), "and answers the same");
                    return (batch, asked);
                }
                Err(OWED) => {
                    let req =
                        ex.out.borrow_mut().take().expect("a stopped run recorded its request");
                    replies.push(disk.answer(&req));
                    asked.push(req);
                }
                Err(code) => panic!("the batch ended with {code}"),
            }
            assert!(asked.len() < 400, "the batch never ends");
        }
    }

    fn ops(asked: &[Vec<u8>]) -> Vec<u8> {
        asked.iter().map(|r| r[0]).collect()
    }

    #[test]
    fn a_batch_of_three_asks_each_request_once_in_order_across_reruns() {
        let mut disk =
            Disk::with(&["/Ordner"], &["/Ordner/a.txt", "/Ordner/b.txt", "/Ordner/c.txt"]);
        let items = ["/Ordner/a.txt", "/Ordner/b.txt", "/Ordner/c.txt"];
        let (batch, asked) = drive(&mut disk, Method::Trash, &items, "");
        let item = [OP_STAT, OP_STAT, OP_CREATE, OP_WRITE_TEXT, OP_RENAME];
        let mut want = vec![OP_STAT, OP_STAT, OP_MKDIR];
        for _ in 0..3 {
            want.extend_from_slice(&item);
        }
        assert_eq!(ops(&asked), want, "the trash and its records' folder once, then each item");
        let mut writes = vec![OP_MKDIR];
        for _ in 0..3 {
            writes.extend_from_slice(&[OP_CREATE, OP_WRITE_TEXT, OP_RENAME]);
        }
        assert_eq!(disk.writes, writes, "every write reached the store exactly once");
        assert_eq!((batch.done, batch.failed), (3, 0));
        assert_eq!(batch.paths, ["/Papierkorb/a.txt", "/Papierkorb/b.txt", "/Papierkorb/c.txt"]);
        let record = encode_origin("/Ordner", "b.txt");
        assert_eq!(disk.text("/Papierkorb/.origin/b.txt"), Some(record.as_bytes()));
        assert!(!disk.has("/Ordner/a.txt"));
    }

    #[test]
    fn a_clash_gets_kopie_and_two_of_one_name_in_a_batch_get_two_names() {
        let mut disk = Disk::with(&["/A", "/B"], &["/A/a.txt", "/B/a.txt", "/Papierkorb/a.txt"]);
        let (batch, _) = drive(&mut disk, Method::Trash, &["/A/a.txt", "/B/a.txt"], "");
        assert_eq!(batch.paths, ["/Papierkorb/a Kopie.txt", "/Papierkorb/a Kopie 2.txt"]);
        let record = encode_origin("/B", "a.txt");
        assert_eq!(disk.text("/Papierkorb/.origin/a Kopie 2.txt"), Some(record.as_bytes()));
    }

    /// The visible lane (2026-12-20): a home the image builder formatted has no `/Papierkorb` —
    /// nxfsd's first run seeds it, a builder's home and a user who removed it do not. The trash
    /// makes its folder and the records' folder, and the entry goes in; undo brings it back.
    #[test]
    fn a_home_without_the_trash_folder_gets_one_at_the_first_trash() {
        let mut disk = Disk::with(&["/Bilder"], &["/Bilder/a.png"]);
        disk.entries.remove("/Papierkorb");
        let (batch, _) = drive(&mut disk, Method::Trash, &["/Bilder"], "");
        assert_eq!((batch.done, batch.failed), (1, 0), "the folder went to the trash");
        assert!(disk.has("/Papierkorb/Bilder/a.png") && !disk.has("/Bilder"));
        let record = encode_origin("/", "Bilder");
        assert_eq!(disk.text("/Papierkorb/.origin/Bilder"), Some(record.as_bytes()));
        let (back, _) = drive(&mut disk, Method::Restore, &["/Papierkorb/Bilder"], "");
        assert_eq!((back.done, back.failed), (1, 0));
        assert!(disk.has("/Bilder/a.png"), "undo put it back where it was");
    }

    #[test]
    fn restore_puts_an_entry_back_where_its_record_says() {
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt"]);
        let _ = drive(&mut disk, Method::Trash, &["/Ordner/a.txt"], "");
        disk.entries.insert(String::from("/Ordner/a.txt"), Some(Vec::new())); // a new one there
        let (batch, _) = drive(&mut disk, Method::Restore, &["/Papierkorb/a.txt"], "");
        assert_eq!(
            (batch.done, batch.paths.as_slice()),
            (1, &[String::from("/Ordner/a Kopie.txt")][..])
        );
        assert!(!disk.has("/Papierkorb/.origin/a.txt"), "the record goes with it");
    }

    #[test]
    fn restore_without_a_readable_record_or_its_folder_goes_to_the_home_root() {
        // A record that is gone: the entry comes back in the home root.
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt", "/Ordner/b.txt"]);
        let _ = drive(&mut disk, Method::Trash, &["/Ordner/a.txt", "/Ordner/b.txt"], "");
        disk.entries.remove("/Papierkorb/.origin/a.txt");
        let (batch, _) = drive(&mut disk, Method::Restore, &["/Papierkorb/a.txt"], "");
        assert_eq!(batch.paths, ["/a.txt"]);
        // A readable record whose folder is gone.
        disk.entries.remove("/Ordner");
        let (batch, _) = drive(&mut disk, Method::Restore, &["/Papierkorb/b.txt"], "");
        assert_eq!(batch.paths, ["/b.txt"]);
    }

    #[test]
    fn test_reject_a_tampered_record_restores_to_the_home_root() {
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt", "/Ordner/b.txt"]);
        let _ = drive(&mut disk, Method::Trash, &["/Ordner/a.txt", "/Ordner/b.txt"], "");
        // A relative origin, and one that points back into the trash: neither is followed.
        disk.entries
            .insert(String::from("/Papierkorb/.origin/a.txt"), Some(b"Ordner\na.txt\n".to_vec()));
        let into_trash = encode_origin("/Papierkorb", "b.txt");
        disk.entries
            .insert(String::from("/Papierkorb/.origin/b.txt"), Some(into_trash.into_bytes()));
        let (batch, _) =
            drive(&mut disk, Method::Restore, &["/Papierkorb/a.txt", "/Papierkorb/b.txt"], "");
        assert_eq!((batch.done, batch.failed), (2, 0));
        assert_eq!(batch.paths, ["/a.txt", "/b.txt"]);
    }

    #[test]
    fn a_rename_that_fails_removes_the_record_it_wrote() {
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt"]);
        disk.deny_rename = true;
        let (batch, _) = drive(&mut disk, Method::Trash, &["/Ordner/a.txt"], "");
        assert_eq!((batch.done, batch.failed), (0, 1));
        assert!(!disk.has("/Papierkorb/.origin/a.txt"), "no orphan record");
        assert!(disk.has("/Ordner/a.txt"));
    }

    #[test]
    fn purge_removes_the_entry_and_its_record() {
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt"]);
        let _ = drive(&mut disk, Method::Trash, &["/Ordner/a.txt"], "");
        let (batch, _) = drive(&mut disk, Method::Purge, &["/Papierkorb/a.txt", "/nirgends"], "");
        assert_eq!((batch.done, batch.failed, batch.paths.len()), (1, 1, 0));
        assert!(!disk.has("/Papierkorb/a.txt") && !disk.has("/Papierkorb/.origin/a.txt"));
    }

    #[test]
    fn copy_into_takes_files_only_and_move_into_its_own_folder_asks_nothing() {
        let mut disk = Disk::with(&["/Ordner", "/Ordner/Sub"], &["/Ordner/a.txt"]);
        let (batch, _) =
            drive(&mut disk, Method::CopyInto, &["/Ordner/a.txt", "/Ordner/Sub"], "/Ordner");
        assert_eq!((batch.done, batch.failed), (1, 1));
        assert_eq!(batch.paths, ["/Ordner/a Kopie.txt"]);
        let (batch, asked) = drive(&mut disk, Method::MoveInto, &["/Ordner/a.txt"], "/Ordner/");
        assert_eq!((batch.done, batch.paths.as_slice()), (1, &[String::from("/Ordner/a.txt")][..]));
        assert!(asked.is_empty());
        let (batch, _) = drive(&mut disk, Method::MoveInto, &["/Ordner/a.txt"], "/");
        assert_eq!(batch.paths, ["/a.txt"]);
    }

    #[test]
    fn test_reject_move_into_a_descendant_asks_nothing() {
        let mut disk = Disk::with(&["/A", "/A/B"], &[]);
        let (batch, asked) = drive(&mut disk, Method::MoveInto, &["/A"], "/A/B");
        assert_eq!((batch.done, batch.failed), (0, 1));
        assert!(asked.is_empty());
    }

    #[test]
    fn test_reject_restore_outside_the_trash_and_trash_of_the_trash() {
        let mut disk = Disk::with(&["/Ordner"], &["/Ordner/a.txt"]);
        let (batch, asked) =
            drive(&mut disk, Method::Restore, &["/Ordner/a.txt", "/Papierkorb/.origin"], "");
        assert_eq!((batch.failed, asked.len()), (2, 0));
        let (batch, asked) =
            drive(&mut disk, Method::Trash, &["/Papierkorb", "/Papierkorb/x", "/", "rel"], "");
        assert_eq!(batch.failed, 4);
        assert_eq!(ops(&asked), [OP_STAT, OP_STAT, OP_MKDIR], "only the trash's folders");
        let (batch, asked) = drive(&mut disk, Method::Purge, &["/Papierkorb/.origin", "/"], "");
        assert_eq!((batch.failed, asked.len()), (2, 0));
    }

    #[test]
    fn test_reject_batch_over_max_counts_the_rest_and_asks_for_none_of_them() {
        let mut disk = Disk::with(&["/Ordner"], &[]);
        let many: Vec<String> = (0..BATCH_MAX + 6).map(|i| format!("/Ordner/f{i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let (batch, asked) = drive(&mut disk, Method::MoveInto, &refs, "/Ordner");
        assert_eq!((batch.done, batch.failed), (BATCH_MAX as u32, 6));
        assert!(asked.is_empty(), "moving into its own folder asks nothing");
    }

    #[test]
    fn an_unreachable_service_ends_the_batch_with_its_code() {
        struct Gone;
        impl Exchange for Gone {
            fn exchange(&self, _: &[u8], _: &mut [u8]) -> Result<usize, u32> {
                Err(1)
            }
        }
        let paths = [String::from("/Ordner/a.txt")];
        assert_eq!(run(&Gone, Method::Trash, &paths, ""), Err(1));
        assert_eq!(run(&Gone, Method::CopyInto, &paths, "/"), Err(1));
        assert_eq!(Method::from_name("moveInto").map(Method::name), Some("moveInto"));
        assert_eq!(Method::from_name("summary"), None, "summary reads, it is no batch");
        assert!(Method::MoveInto.has_dest() && !Method::Restore.has_dest());
    }
}
