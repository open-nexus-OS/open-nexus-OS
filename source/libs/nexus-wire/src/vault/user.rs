// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The vault's wire, part 2 (RFC-0138): the login password, the grant a proof gives, an item's
//! `reveal` part and the list of items. The same `KS` wire, the same answer shape as part 1.
//!
//! A password is in one request frame and nowhere else on this wire; a grant is as good as the
//! password for 30 seconds. So the types that carry either have no `Debug`, a grant has no `==`
//! (the vault compares it in constant time), and nothing here formats a field.

use super::{
    MAGIC0, MAGIC1, MAX_LABEL_LEN, MAX_REVEAL_LEN, OP_ITEM_LIST, OP_ITEM_REVEAL, OP_LOGIN_CHECK,
    OP_PROVE, OP_USER_SET, OP_USER_STATE, VERSION,
};
use crate::codec::{self, Reader, Writer};

/// Longest user name in bytes; never empty.
pub const MAX_USER_LEN: usize = 64;
/// Longest password in bytes; never empty.
pub const MAX_PASSWORD_LEN: usize = 128;
/// Shortest password `USER_SET` takes.
pub const MIN_NEW_PASSWORD_LEN: usize = 6;
/// Length of a grant.
pub const GRANT_LEN: usize = 16;
/// Most entries in one `ITEM_LIST` answer.
pub const LIST_MAX: usize = 16;

/// What an entry's length byte counts at least: the id, the kind, the flags, the label's length.
const ENTRY_HEAD: usize = 4 + 1 + 1 + 1;
/// Length of the largest `ITEM_LIST` answer value.
pub const LIST_VALUE_MAX_LEN: usize = 1 + 1 + LIST_MAX * (1 + ENTRY_HEAD + MAX_LABEL_LEN);
/// Length of the largest `ITEM_REVEAL` answer value.
pub const REVEAL_VALUE_MAX_LEN: usize = 1 + MAX_REVEAL_LEN;
/// Length of the `USER_STATE` answer value.
pub const STATE_VALUE_LEN: usize = 1 + 4;

/// Length of the largest `PROVE` request; no request of part 2 is longer.
pub const PROVE_MAX_LEN: usize = 4 + 1 + 1 + MAX_USER_LEN + 1 + MAX_PASSWORD_LEN;
/// Length of the largest `USER_SET` request.
pub const USER_SET_MAX_LEN: usize = 4 + GRANT_LEN + 1 + MAX_PASSWORD_LEN;
/// Length of the largest `LOGIN_CHECK` request.
pub const LOGIN_CHECK_MAX_LEN: usize = 4 + 1 + MAX_USER_LEN + GRANT_LEN + 8;
/// Length of the largest `USER_STATE` request.
pub const USER_STATE_MAX_LEN: usize = 4 + 1 + MAX_USER_LEN;
/// Length of an `ITEM_REVEAL` request.
pub const REVEAL_REQ_LEN: usize = 4 + 4 + GRANT_LEN;

/// The entry's item has a `use` part.
pub const ENTRY_HAS_USE: u8 = 1;
/// The entry's item has a `reveal` part.
pub const ENTRY_HAS_REVEAL: u8 = 2;
/// The `reveal` part is sealed under the user's key (seal 3).
pub const ENTRY_UNDER_PASSWORD: u8 = 4;
/// The item's owner is the active user; clear = the item has no owner and is shown to nobody.
pub const ENTRY_OWNED: u8 = 8;

/// What a right password gives: 16 random bytes for one use within 30 seconds, bound to who
/// proved, for whom and what for. All zero = none.
#[derive(Clone, Copy)]
pub struct Grant([u8; GRANT_LEN]);

impl Grant {
    /// No grant.
    pub const NONE: Self = Self([0; GRANT_LEN]);

    /// The grant of these bytes.
    #[must_use]
    pub const fn new(bytes: [u8; GRANT_LEN]) -> Self {
        Self(bytes)
    }

    /// Its bytes, for the wire and for a comparison in constant time.
    #[must_use]
    pub const fn bytes(&self) -> &[u8; GRANT_LEN] {
        &self.0
    }

    /// True for [`Grant::NONE`].
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.0.iter().fold(0, |all, byte| all | byte) == 0
    }

    /// Overwrites the bytes: whoever used a grant keeps none.
    pub fn wipe(&mut self) {
        self.0 = core::hint::black_box([0; GRANT_LEN]);
    }

    /// Reads a grant at `r`.
    pub(crate) fn take(r: &mut Reader<'_>) -> Option<Self> {
        let mut bytes = [0; GRANT_LEN];
        bytes.copy_from_slice(r.take_bytes(GRANT_LEN)?);
        Some(Self(bytes))
    }
}

/// What a proof is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Start this user's session (`sessiond` checks the grant).
    Login,
    /// Show an item's `reveal` part, or change the password. The active user only.
    Reveal,
}

impl Purpose {
    const fn to_wire(self) -> u8 {
        match self {
            Self::Login => 1,
            Self::Reveal => 2,
        }
    }

    const fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Login),
            2 => Some(Self::Reveal),
            _ => None,
        }
    }
}

/// Whether a user has a login password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserState {
    /// None: the mounted store said so.
    None,
    /// One is set.
    Set,
    /// There was one and no copy of it opens: nobody logs in as this user.
    Damaged,
}

/// A `PROVE` request. Without `Debug`: it carries the password.
pub struct Prove<'a> {
    /// What the grant is for.
    pub purpose: Purpose,
    /// Whose password, at most [`MAX_USER_LEN`] bytes; empty = the active user's, whom the vault
    /// knows and an app need not.
    pub user: &'a [u8],
    /// What was typed, 1..=[`MAX_PASSWORD_LEN`] bytes.
    pub password: &'a [u8],
}

/// A `USER_SET` request for the active user. Without `Debug`: it carries the new password.
pub struct UserSet<'a> {
    /// A reveal grant when a password is set, [`Grant::NONE`] for the first one.
    pub grant: Grant,
    /// The new password, [`MIN_NEW_PASSWORD_LEN`]..=[`MAX_PASSWORD_LEN`] bytes; empty = remove it.
    pub new: &'a [u8],
}

/// A `LOGIN_CHECK` request (`sessiond` alone).
pub struct LoginCheck<'a> {
    /// Who logs in, 1..=[`MAX_USER_LEN`] bytes.
    pub user: &'a [u8],
    /// What the login request carried.
    pub grant: Grant,
    /// The kernel's sender id of the login request: the one the grant was made for.
    pub prover: u64,
}

/// One item of an `ITEM_LIST` answer. Without `Debug`: the label says what the item opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListEntry<'a> {
    /// The item.
    pub id: u32,
    /// What it is, never 0.
    pub kind: u8,
    /// `ENTRY_*`.
    pub flags: u8,
    /// What a person calls it, 1..=[`MAX_LABEL_LEN`] bytes.
    pub label: &'a [u8],
}

fn request<'a>(op: u8, out: &'a mut [u8]) -> Option<Writer<'a>> {
    let mut w = Writer::new(out);
    codec::put_hdr(&mut w, MAGIC0, MAGIC1, VERSION, op)?;
    Some(w)
}

fn opened(op: u8, frame: &[u8]) -> Option<Reader<'_>> {
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, op)?;
    Some(r)
}

/// `[K, S, 1, 23, user_len:u8, user]`; an empty name asks for the active user. `None` for a name
/// out of its bound or a buffer too short.
pub fn encode_user_state(user: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut w = request(OP_USER_STATE, out)?;
    w.put_len8_bytes(user, 0, MAX_USER_LEN)?;
    Some(w.pos())
}

/// Decodes a `USER_STATE` request to the user's name (empty = the active user).
pub fn decode_user_state(frame: &[u8]) -> Option<&[u8]> {
    let mut r = opened(OP_USER_STATE, frame)?;
    let user = r.take_len8_bytes(0, MAX_USER_LEN)?;
    r.finish_exact()?;
    Some(user)
}

/// `[K, S, 1, 24, grant[16], new_len:u8, new]`. `None` for a new password of 1..=5 bytes too.
pub fn encode_user_set(req: &UserSet<'_>, out: &mut [u8]) -> Option<usize> {
    if !new_password_fits(req.new) {
        return None;
    }
    let mut w = request(OP_USER_SET, out)?;
    w.put_bytes(req.grant.bytes())?;
    w.put_len8_bytes(req.new, 0, MAX_PASSWORD_LEN)?;
    Some(w.pos())
}

/// Decodes a `USER_SET` request; its new password borrows the frame.
pub fn decode_user_set(frame: &[u8]) -> Option<UserSet<'_>> {
    let mut r = opened(OP_USER_SET, frame)?;
    let grant = Grant::take(&mut r)?;
    let new = r.take_len8_bytes(0, MAX_PASSWORD_LEN)?;
    r.finish_exact()?;
    new_password_fits(new).then_some(UserSet { grant, new })
}

/// True for no new password (remove) or one of a length `USER_SET` takes.
fn new_password_fits(new: &[u8]) -> bool {
    new.is_empty() || (MIN_NEW_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&new.len())
}

/// `[K, S, 1, 25, purpose:u8, user_len:u8, user, pw_len:u8, pw]`.
pub fn encode_prove(req: &Prove<'_>, out: &mut [u8]) -> Option<usize> {
    let mut w = request(OP_PROVE, out)?;
    w.put_u8(req.purpose.to_wire())?;
    w.put_len8_bytes(req.user, 0, MAX_USER_LEN)?;
    w.put_len8_bytes(req.password, 1, MAX_PASSWORD_LEN)?;
    Some(w.pos())
}

/// Decodes a `PROVE` request; its fields borrow the frame.
pub fn decode_prove(frame: &[u8]) -> Option<Prove<'_>> {
    let mut r = opened(OP_PROVE, frame)?;
    let purpose = Purpose::from_wire(r.take_u8()?)?;
    let user = r.take_len8_bytes(0, MAX_USER_LEN)?;
    let password = r.take_len8_bytes(1, MAX_PASSWORD_LEN)?;
    r.finish_exact()?;
    Some(Prove { purpose, user, password })
}

/// `[K, S, 1, 26, id:u32le, grant[16]]`.
pub fn encode_item_reveal(id: u32, grant: &Grant, out: &mut [u8]) -> Option<usize> {
    let mut w = request(OP_ITEM_REVEAL, out)?;
    w.put_u32le(id)?;
    w.put_bytes(grant.bytes())?;
    Some(w.pos())
}

/// Decodes an `ITEM_REVEAL` request to `(id, grant)`.
pub fn decode_item_reveal(frame: &[u8]) -> Option<(u32, Grant)> {
    let mut r = opened(OP_ITEM_REVEAL, frame)?;
    let id = r.take_u32le()?;
    let grant = Grant::take(&mut r)?;
    r.finish_exact()?;
    Some((id, grant))
}

/// `[K, S, 1, 27, user_len:u8, user, grant[16], prover:u64le]`.
pub fn encode_login_check(req: &LoginCheck<'_>, out: &mut [u8]) -> Option<usize> {
    let mut w = request(OP_LOGIN_CHECK, out)?;
    w.put_len8_bytes(req.user, 1, MAX_USER_LEN)?;
    w.put_bytes(req.grant.bytes())?;
    w.put_u64le(req.prover)?;
    Some(w.pos())
}

/// Decodes a `LOGIN_CHECK` request; the name borrows the frame.
pub fn decode_login_check(frame: &[u8]) -> Option<LoginCheck<'_>> {
    let mut r = opened(OP_LOGIN_CHECK, frame)?;
    let user = r.take_len8_bytes(1, MAX_USER_LEN)?;
    let grant = Grant::take(&mut r)?;
    let prover = r.take_u64le()?;
    r.finish_exact()?;
    Some(LoginCheck { user, grant, prover })
}

crate::frames! {
    protocol(magic0 = MAGIC0, magic1 = MAGIC1, version = VERSION);

    /// `ITEM_LIST` request: `[K, S, 1, 28, after:u32le]`, the items above this id (0 = all).
    request fixed encode_item_list / decode_item_list (op = OP_ITEM_LIST) {
        after: u32le,
    }
}

/// The value of a `USER_STATE` answer: `state:u8, wait_s:u32le`, the seconds until the next
/// attempt is taken.
#[must_use]
pub fn encode_state_value(state: UserState, wait_s: u32) -> [u8; STATE_VALUE_LEN] {
    let state = match state {
        UserState::None => 0,
        UserState::Set => 1,
        UserState::Damaged => 2,
    };
    let wait = wait_s.to_le_bytes();
    [state, wait[0], wait[1], wait[2], wait[3]]
}

/// Decodes the value of a `USER_STATE` answer to `(state, wait_s)`.
pub fn decode_state_value(value: &[u8]) -> Option<(UserState, u32)> {
    let mut r = Reader::new(value);
    let state = match r.take_u8()? {
        0 => UserState::None,
        1 => UserState::Set,
        2 => UserState::Damaged,
        _ => return None,
    };
    let wait_s = r.take_u32le()?;
    r.finish_exact()?;
    Some((state, wait_s))
}

/// Decodes the value of a `PROVE` answer `STATUS_OK`: the grant, never [`Grant::NONE`].
pub fn decode_grant_value(value: &[u8]) -> Option<Grant> {
    let mut r = Reader::new(value);
    let grant = Grant::take(&mut r)?;
    r.finish_exact()?;
    (!grant.is_none()).then_some(grant)
}

/// Decodes the value of a `PROVE` answer `STATUS_WRONG` or `STATUS_WAIT`: `wait_s:u32le`.
pub fn decode_wait_value(value: &[u8]) -> Option<u32> {
    let mut r = Reader::new(value);
    let wait_s = r.take_u32le()?;
    r.finish_exact()?;
    Some(wait_s)
}

/// Decodes the value of a `USER_SET` answer: false = the store keeps nothing, the password lives
/// until the next start.
pub fn decode_persisted_value(value: &[u8]) -> Option<bool> {
    match value {
        [0] => Some(false),
        [1] => Some(true),
        _ => None,
    }
}

/// Writes the value of an `ITEM_REVEAL` answer, `kind:u8, reveal bytes`, and returns its length.
pub fn encode_reveal_value(kind: u8, reveal: &[u8], out: &mut [u8]) -> Option<usize> {
    if reveal.is_empty() || reveal.len() > MAX_REVEAL_LEN {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_nz_u8(kind)?;
    w.put_bytes(reveal)?;
    Some(w.pos())
}

/// Decodes the value of an `ITEM_REVEAL` answer to `(kind, reveal bytes)`.
pub fn decode_reveal_value(value: &[u8]) -> Option<(u8, &[u8])> {
    let mut r = Reader::new(value);
    let kind = r.take_nz_u8()?;
    let rest = r.remaining();
    if rest == 0 || rest > MAX_REVEAL_LEN {
        return None;
    }
    Some((kind, r.take_bytes(rest)?))
}

/// Writes the value of an `ITEM_LIST` answer, `more:u8, n:u8, entry * n`, an entry
/// `len:u8, id:u32le, kind:u8, flags:u8, label_len:u8, label` whose `len` counts what follows it.
/// `None` for more than [`LIST_MAX`] entries or a field out of its bound.
pub fn encode_list_value(more: bool, entries: &[ListEntry<'_>], out: &mut [u8]) -> Option<usize> {
    if entries.len() > LIST_MAX {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_u8(u8::from(more))?;
    w.put_u8(entries.len() as u8)?;
    for entry in entries {
        if entry.label.len() > MAX_LABEL_LEN {
            return None;
        }
        w.put_u8((ENTRY_HEAD + entry.label.len()) as u8)?;
        w.put_u32le(entry.id)?;
        w.put_nz_u8(entry.kind)?;
        w.put_u8(entry.flags)?;
        w.put_len8_bytes(entry.label, 1, MAX_LABEL_LEN)?;
    }
    Some(w.pos())
}

/// Decodes the value of an `ITEM_LIST` answer to `(more, entries)`. The whole value is checked
/// here; what an entry holds behind its label is skipped (a later version's fields).
pub fn decode_list_value(value: &[u8]) -> Option<(bool, impl Iterator<Item = ListEntry<'_>>)> {
    let mut r = Reader::new(value);
    let more = match r.take_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let count = usize::from(r.take_u8()?);
    if count > LIST_MAX {
        return None;
    }
    let mut check = Reader::new(value.get(r.pos()..)?);
    for _ in 0..count {
        take_entry(&mut check)?;
    }
    check.finish_exact()?;
    Some((more, (0..count).map_while(move |_| take_entry(&mut r))))
}

fn take_entry<'a>(r: &mut Reader<'a>) -> Option<ListEntry<'a>> {
    let mut entry = Reader::new(r.take_len8_bytes(ENTRY_HEAD + 1, usize::from(u8::MAX))?);
    let id = entry.take_u32le()?;
    let kind = entry.take_nz_u8()?;
    let flags = entry.take_u8()?;
    let label = entry.take_len8_bytes(1, MAX_LABEL_LEN)?;
    Some(ListEntry { id, kind, flags, label })
}

#[cfg(test)]
mod tests;
