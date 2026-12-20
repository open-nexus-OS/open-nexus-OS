// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the loop of the many-files operations (RFC-0133) — `files.trash`, `restore`, `purge`,
//! `copyInto` and `moveInto` as in-process loops over the vfsd operations (the trash's record is
//! read back with `OP_READ_TEXT`, the one op RFC-0133 adds), plus the quiet request/reply of each op that the single-path methods in
//! `effect_files.rs` share. Written against [`Exchange`] — the shape of
//! `AppEffectHost::call_reply` — so the order of requests is tested on the host
//! (`svc_calls_tests.rs`) and `effect_file_batch.rs` only wires it to the files slot.
//!
//! THE RULE: an effect is re-run from its start on every reply (`effect_replay.rs`), so the k-th
//! request of a run is a function of the arguments and the replies 0..k-1 only. Nothing here
//! reads host state; a free name is decided by an `OP_STAT` of each candidate in THIS run plus
//! the paths this run already gave, never by a cache or a readdir page (64 entries is not a
//! folder). The first `Err` of an exchange stops the run — a second request in the same run
//! would overwrite the one the replay recorded. An item that fails counts in `failed` and the
//! loop goes on; `Err` is only the service unreachable or the reply still owed.
//!
//! OWNERS: @ui @runtime
//! STATUS: Functional (RFC-0133)
//! API_STABILITY: Internal
//! TEST_COVERAGE: `svc_calls_tests.rs` (host: replay order, clashes, the trash record, rejects)

extern crate alloc;

use crate::file_batch::{
    encode_origin, is_self_or_descendant, restore_target, split_batch, split_path, unique_name,
    HOME_ROOT, ORIGIN_DIR, ORIGIN_RECORD_MAX, TRASH_DIR,
};
use crate::file_filter::path_in;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use nexus_vfs_types::fileops::{
    decode_read_text_reply, encode_path_request, encode_rename, encode_write_text, OP_COPY,
    OP_CREATE, OP_MKDIR, OP_READ_TEXT, OP_REMOVE, OP_RENAME, OP_STAT, OP_WRITE_TEXT,
};
use nexus_vfs_types::{FileKind, VfsError, CODE_OK, MAX_PATH_LEN};

// A record is written with `OP_WRITE_TEXT` and read back with `OP_READ_TEXT`: both carry at most
// `MAX_INLINE_TEXT` bytes.
const _: () = assert!(ORIGIN_RECORD_MAX <= nexus_vfs_types::fileops::MAX_INLINE_TEXT);

/// One request and its reply with the file service: the reply's length in `resp`, or the code
/// that stops the run (the service unreachable, or the reply not here yet under replay).
pub(crate) trait Exchange {
    fn exchange(&self, req: &[u8], resp: &mut [u8]) -> Result<usize, u32>;
}

/// A many-files method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Trash,
    Restore,
    Purge,
    CopyInto,
    MoveInto,
}

impl Method {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "trash" => Some(Self::Trash),
            "restore" => Some(Self::Restore),
            "purge" => Some(Self::Purge),
            "copyInto" => Some(Self::CopyInto),
            "moveInto" => Some(Self::MoveInto),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Trash => "trash",
            Self::Restore => "restore",
            Self::Purge => "purge",
            Self::CopyInto => "copyInto",
            Self::MoveInto => "moveInto",
        }
    }

    /// Whether the method takes a destination folder as its second argument.
    pub(crate) fn has_dest(self) -> bool {
        matches!(self, Self::CopyInto | Self::MoveInto)
    }
}

/// What a batch did: `paths` = where the done ones are now (a purged entry is nowhere).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) done: u32,
    pub(crate) failed: u32,
    pub(crate) paths: Vec<String>,
}

/// One item's end.
enum Item {
    /// Done; the entry is now at this path.
    At(String),
    /// Done; the entry is gone (purge).
    Removed,
    Failed,
}

/// A status op (`[opcode] ++ payload` → the RFC-0072 status): `Some(code)`, `None` for a reply
/// that is no status frame. No marker — the caller decides what a run says.
pub(crate) fn op_status(
    ex: &impl Exchange,
    opcode: u8,
    payload: &[u8],
) -> Result<Option<u16>, u32> {
    let mut req = Vec::with_capacity(1 + payload.len());
    req.push(opcode);
    req.extend_from_slice(payload);
    let mut resp = [0u8; 16];
    let len = ex.exchange(&req, &mut resp)?;
    Ok(nexus_vfs_types::fileops::decode_status_reply(&resp[..len.min(resp.len())]))
}

/// `OP_STAT` of `path`: its kind and size, `None` when vfsd has no such entry (or answers
/// anything but a stat frame). The caller bounds the path.
pub(crate) fn op_stat(ex: &impl Exchange, path: &str) -> Result<Option<(FileKind, u64)>, u32> {
    let mut req = Vec::with_capacity(1 + path.len());
    req.push(OP_STAT);
    req.extend_from_slice(path.as_bytes());
    let mut resp = [0u8; 16];
    let len = ex.exchange(&req, &mut resp)?.min(resp.len());
    // vfsd stat reply: [1, size u64 LE, kind u16 LE] | [0].
    let Some(frame) = resp.get(..len).filter(|f| f.len() >= 11 && f[0] == 1) else {
        return Ok(None);
    };
    let mut size = [0u8; 8];
    size.copy_from_slice(&frame[1..9]);
    let kind =
        if u16::from_le_bytes([frame[9], frame[10]]) == 1 { FileKind::Dir } else { FileKind::File };
    Ok(Some((kind, u64::from_le_bytes(size))))
}

/// A trash record read whole in one answer (`OP_READ_TEXT`, RFC-0133); `None` when it is missing
/// or refused, or the answer is malformed. The reply buffer holds one byte more than a record may
/// be, so an oversize record reaches `restore_target` oversize and is refused there. The bytes
/// are untrusted.
fn read_record(ex: &impl Exchange, path: &str) -> Result<Option<Vec<u8>>, u32> {
    let Some(payload) = encode_path_request(path) else {
        return Ok(None);
    };
    let mut req = Vec::with_capacity(1 + payload.len());
    req.push(OP_READ_TEXT);
    req.extend_from_slice(&payload);
    let mut resp = alloc::vec![0u8; 2 + ORIGIN_RECORD_MAX + 1];
    let len = ex.exchange(&req, &mut resp)?.min(resp.len());
    Ok(match resp.get(..len).and_then(decode_read_text_reply) {
        Some(Ok(bytes)) => Some(bytes.to_vec()),
        _ => None,
    })
}

/// The first free name for `name` in `dir`: a candidate is free when this run's `OP_STAT` of it
/// finds nothing and this run gave no item that path. `None`: no free name (the item fails).
fn free_name(
    ex: &impl Exchange,
    dir: &str,
    name: &str,
    is_dir: bool,
    given: &[String],
) -> Result<Option<String>, u32> {
    let stop: Cell<Option<u32>> = Cell::new(None);
    let picked = unique_name(
        |candidate| {
            if stop.get().is_some() {
                return true; // the run stops: no second request
            }
            let path = path_in(dir, candidate);
            if path.len() > MAX_PATH_LEN || given.contains(&path) {
                return true;
            }
            match op_stat(ex, &path) {
                Ok(found) => found.is_some(),
                Err(code) => {
                    stop.set(Some(code));
                    true
                }
            }
        },
        name,
        is_dir,
    );
    match stop.get() {
        Some(code) => Err(code),
        None => Ok(picked),
    }
}

fn is_ok(status: Option<u16>) -> bool {
    status == Some(CODE_OK)
}

/// Runs one batch: at most `BATCH_MAX` items, the rest counted failed. `dest` is read by
/// `copyInto`/`moveInto` only.
pub(crate) fn run(
    ex: &impl Exchange,
    method: Method,
    paths: &[String],
    dest: &str,
) -> Result<Batch, u32> {
    let (items, refused) = split_batch(paths);
    let mut batch = Batch { failed: refused as u32, ..Batch::default() };
    if method == Method::Trash && !items.is_empty() {
        // The trash and its records' folder, each made when the home lacks it — nxfsd's first
        // run seeds the trash, a home the image builder formatted or a user who removed it does
        // not. A failed mkdir fails each record's create, so each item.
        for dir in [TRASH_DIR, ORIGIN_DIR] {
            if op_stat(ex, dir)?.is_none() {
                if let Some(payload) = encode_path_request(dir) {
                    let _ = op_status(ex, OP_MKDIR, &payload)?;
                }
            }
        }
    }
    for src in items {
        let item = match method {
            Method::Trash => trash_item(ex, src, &batch.paths)?,
            Method::Restore => restore_item(ex, src, &batch.paths)?,
            Method::Purge => purge_item(ex, src)?,
            Method::CopyInto | Method::MoveInto => {
                transfer_item(ex, method, src, dest, &batch.paths)?
            }
        };
        match item {
            Item::At(path) => {
                batch.done += 1;
                batch.paths.push(path);
            }
            Item::Removed => batch.done += 1,
            Item::Failed => batch.failed += 1,
        }
    }
    Ok(batch)
}

/// Into the trash under a free name: the origin record first, then the rename; a rename that
/// fails removes the record it just wrote.
fn trash_item(ex: &impl Exchange, src: &str, given: &[String]) -> Result<Item, u32> {
    let Some((dir, name)) = split_path(src) else {
        return Ok(Item::Failed);
    };
    // Not from inside the trash (that is `purge`), not the trash or a folder holding it.
    if is_self_or_descendant(TRASH_DIR, dir) || is_self_or_descendant(src, TRASH_DIR) {
        return Ok(Item::Failed);
    }
    let Some((kind, _)) = op_stat(ex, src)? else {
        return Ok(Item::Failed);
    };
    let Some(trash_name) = free_name(ex, TRASH_DIR, name, kind == FileKind::Dir, given)? else {
        return Ok(Item::Failed);
    };
    let record = path_in(ORIGIN_DIR, &trash_name);
    let to = path_in(TRASH_DIR, &trash_name);
    let (Some(create), Some(text), Some(rename)) = (
        encode_path_request(&record),
        encode_write_text(&record, &encode_origin(dir, name)),
        encode_rename(src, &to),
    ) else {
        return Ok(Item::Failed);
    };
    // A stale record under the free name is overwritten (the parser reads two lines only).
    match op_status(ex, OP_CREATE, &create)? {
        Some(code) if code == CODE_OK || code == VfsError::Exists.code() => {}
        _ => return Ok(Item::Failed),
    }
    if is_ok(op_status(ex, OP_WRITE_TEXT, &text)?) && is_ok(op_status(ex, OP_RENAME, &rename)?) {
        return Ok(Item::At(to));
    }
    let _ = op_status(ex, OP_REMOVE, &create)?; // no orphan record
    Ok(Item::Failed)
}

/// Back from the trash to where its record says (refused, missing, or its folder gone: the
/// home root), under a free name there; then the record goes.
fn restore_item(ex: &impl Exchange, src: &str, given: &[String]) -> Result<Item, u32> {
    let Some((dir, trash_name)) = split_path(src) else {
        return Ok(Item::Failed);
    };
    if dir != TRASH_DIR || is_self_or_descendant(src, ORIGIN_DIR) {
        return Ok(Item::Failed);
    }
    let Some((kind, _)) = op_stat(ex, src)? else {
        return Ok(Item::Failed);
    };
    let record_path = path_in(ORIGIN_DIR, trash_name);
    let record = read_record(ex, &record_path)?;
    let (mut to_dir, to_name) = restore_target(record.as_deref(), trash_name);
    if to_dir != HOME_ROOT && !matches!(op_stat(ex, to_dir)?, Some((FileKind::Dir, _))) {
        to_dir = HOME_ROOT;
    }
    let Some(free) = free_name(ex, to_dir, to_name, kind == FileKind::Dir, given)? else {
        return Ok(Item::Failed);
    };
    let to = path_in(to_dir, &free);
    let Some(rename) = encode_rename(src, &to) else {
        return Ok(Item::Failed);
    };
    if !is_ok(op_status(ex, OP_RENAME, &rename)?) {
        return Ok(Item::Failed);
    }
    if let Some(remove) = encode_path_request(&record_path) {
        let _ = op_status(ex, OP_REMOVE, &remove)?; // a missing record is fine
    }
    Ok(Item::At(to))
}

/// Removes the entry for good; an entry directly in the trash takes its record along.
fn purge_item(ex: &impl Exchange, src: &str) -> Result<Item, u32> {
    let Some((dir, name)) = split_path(src) else {
        return Ok(Item::Failed);
    };
    // Never the records' folder or a folder holding it (the trash, the home).
    let Some(remove) = encode_path_request(src).filter(|_| !is_self_or_descendant(src, ORIGIN_DIR))
    else {
        return Ok(Item::Failed);
    };
    if !is_ok(op_status(ex, OP_REMOVE, &remove)?) {
        return Ok(Item::Failed);
    }
    if dir == TRASH_DIR {
        if let Some(record) = encode_path_request(&path_in(ORIGIN_DIR, name)) {
            let _ = op_status(ex, OP_REMOVE, &record)?; // a missing record is fine
        }
    }
    Ok(Item::Removed)
}

/// `copyInto` (files only, `OP_COPY`) or `moveInto` (`OP_RENAME`) under a free name in `dest`.
fn transfer_item(
    ex: &impl Exchange,
    method: Method,
    src: &str,
    dest: &str,
    given: &[String],
) -> Result<Item, u32> {
    let Some((dir, name)) = split_path(src) else {
        return Ok(Item::Failed);
    };
    if !dest.starts_with('/') || dest.len() > MAX_PATH_LEN || is_self_or_descendant(src, dest) {
        return Ok(Item::Failed);
    }
    if method == Method::MoveInto && dir.trim_end_matches('/') == dest.trim_end_matches('/') {
        return Ok(Item::At(String::from(src))); // already there: nothing to ask
    }
    let Some((kind, _)) = op_stat(ex, src)? else {
        return Ok(Item::Failed);
    };
    if method == Method::CopyInto && kind == FileKind::Dir {
        return Ok(Item::Failed); // OP_COPY is file-only
    }
    let Some(free) = free_name(ex, dest, name, kind == FileKind::Dir, given)? else {
        return Ok(Item::Failed);
    };
    let to = path_in(dest, &free);
    let Some(payload) = encode_rename(src, &to) else {
        return Ok(Item::Failed);
    };
    let opcode = if method == Method::CopyInto { OP_COPY } else { OP_RENAME };
    Ok(if is_ok(op_status(ex, opcode, &payload)?) { Item::At(to) } else { Item::Failed })
}
