// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the pure rules of the many-files operations (RFC-0133): `files.trash`, `restore`,
//! `purge`, `copyInto` and `moveInto` loop over the existing vfsd operations in
//! `effect_file_batch.rs`; what they DECIDE lives here, host-tested — how many items a batch
//! takes, the free name a clash gets (" Kopie" before the extension), the trash's origin record
//! (where an entry came from, so restoring puts it back), and the one move that can never work
//! (a folder into itself).
//!
//! The origin record is UNTRUSTED input: it lives in the user's trash, any app with the files
//! grant can write it, and its content picks the folder a restore renames into. It is bounded
//! before it is parsed, and a record that is missing, oversize or names anything but a plain
//! absolute folder outside the trash is refused — the entry then goes to the home root, as it
//! did before records existed. A refusal is never an error the user sees.
//!
//! OWNERS: @ui
//! STATUS: Functional (RFC-0133)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (`cargo test -p app-host`), the `test_reject_*` set included

extern crate alloc;

use alloc::string::String;
use nexus_vfs_types::{MAX_NAME_LEN, MAX_PATH_LEN};

/// The most items one call takes: one readdir page, so a selection the listing can show is a
/// selection a batch can take whole. Above it the first `BATCH_MAX` are processed and the rest
/// count as failed (`split_batch`).
pub(crate) const BATCH_MAX: usize = 64;
const _: () = assert!(BATCH_MAX == nexus_vfs_types::MAX_ENTRIES_PER_PAGE as usize);

/// The trash folder (one per home; the listing hides it from the aggregates).
pub(crate) const TRASH_DIR: &str = "/Papierkorb";
/// Where the origin records live: one file per trashed entry, named like the entry in the trash.
pub(crate) const ORIGIN_DIR: &str = "/Papierkorb/.origin";
/// Where an entry without a valid origin record is restored to.
pub(crate) const HOME_ROOT: &str = "/";
/// Rounds of the free-name search before the item fails.
pub(crate) const NAME_ROUNDS: u32 = 8;
/// The suffix a clashing name gets before its extension.
const COPY_SUFFIX: &str = " Kopie";
/// The most bytes of an origin record that are read: the folder line, the name line and their
/// two newlines. A longer file's tail (an older, longer record under the same name — the write
/// keeps it) is never looked at; two lines that do not fit are refused.
pub(crate) const ORIGIN_RECORD_MAX: usize = MAX_PATH_LEN + MAX_NAME_LEN + 2;

/// Splits a batch into the items it takes and the number it refuses as failed.
#[must_use]
pub(crate) fn split_batch(paths: &[String]) -> (&[String], usize) {
    if paths.len() > BATCH_MAX {
        (&paths[..BATCH_MAX], paths.len() - BATCH_MAX)
    } else {
        (paths, 0)
    }
}

/// The folder and the name of an absolute path (`"/a/b.txt"` → `("/a", "b.txt")`, `"/b"` →
/// `("/", "b")`); `None` for the root, a relative path, a trailing slash or an empty name.
#[must_use]
pub(crate) fn split_path(path: &str) -> Option<(&str, &str)> {
    if !path.starts_with('/') || path.len() > MAX_PATH_LEN {
        return None;
    }
    let (dir, name) = path.rsplit_once('/')?;
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some((if dir.is_empty() { HOME_ROOT } else { dir }, name))
}

/// Is `dest_dir` the folder `src` itself or a folder inside it? Moving or copying a folder
/// there would put it inside itself; the item fails.
#[must_use]
pub(crate) fn is_self_or_descendant(src: &str, dest_dir: &str) -> bool {
    let src = src.trim_end_matches('/');
    let dest = dest_dir.trim_end_matches('/');
    if src.is_empty() {
        return true; // the root holds everything
    }
    dest == src || dest.strip_prefix(src).is_some_and(|rest| rest.starts_with('/'))
}

/// The first free name for `name` in a folder whose names `taken` answers: the name itself,
/// then " Kopie" before the extension ("a.txt" → "a Kopie.txt"), then " Kopie 2" … up to
/// `NAME_ROUNDS` rounds; `None` when every round is taken or the name would outgrow
/// `MAX_NAME_LEN` (the item fails). A folder and a dot-file have no extension (".bashrc" →
/// ".bashrc Kopie").
#[must_use]
pub(crate) fn unique_name(
    taken: impl Fn(&str) -> bool,
    name: &str,
    is_dir: bool,
) -> Option<String> {
    if !taken(name) {
        return Some(String::from(name));
    }
    let (stem, ext) = split_extension(name, is_dir);
    for round in 1..=NAME_ROUNDS {
        let mut candidate = String::with_capacity(name.len() + 10);
        candidate.push_str(stem);
        candidate.push_str(COPY_SUFFIX);
        if round > 1 {
            candidate.push(' ');
            push_decimal(&mut candidate, round);
        }
        candidate.push_str(ext);
        if candidate.len() > MAX_NAME_LEN {
            return None;
        }
        if !taken(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// `(stem, ".ext")`, or `(name, "")` for a folder, a dot-file and a name without a dot.
fn split_extension(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(at) => name.split_at(at),
    }
}

fn push_decimal(out: &mut String, value: u32) {
    use core::fmt::Write as _;
    let _ = write!(out, "{value}");
}

/// The origin record of a trashed entry: line 1 the folder it came from, line 2 its name there,
/// each newline-terminated.
#[must_use]
pub(crate) fn encode_origin(dir: &str, name: &str) -> String {
    let mut out = String::with_capacity(dir.len() + name.len() + 2);
    out.push_str(dir);
    out.push('\n');
    out.push_str(name);
    out.push('\n');
    out
}

/// A parsed, validated origin record.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Origin<'a> {
    pub(crate) dir: &'a str,
    pub(crate) name: &'a str,
}

/// Parses an origin record — bound first, then the two lines, then the rules: the folder is
/// absolute, has no `.`/`..`/empty component, no control byte, fits `MAX_PATH_LEN` and lies
/// outside the trash; the name is one component that fits `MAX_NAME_LEN`. `None` refuses it.
#[must_use]
pub(crate) fn parse_origin(record: &[u8]) -> Option<Origin<'_>> {
    let head = &record[..record.len().min(ORIGIN_RECORD_MAX)];
    let first = head.iter().position(|&b| b == b'\n')?;
    let rest = &head[first + 1..];
    let second = rest.iter().position(|&b| b == b'\n')?;
    let dir = core::str::from_utf8(&head[..first]).ok()?;
    let name = core::str::from_utf8(&rest[..second]).ok()?;
    (valid_origin_dir(dir) && valid_name(name)).then_some(Origin { dir, name })
}

fn has_control_byte(text: &str) -> bool {
    text.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn valid_origin_dir(dir: &str) -> bool {
    if !dir.starts_with('/') || dir.len() > MAX_PATH_LEN || has_control_byte(dir) {
        return false;
    }
    if dir == HOME_ROOT {
        return true;
    }
    if is_self_or_descendant(TRASH_DIR, dir) {
        return false;
    }
    dir[1..].split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !has_control_byte(name)
}

/// Where a trashed entry is restored to: the folder and name of its record, or — the record
/// missing or refused — the home root under the name it has in the trash.
#[must_use]
pub(crate) fn restore_target<'a>(
    record: Option<&'a [u8]>,
    trash_name: &'a str,
) -> (&'a str, &'a str) {
    match record.and_then(parse_origin) {
        Some(origin) => (origin.dir, origin.name),
        None => (HOME_ROOT, trash_name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn none_taken(_: &str) -> bool {
        false
    }

    #[test]
    fn a_free_name_is_kept() {
        assert_eq!(unique_name(none_taken, "a.txt", false).as_deref(), Some("a.txt"));
    }

    #[test]
    fn a_clash_gets_kopie_before_the_extension_then_a_number() {
        let taken = ["a.txt", "a Kopie.txt", "a Kopie 2.txt"];
        let pick = |n: &str| taken.contains(&n);
        assert_eq!(unique_name(pick, "a.txt", false).as_deref(), Some("a Kopie 3.txt"));
        let pick = |n: &str| n == "a.txt";
        assert_eq!(unique_name(pick, "a.txt", false).as_deref(), Some("a Kopie.txt"));
    }

    #[test]
    fn a_folder_a_dot_file_and_a_bare_name_have_no_extension() {
        let all_first = |n: &str| ["v1.2", ".bashrc", "README"].contains(&n);
        assert_eq!(unique_name(all_first, "v1.2", true).as_deref(), Some("v1.2 Kopie"));
        assert_eq!(unique_name(all_first, ".bashrc", false).as_deref(), Some(".bashrc Kopie"));
        assert_eq!(unique_name(all_first, "README", false).as_deref(), Some("README Kopie"));
    }

    #[test]
    fn the_name_search_stops_after_eight_rounds() {
        assert_eq!(unique_name(|_| true, "a.txt", false), None);
        let long = "x".repeat(MAX_NAME_LEN);
        assert_eq!(unique_name(|n| n == long, &long, false), None);
    }

    #[test]
    fn a_record_round_trips_and_ignores_a_tail() {
        let rec = encode_origin("/Dokumente/Briefe", "Brief.txt");
        let got = parse_origin(rec.as_bytes());
        assert_eq!(got, Some(Origin { dir: "/Dokumente/Briefe", name: "Brief.txt" }));
        let mut longer = rec.clone().into_bytes();
        longer.extend_from_slice(b"stale tail of an older record\n");
        assert_eq!(parse_origin(&longer), got);
        assert_eq!(
            parse_origin(encode_origin("/", "a").as_bytes()),
            Some(Origin { dir: "/", name: "a" })
        );
    }

    #[test]
    fn a_refused_record_restores_to_the_home_root() {
        assert_eq!(restore_target(None, "a.txt"), ("/", "a.txt"));
        assert_eq!(restore_target(Some(b"garbage"), "a.txt"), ("/", "a.txt"));
        let rec = encode_origin("/Bilder", "b.png");
        assert_eq!(restore_target(Some(rec.as_bytes()), "b Kopie.png"), ("/Bilder", "b.png"));
    }

    #[test]
    fn test_reject_origin_relative() {
        assert_eq!(parse_origin(b"Dokumente\na.txt\n"), None);
        assert_eq!(parse_origin(b"\na.txt\n"), None);
    }

    #[test]
    fn test_reject_origin_dotdot() {
        assert_eq!(parse_origin(b"/Dokumente/../etc\na.txt\n"), None);
        assert_eq!(parse_origin(b"/Dokumente/./x\na.txt\n"), None);
        assert_eq!(parse_origin(b"/Dokumente//x\na.txt\n"), None);
        assert_eq!(parse_origin(b"/Dokumente\n..\n"), None);
        assert_eq!(parse_origin(b"/Dokumente\na/b\n"), None);
    }

    #[test]
    fn test_reject_origin_oversize() {
        let mut big = Vec::from(&b"/"[..]);
        big.extend(core::iter::repeat_n(b'x', MAX_PATH_LEN + 8));
        big.extend_from_slice(b"\na.txt\n");
        assert_eq!(parse_origin(&big), None);
        let name = "n".repeat(MAX_NAME_LEN + 1);
        assert_eq!(parse_origin(encode_origin("/D", &name).as_bytes()), None);
        assert_eq!(parse_origin(b"/D\na.txt"), None, "the second newline is required");
    }

    #[test]
    fn test_reject_origin_control_byte() {
        assert_eq!(parse_origin(b"/Doku\x1bmente\na.txt\n"), None);
        assert_eq!(parse_origin(b"/Dokumente\na\x7f.txt\n"), None);
        assert_eq!(parse_origin(b"/Dokumente\na\r.txt\n"), None);
        assert_eq!(parse_origin(b"/Dok\xffumente\na.txt\n"), None, "not UTF-8");
    }

    #[test]
    fn test_reject_origin_inside_trash() {
        assert_eq!(parse_origin(b"/Papierkorb\na.txt\n"), None);
        assert_eq!(parse_origin(encode_origin(ORIGIN_DIR, "a.txt").as_bytes()), None);
        assert_eq!(parse_origin(encode_origin(TRASH_DIR, "a.txt").as_bytes()), None);
        assert!(
            parse_origin(b"/Papierkorbinhalt\na.txt\n").is_some(),
            "a sibling name is no trash"
        );
    }

    #[test]
    fn test_reject_move_into_self_or_descendant() {
        assert!(is_self_or_descendant("/A", "/A"));
        assert!(is_self_or_descendant("/A", "/A/B/C"));
        assert!(is_self_or_descendant("/A/", "/A/B"));
        assert!(!is_self_or_descendant("/A", "/AB"));
        assert!(!is_self_or_descendant("/A/B", "/A"));
        assert!(is_self_or_descendant("/", "/A"));
    }

    #[test]
    fn test_reject_batch_over_max_counts_the_rest_failed() {
        let many: Vec<String> = (0..BATCH_MAX + 5).map(|i| alloc::format!("/f{i}")).collect();
        let (taken, refused) = split_batch(&many);
        assert_eq!(taken.len(), BATCH_MAX);
        assert_eq!(refused, 5);
        assert_eq!(taken[0], "/f0");
        let few = &many[..3];
        assert_eq!(split_batch(few), (few, 0));
    }

    #[test]
    fn a_path_splits_into_folder_and_name() {
        assert_eq!(split_path("/a/b.txt"), Some(("/a", "b.txt")));
        assert_eq!(split_path("/b"), Some(("/", "b")));
        assert_eq!(split_path("/"), None);
        assert_eq!(split_path("b"), None);
        assert_eq!(split_path("/a/"), None);
        assert_eq!(split_path("/a/.."), None);
    }
}
