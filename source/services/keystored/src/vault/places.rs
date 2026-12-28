// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Where the vault's records lie in the state store (RFC-0138 part 1) and how all of
//!   them are found, whatever the store's answers can carry — pure, no store in here
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: The paths are the stored form (stable)
//! TEST_COVERAGE: Unit tests below (paths, foreign names, a store that cuts its answers)
//!
//! INVARIANTS:
//!   - `find` returns every id: the store cuts a long list without saying so (its answer has a
//!     fixed size), so an answer as long as was asked for is never taken as the whole.
//!   - A path that is not exactly one item's is no item.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use super::credential::{Slot, UserId};

/// Every item of the vault lies under this.
pub const PREFIX: &str = "/state/keystore/vault/";
/// The id counter's record.
pub const NEXT_PATH: &str = "/state/keystore/vault/next";

const DIGITS: usize = 8;
const HEX: &[u8; 16] = b"0123456789abcdef";
/// How many paths one question asks for: their answer is far below what the store's one can
/// carry (512 bytes, an item's path and its length are 32).
pub const ASKED: u16 = 8;

/// Every user's records lie under this (RFC-0138 part 2), each user's in a folder of his own.
pub const USER_PREFIX: &str = "/state/keystore/user/";

/// One of a user's records: `<USER_PREFIX><32 hex digits of SHA-256(user)>/cred.a`, `cred.b`
/// or `tries`. The name itself is in no path.
#[must_use]
pub fn user_path(user: &UserId, slot: Slot) -> String {
    let name = match slot {
        Slot::CredA => "/cred.a",
        Slot::CredB => "/cred.b",
        Slot::Tries => "/tries",
    };
    let folder = user.folder();
    let mut path = String::with_capacity(USER_PREFIX.len() + 2 * folder.len() + name.len());
    path.push_str(USER_PREFIX);
    for byte in folder {
        path.push(char::from(HEX[usize::from(byte >> 4)]));
        path.push(char::from(HEX[usize::from(byte & 0xF)]));
    }
    path.push_str(name);
    path
}

/// The record of item `id`: its number as 8 hex digits.
#[must_use]
pub fn item_path(id: u32) -> String {
    let mut path = String::with_capacity(PREFIX.len() + DIGITS);
    path.push_str(PREFIX);
    for digit in (0..DIGITS).rev() {
        path.push(char::from(HEX[(id >> (4 * digit) & 0xF) as usize]));
    }
    path
}

/// The item a path belongs to; `None` for the counter and for anything else.
#[must_use]
pub fn item_of(path: &str) -> Option<u32> {
    let digits = path.strip_prefix(PREFIX)?;
    let known = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if digits.len() != DIGITS || !digits.bytes().all(known) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Every item's id. `list` asks the store for at most so many paths that start with a prefix; an
/// answer that is full is asked again digit by digit.
pub fn find<E>(mut list: impl FnMut(&str, u16) -> Result<Vec<String>, E>) -> Result<Vec<u32>, E> {
    let mut found = Vec::new();
    let mut open = Vec::new();
    open.push(String::from(PREFIX));
    while let Some(prefix) = open.pop() {
        let paths = list(&prefix, ASKED)?;
        let whole = paths.len() < usize::from(ASKED);
        if whole || prefix.len() >= PREFIX.len() + DIGITS {
            found.extend(paths.iter().filter_map(|path| item_of(path)));
            continue;
        }
        for digit in HEX {
            let mut deeper = prefix.clone();
            deeper.push(char::from(*digit));
            open.push(deeper);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeSet;

    /// The store's own answer: at most what was asked for, and at most 512 bytes.
    fn store(paths: &BTreeSet<String>, prefix: &str, limit: u16) -> Vec<String> {
        let mut bytes = 15;
        let mut out = Vec::new();
        for path in paths.iter().filter(|path| path.starts_with(prefix)).take(limit.into()) {
            bytes += 2 + path.len();
            if bytes > 512 {
                break;
            }
            out.push(path.clone());
        }
        out
    }

    fn found(ids: impl Iterator<Item = u32>) -> (Vec<u32>, usize) {
        let mut paths: BTreeSet<String> = ids.map(item_path).collect();
        paths.insert(String::from(NEXT_PATH));
        let mut asked = 0;
        let mut found = find(|prefix, limit| {
            asked += 1;
            Ok::<_, ()>(store(&paths, prefix, limit))
        })
        .unwrap();
        found.sort_unstable();
        (found, asked)
    }

    #[test]
    fn a_path_and_its_item() {
        assert_eq!(item_path(0x1A2B), "/state/keystore/vault/00001a2b");
        for id in [0, 1, 0xFFFF_FFFF] {
            assert_eq!(item_of(&item_path(id)), Some(id));
        }
    }

    #[test]
    fn a_users_records_lie_in_his_own_folder_and_are_no_item() {
        let ada = UserId::of(b"synthetic-user");
        let a = user_path(&ada, Slot::CredA);
        assert_eq!(a.len(), USER_PREFIX.len() + 32 + "/cred.a".len());
        assert!(a.starts_with("/state/keystore/user/") && a.ends_with("/cred.a"));
        assert!(user_path(&ada, Slot::CredB).ends_with("/cred.b"));
        assert!(user_path(&ada, Slot::Tries).ends_with("/tries"));
        assert_eq!(a[..a.len() - 7], user_path(&ada, Slot::Tries)[..a.len() - 7]);
        assert_ne!(a, user_path(&UserId::of(b"bob"), Slot::CredA));
        assert!(!a.contains("synthetic") && item_of(&a).is_none() && !a.starts_with(PREFIX));
    }

    #[test]
    fn test_reject_names_that_are_no_item() {
        for path in [
            NEXT_PATH,
            PREFIX,
            "/state/keystore/vault/0000001",
            "/state/keystore/vault/000000001",
            "/state/keystore/vault/0000001G",
            "/state/keystore/vault/0000001A",
            "/state/keystore/vault/+0000001",
            "/state/keystore/00000001",
        ] {
            assert_eq!(item_of(path), None, "{path}");
        }
    }

    #[test]
    fn every_item_is_found_however_the_store_cuts() {
        assert_eq!(found(core::iter::empty()), (Vec::new(), 1));
        assert_eq!(found(1..7), ((1..7).collect(), 1), "a few cost one question");
        let (many, asked) = found(1..257);
        assert_eq!(many, (1..257).collect::<Vec<_>>());
        assert!(asked < 400, "{asked}");
        let spread = [0, 1, 2, 3, 4, 5, 6, 7, 8, 0x8000_0000, 0xABCD_EF01, 0xFFFF_FFFF];
        assert_eq!(found(spread.into_iter()).0, spread);
    }

    #[test]
    fn a_store_that_refuses_is_said() {
        assert_eq!(find(|_, _| Err::<Vec<String>, _>(7)), Err(7));
    }
}
