// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The login password's operations (RFC-0138 part 2): whether a user has one, the
//!   proof that gives a grant, setting, changing and removing it, and sessiond's login check
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the wire is `nexus_wire::vault::user`)
//! TEST_COVERAGE: tests/vault_user_contract.rs (every reject by its name, the canary),
//!   tests/vault_user_cut.rs (`user_set` cut after every single write, then reopened)
//!
//! PUBLIC API:
//!   - ProofHost: the clock, the derivation and its memory, the lines — beyond `Host`
//!   - Line: what keystored says about passwords (numbers only)
//!   - Vault::{user_state, prove, user_set, login_check}
//!   - Vault::{session_changed, grant_deadline, expire}: the grants' other ends
//!
//! THE ORDER OF A PROOF (each step refuses before the next one costs anything):
//!   the right -> reveal only for the active user -> the credential, from a store that
//!   answered -> the wait (nothing derived) -> the device's secret -> the derivation's memory
//!   (not to be had: UNAVAILABLE, nothing counted) -> the attempt WRITTEN (fails: UNAVAILABLE,
//!   nothing derived) -> the derivation -> wrong: the wait begins; right: the count is 0, the
//!   user's parts move to seal 3, the grant is made.
//!
//! THE ORDER OF WRITES IN `user_set` (a cut after any single one leaves a user who logs in):
//!   set, change: copy `a`, copy `b`, the checkpoint — done only when the checkpoint said so.
//!     `a` alone is the new password; `a` new beside `b` old: the higher `gen` wins.
//!   remove: every reveal part of the user back to seal 1 (each on the disk, none left under
//!     seal 3), THEN copy `a` deleted, copy `b`, the attempts, the checkpoint. One copy left
//!     is healed back to "set" by the next read; the parts open under either seal.
//!
//! INVARIANTS:
//!   - The password is borrowed from the request frame and handed to `ProofHost::stretch`;
//!     nothing here copies, compares, hashes or measures it. Every key derived from it is
//!     `Zeroizing` and gone on every return.
//!   - "No password" is the store's positive answer for both copies, with no item of the user
//!     under seal 3, and the copies asked again after the items were read (a shelf that lost
//!     its disk on the way answers with what it has).
//!   - Who asks is `sender`, the kernel's id. `login_check`'s `prover` is a field only the
//!     holder of `vault.login` may fill.
//!   - No error, line or counter carries a user, a label or a length of a password.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

use core::fmt;

use nexus_wire::vault::user::{
    Grant, LoginCheck, Prove, Purpose, UserSet, UserState, GRANT_LEN, MAX_PASSWORD_LEN,
    MAX_USER_LEN, MIN_NEW_PASSWORD_LEN,
};
use zeroize::Zeroizing;

use super::attempts;
use super::credential::{
    self, Copy as Stored, Credential, DeviceSecret, Fresh, Judged, Slot, Stores, UserId, UserKey,
    UserShelf, USER_KEY_LEN, USER_LABEL,
};
use super::kdf::{self, Params, KEY_LEN, SALT_LEN};
use super::reveal::{self, To};
use super::seal::NONCE_LEN;
use super::{admit, Host, Vault, VaultError};

/// policyd capability for `user_state` and `prove`.
pub const CAP_PROVE: &str = "vault.prove";
/// policyd capability for `login_check` (sessiond alone).
pub const CAP_LOGIN: &str = "vault.login";
/// policyd capability for `user_set`.
pub const CAP_CREDENTIAL: &str = "vault.credential";

/// What the password's operations need from the system beyond [`Host`].
pub trait ProofHost: Host {
    /// The kernel's clock in nanoseconds; it never goes back.
    fn now_ns(&mut self) -> u64;
    /// Reserves the memory of one derivation with `params`; false = it cannot be had. A
    /// reservation that is not used ends with the request.
    fn reserve(&mut self, params: Params) -> bool;
    /// Argon2id of `password` under `salt` over the reserved memory, which is wiped and given
    /// back. `None` without a reservation for `params`.
    fn stretch(
        &mut self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: Params,
    ) -> Option<Zeroizing<[u8; KEY_LEN]>>;
    /// Says a line.
    fn say(&mut self, line: Line);
}

/// A line about passwords. Numbers only: no user, no label, no length of a password.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Line {
    /// A first password was set, with these parameters; `ms` is its derivation's time.
    PasswordSet {
        /// Argon2id memory in KiB.
        m_kib: u32,
        /// Argon2id passes.
        t: u8,
        /// Milliseconds of the derivation that made the wrap.
        ms: u32,
    },
    /// The password was changed.
    PasswordChanged {
        /// Argon2id memory in KiB.
        m_kib: u32,
        /// Argon2id passes.
        t: u8,
        /// Milliseconds of the derivation that made the wrap.
        ms: u32,
    },
    /// The password was removed.
    PasswordRemoved,
    /// A wait began.
    Wait {
        /// Its seconds.
        s: u32,
    },
    /// One copy of a credential was written anew from the other.
    Healed,
    /// A user's credential is damaged (said once per start).
    Damaged,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `kept=1`: a password is only ever set, changed or removed on the disk, in both of
        // its regions.
        let changed = |f: &mut fmt::Formatter<'_>, what: &str, m_kib: u32, t: u8, ms: u32| {
            write!(f, "keystored: user password {what} (m_kib={m_kib} t={t} ms={ms} kept=1)")
        };
        match *self {
            Self::PasswordSet { m_kib, t, ms } => changed(f, "set", m_kib, t, ms),
            Self::PasswordChanged { m_kib, t, ms } => changed(f, "changed", m_kib, t, ms),
            Self::PasswordRemoved => changed(f, "removed", 0, 0, 0),
            Self::Wait { s } => write!(f, "keystored: user wait (s={s})"),
            Self::Healed => f.write_str("keystored: credential healed"),
            Self::Damaged => f.write_str("keystored: credential damaged"),
        }
    }
}

/// What a user has.
enum Has {
    /// No password: the store said so.
    None,
    /// A password.
    Set(Credential),
    /// There was one and no copy of it is a credential.
    Damaged,
}

impl Vault {
    /// Whether `user` (empty = the active one) has a login password, and the seconds until his
    /// next attempt is taken. Needs `vault.prove`.
    pub fn user_state(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        user: &[u8],
    ) -> Result<(UserState, u32), VaultError> {
        let out = self.state(host, store, sender, active_user, user);
        self.count(out.as_ref().err());
        out
    }

    /// Proves the password of `req.user` (empty = the active one) and gives a grant for
    /// `req.purpose`, bound to `sender`. Needs `vault.prove`; a reveal grant only for the active
    /// user. A user without a password is `NotFound`.
    pub fn prove(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        req: &Prove<'_>,
    ) -> Result<Grant, VaultError> {
        let out = self.proof(host, store, sender, active_user, req);
        self.count(out.as_ref().err());
        out
    }

    /// Sets, changes (with a reveal grant of `sender`) or removes (an empty new one, with such
    /// a grant) the active user's password. Needs `vault.credential`. `Ok` only when both
    /// copies are in both regions of the disk; every grant of the user ends.
    pub fn user_set(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        req: &UserSet<'_>,
    ) -> Result<(), VaultError> {
        let out = self.set(host, store, sender, active_user, req);
        self.count(out.as_ref().err());
        out
    }

    /// sessiond's question before a session starts: `Ok` when the user has no password and
    /// the request carries no grant, or the grant is a login grant made for this user and for
    /// `req.prover`. Needs `vault.login`.
    pub fn login_check(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        req: &LoginCheck<'_>,
    ) -> Result<(), VaultError> {
        let out = self.login(host, store, sender, req);
        self.count(out.as_ref().err());
        out
    }

    /// The active user changed: every reveal grant ends.
    pub fn session_changed(&mut self) {
        self.grants.end_reveal();
    }

    /// When the oldest living grant ends, on the kernel's clock; `None` while none lives.
    #[must_use]
    pub fn grant_deadline(&self) -> Option<u64> {
        self.grants.next_end()
    }

    /// Ends every grant that is 30 seconds old at `now_ns` (the loop's deadline).
    pub fn expire(&mut self, now_ns: u64) {
        self.grants.expire(now_ns);
    }

    /// How many grants live.
    #[must_use]
    pub fn grants_alive(&self) -> usize {
        self.grants.alive()
    }

    fn state(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        user: &[u8],
    ) -> Result<(UserState, u32), VaultError> {
        admit(host, sender, CAP_PROVE)?;
        let user = meant(user, active_user)?;
        let id = UserId::of(user);
        match has(&mut self.damaged_said, host, store, user, &id)? {
            Has::None => Ok((UserState::None, 0)),
            Has::Damaged => Ok((UserState::Damaged, 0)),
            Has::Set(_) => {
                let failed = attempts::failed(store, &id)?;
                Ok((UserState::Set, self.wait_left(host, &id, failed)))
            }
        }
    }

    /// The seconds left of `id`'s wait; a wait that begins with this look is said.
    fn wait_left(&mut self, host: &mut dyn ProofHost, id: &UserId, failed: u8) -> u32 {
        let now_ns = host.now_ns();
        let (left, begun) = self.waits.left(id, failed, now_ns);
        if begun {
            host.say(Line::Wait { s: left });
        }
        left
    }

    fn proof(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        req: &Prove<'_>,
    ) -> Result<Grant, VaultError> {
        admit(host, sender, CAP_PROVE)?;
        let user = meant(req.user, active_user)?;
        if req.password.is_empty() || req.password.len() > MAX_PASSWORD_LEN {
            return Err(VaultError::Malformed);
        }
        if req.purpose == Purpose::Reveal && user != active_user {
            return Err(VaultError::Deny);
        }
        let id = UserId::of(user);
        let credential = match has(&mut self.damaged_said, host, store, user, &id)? {
            Has::None => return Err(VaultError::NotFound),
            Has::Damaged => return Err(VaultError::Damaged),
            Has::Set(credential) => credential,
        };
        let failed = attempts::failed(store, &id)?;
        let wait_s = self.wait_left(host, &id, failed);
        if wait_s > 0 {
            return Err(VaultError::Wait { wait_s });
        }
        // Whatever can refuse without the password comes before the attempt is counted.
        let device = device_secret(host)?;
        if !host.reserve(credential.params()) {
            return Err(VaultError::Unavailable);
        }
        // The attempt is paid before it is tried: a cut from here on never gives it back.
        let counted = failed.saturating_add(1);
        store.set_slot(&id, Slot::Tries, &credential::encode_tries(counted))?;
        let stretched = host
            .stretch(req.password, credential.salt(), credential.params())
            .ok_or(VaultError::Unavailable)?;
        let Some(user_key) = credential.open(user, &stretched, &device) else {
            let now_ns = host.now_ns();
            let wait_s = self.waits.begin(&id, counted, now_ns);
            if wait_s > 0 {
                host.say(Line::Wait { s: wait_s });
            }
            return Err(VaultError::Wrong { wait_s });
        };
        drop(stretched);

        // Right. A count that cannot be set back stays too high, which is the safe side.
        let _ = store.set_slot(&id, Slot::Tries, &credential::encode_tries(0));
        self.waits.forget(&id);
        // What was stored since the last proof lies under seal 1: it moves now. A move that
        // fails leaves parts under both seals, which both open; the next proof goes on.
        let counters = &mut self.counters;
        let _ = reveal::move_parts(host, store, user, &user_key, To::Password, counters);
        let key = (req.purpose == Purpose::Reveal).then(|| user_key.share());
        let token = random::<GRANT_LEN>(host)?;
        let now_ns = host.now_ns();
        self.grants
            .make(&token, sender, id, req.purpose, key, now_ns)
            .ok_or(VaultError::Unavailable)
    }

    fn set(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        active_user: &[u8],
        req: &UserSet<'_>,
    ) -> Result<(), VaultError> {
        admit(host, sender, CAP_CREDENTIAL)?;
        if active_user.is_empty() {
            return Err(VaultError::Deny);
        }
        // Not the sender's field: a name the session cannot have means the caller is wrong.
        if active_user.len() > MAX_USER_LEN {
            return Err(VaultError::Unavailable);
        }
        let new = req.new;
        if !new.is_empty() && !(MIN_NEW_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&new.len()) {
            return Err(VaultError::Malformed);
        }
        let id = UserId::of(active_user);
        let old = match has(&mut self.damaged_said, host, store, active_user, &id)? {
            Has::Damaged => return Err(VaultError::Damaged),
            Has::None => None,
            Has::Set(credential) => Some(credential),
        };
        // The grant is used up by the look at it; every other grant of the user ends too.
        let now_ns = host.now_ns();
        let taken = self.grants.take(&req.grant, sender, &id, Purpose::Reveal, now_ns);
        self.grants.end_user(&id);

        let Some(old) = old else {
            // A first password: nobody can have proved anything.
            if !req.grant.is_none() {
                return Err(VaultError::Deny);
            }
            if new.is_empty() {
                return Err(VaultError::NotFound);
            }
            let user_key = fresh_user_key(host)?;
            let (params, ms) = keep(host, store, active_user, &id, 1, &user_key, new)?;
            let counters = &mut self.counters;
            let _ = reveal::move_parts(host, store, active_user, &user_key, To::Password, counters);
            host.say(Line::PasswordSet { m_kib: params.m_kib(), t: params.t(), ms });
            return Ok(());
        };
        let taken = taken.ok_or(VaultError::Deny)?;
        let user_key = taken.key().ok_or(VaultError::Deny)?;
        if new.is_empty() {
            return self.remove(host, store, active_user, &id, user_key);
        }
        let gen = old.gen().checked_add(1).ok_or(VaultError::Full)?;
        let (params, ms) = keep(host, store, active_user, &id, gen, user_key, new)?;
        host.say(Line::PasswordChanged { m_kib: params.m_kib(), t: params.t(), ms });
        Ok(())
    }

    fn remove(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        user: &[u8],
        id: &UserId,
        user_key: &UserKey,
    ) -> Result<(), VaultError> {
        // The parts first: once the copies are gone nothing opens seal 3 again.
        let counters = &mut self.counters;
        let moved = reveal::move_parts(host, store, user, user_key, To::Device, counters)?;
        if moved.left > 0 {
            return Err(VaultError::Damaged);
        }
        // A part that is not on the disk under seal 1, or one still found under seal 3, would
        // be lost with the copies — and would read as "damaged" for good.
        if moved.off_disk > 0 || reveal::under_password(store, user)? {
            return Err(VaultError::Unavailable);
        }
        store.clear_slot(id, Slot::CredA)?;
        store.clear_slot(id, Slot::CredB)?;
        let _ = store.clear_slot(id, Slot::Tries);
        store.checkpoint()?;
        self.waits.forget(id);
        host.say(Line::PasswordRemoved);
        Ok(())
    }

    fn login(
        &mut self,
        host: &mut dyn ProofHost,
        store: &mut dyn Stores,
        sender: u64,
        req: &LoginCheck<'_>,
    ) -> Result<(), VaultError> {
        admit(host, sender, CAP_LOGIN)?;
        named(req.user)?;
        let id = UserId::of(req.user);
        // The state first: a store that did not answer spends no grant.
        let has = has(&mut self.damaged_said, host, store, req.user, &id)?;
        let now_ns = host.now_ns();
        let taken = self.grants.take(&req.grant, req.prover, &id, Purpose::Login, now_ns);
        match has {
            Has::Damaged => Err(VaultError::Damaged),
            Has::None if req.grant.is_none() => Ok(()),
            Has::None => Err(VaultError::Deny),
            Has::Set(_) => taken.map(|_| ()).ok_or(VaultError::Deny),
        }
    }
}

/// Whom a question is about: the user it names, or the active one when it names nobody. With
/// nobody active such a question is refused.
fn meant<'a>(user: &'a [u8], active_user: &'a [u8]) -> Result<&'a [u8], VaultError> {
    if !user.is_empty() {
        return named(user).map(|()| user);
    }
    if active_user.is_empty() {
        return Err(VaultError::Deny);
    }
    named(active_user).map(|()| active_user)
}

fn named(user: &[u8]) -> Result<(), VaultError> {
    if user.is_empty() || user.len() > MAX_USER_LEN {
        return Err(VaultError::Malformed);
    }
    Ok(())
}

/// What `user` has. Reads both copies, heals one from the other, and believes an absence only
/// as the module's header says.
fn has(
    damaged_said: &mut bool,
    host: &mut dyn ProofHost,
    store: &mut dyn Stores,
    user: &[u8],
    id: &UserId,
) -> Result<Has, VaultError> {
    let mut damaged = |host: &mut dyn ProofHost| {
        if !*damaged_said {
            *damaged_said = true;
            host.say(Line::Damaged);
        }
        Ok(Has::Damaged)
    };
    match credential::judge(copy(store, id, Slot::CredA)?, copy(store, id, Slot::CredB)?) {
        Judged::Set { credential, heal } => {
            if let Some(slot) = heal {
                if store.set_slot(id, slot, &credential.encode()).is_ok() {
                    host.say(Line::Healed);
                }
            }
            Ok(Has::Set(credential))
        }
        Judged::Damaged => damaged(host),
        Judged::Absent => {
            if reveal::under_password(store, user)? {
                return damaged(host);
            }
            // The items may have been read from a shelf that lost its disk on the way; then
            // the copies' answer is worth nothing either. Asked again, they must say the same.
            let again = (copy(store, id, Slot::CredA)?, copy(store, id, Slot::CredB)?);
            if again != (Stored::Absent, Stored::Absent) {
                return Err(VaultError::Unavailable);
            }
            Ok(Has::None)
        }
    }
}

fn copy(users: &mut dyn UserShelf, id: &UserId, slot: Slot) -> Result<Stored, VaultError> {
    Ok(Stored::of(&users.slot(id, slot)?))
}

/// `D`, or the refusal: without the device key no credential is made or opened.
fn device_secret(host: &mut dyn Host) -> Result<DeviceSecret, VaultError> {
    let signature = host.device_signature(USER_LABEL).ok_or(VaultError::Unavailable)?;
    let signature = Zeroizing::new(signature);
    DeviceSecret::from_device_signature(&signature).ok_or(VaultError::Unavailable)
}

/// `N` fresh random bytes, or the refusal. All-zero is what a source that did not fill looks
/// like.
fn random<const N: usize>(host: &mut dyn Host) -> Result<Zeroizing<[u8; N]>, VaultError> {
    let mut out = Zeroizing::new([0u8; N]);
    if !host.random(out.as_mut_slice()) || *out == [0u8; N] {
        return Err(VaultError::Unavailable);
    }
    Ok(out)
}

fn fresh_user_key(host: &mut dyn Host) -> Result<UserKey, VaultError> {
    Ok(UserKey::new(random::<USER_KEY_LEN>(host)?))
}

fn ms_between(from_ns: u64, to_ns: u64) -> u64 {
    to_ns.saturating_sub(from_ns) / 1_000_000
}

/// Wraps `user_key` under `new` and stores it: copy `a`, copy `b`, the checkpoint. The first
/// derivation runs at the floor and is timed; a device that is faster than the target gets
/// one more with what `kdf::tune` asks for. Never below the floor, whatever the time.
fn keep(
    host: &mut dyn ProofHost,
    users: &mut dyn UserShelf,
    user: &[u8],
    id: &UserId,
    gen: u32,
    user_key: &UserKey,
    new: &[u8],
) -> Result<(Params, u32), VaultError> {
    // Everything that can refuse without a derivation comes first.
    let device = device_secret(host)?;
    let salt = *random::<SALT_LEN>(host)?;
    let nonce = *random::<NONCE_LEN>(host)?;
    if !host.reserve(Params::FLOOR) {
        return Err(VaultError::Unavailable);
    }
    let mut params = Params::FLOOR;
    let started = host.now_ns();
    let mut stretched = host.stretch(new, &salt, params).ok_or(VaultError::Unavailable)?;
    let mut ms = ms_between(started, host.now_ns());
    let tuned = kdf::tune(ms);
    // More memory that cannot be had is no refusal: the floor's wrap is a good one.
    if tuned != params && host.reserve(tuned) {
        let started = host.now_ns();
        if let Some(better) = host.stretch(new, &salt, tuned) {
            stretched = better;
            params = tuned;
            ms = ms_between(started, host.now_ns());
        }
    }
    let fresh = Fresh { gen, params, salt, nonce };
    let credential = Credential::wrap(user, &fresh, &stretched, &device, user_key)
        .ok_or(VaultError::Unavailable)?;
    drop(stretched);
    let bytes = credential.encode();
    users.set_slot(id, Slot::CredA, &bytes)?;
    users.set_slot(id, Slot::CredB, &bytes)?;
    users.checkpoint()?;
    Ok((params, u32::try_from(ms).unwrap_or(u32::MAX)))
}
