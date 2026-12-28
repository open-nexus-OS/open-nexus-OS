// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessiond's request decisions — the session wire (version 2, RFC-0138) served
//! against a registry, a state and the vault's one question. Pure: no IPC, no markers.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `cargo test -p sessiond` (`tests/login.rs`)
//! INVARIANTS:
//! - sessiond sees a grant, never a password
//! - the order of a login is decode, user, state, vault: a login in the wrong state asks the
//!   vault nothing, so its grant is not spent
//! - only the vault's `STATUS_OK` reaches `SessionState::login()`; an exchange that fails in any
//!   way refuses, also for a user without a password
//! - the prover is the kernel's sender id of the login request, never a field of the frame

use nexus_wire::sessiond as wire;
use nexus_wire::vault;
use nexus_wire::vault::user::Grant;

use crate::state::SessionState;
use crate::users::UserRegistry;

/// The size of sessiond's answer buffer.
pub const RSP_LEN: usize = 512;

/// Legacy single-byte reply for pre-protocol frames (the skeleton's contract); also what a
/// frame of an older version gets.
pub const LEGACY_STATUS_UNSUPPORTED: u8 = 3;

/// The vault's one question (`LOGIN_CHECK`).
pub trait Vault {
    /// Asks whether `grant` logs `user` in, made for `prover`. The vault's status, or `None`
    /// when the exchange did not end in a `LOGIN_CHECK` answer.
    fn login_check(&mut self, user: &[u8], grant: &Grant, prover: u64) -> Option<u8>;
}

/// Why a login was refused (the class of the line `sessiond: login refused (why=…)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The vault does not take this grant.
    Proof,
    /// The vault did not answer.
    Vault,
    /// The user's credential opens in no copy.
    Damaged,
    /// The session is not at the greeter.
    State,
}

impl Refusal {
    /// The class as the line carries it.
    #[must_use]
    pub const fn why(self) -> &'static str {
        match self {
            Self::Proof => "proof",
            Self::Vault => "vault",
            Self::Damaged => "damaged",
            Self::State => "state",
        }
    }

    const fn status(self) -> u8 {
        match self {
            Self::Proof => wire::STATUS_DENIED,
            Self::Vault => wire::STATUS_UNAVAILABLE,
            Self::Damaged => wire::STATUS_DAMAGED,
            Self::State => wire::STATUS_WRONG_STATE,
        }
    }
}

/// What a served request did, for the caller's lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    /// Nothing to say.
    Quiet,
    /// The session of the user at this registry index began.
    Started(usize),
    /// A login was refused.
    Refused(Refusal),
}

/// Serves one request frame of `sender` into `rsp`: the answer's length and what happened.
pub fn handle_request(
    frame: &[u8],
    sender: u64,
    registry: &UserRegistry,
    state: &mut SessionState,
    vault: &mut dyn Vault,
    rsp: &mut [u8; RSP_LEN],
) -> (usize, Served) {
    let Some(op) = wire::decode_request_op(frame) else {
        rsp[0] = LEGACY_STATUS_UNSUPPORTED;
        return (1, Served::Quiet);
    };
    match op {
        wire::OP_GET_STATE => (encode_state_rsp(registry, state, rsp), Served::Quiet),
        wire::OP_LOGIN => login(frame, sender, registry, state, vault, rsp),
        // OP_LOCK reserved + anything unknown: honest unsupported header.
        op => {
            rsp[..5].copy_from_slice(&[
                wire::MAGIC0,
                wire::MAGIC1,
                wire::VERSION,
                op | 0x80,
                wire::STATUS_UNSUPPORTED,
            ]);
            (5, Served::Quiet)
        }
    }
}

fn login(
    frame: &[u8],
    sender: u64,
    registry: &UserRegistry,
    state: &mut SessionState,
    vault: &mut dyn Vault,
    rsp: &mut [u8; RSP_LEN],
) -> (usize, Served) {
    let Some((id, mut grant)) = wire::decode_login_req(frame) else {
        return (encode_login_status(wire::STATUS_MALFORMED, b"", rsp), Served::Quiet);
    };
    let Some(idx) = core::str::from_utf8(id).ok().and_then(|id| registry.find(id)) else {
        grant.wipe();
        return (encode_login_status(wire::STATUS_UNKNOWN_USER, b"", rsp), Served::Quiet);
    };
    let verdict = if *state != SessionState::Greeter {
        // Before the vault is asked: a grant is good for one use.
        Err(Refusal::State)
    } else {
        match vault.login_check(id, &grant, sender) {
            Some(vault::STATUS_OK) => state.login(idx).map_err(|_| Refusal::State),
            Some(vault::STATUS_DENY) => Err(Refusal::Proof),
            Some(vault::STATUS_DAMAGED) => Err(Refusal::Damaged),
            _ => Err(Refusal::Vault),
        }
    };
    grant.wipe();
    match verdict {
        Ok(()) => {
            let product = registry.users[idx].product.as_bytes();
            (encode_login_status(wire::STATUS_OK, product, rsp), Served::Started(idx))
        }
        Err(why) => (encode_login_status(why.status(), b"", rsp), Served::Refused(why)),
    }
}

/// GET_STATE response: header + one entry per registered user.
pub fn encode_state_rsp(
    registry: &UserRegistry,
    state: &SessionState,
    rsp: &mut [u8; RSP_LEN],
) -> usize {
    rsp[0] = wire::MAGIC0;
    rsp[1] = wire::MAGIC1;
    rsp[2] = wire::VERSION;
    rsp[3] = wire::OP_GET_STATE | 0x80;
    rsp[4] = wire::STATUS_OK;
    rsp[5] = state.as_wire();
    rsp[6] =
        state.active_user().and_then(|idx| u8::try_from(idx).ok()).unwrap_or(wire::NO_ACTIVE_USER);
    let mut at = wire::GET_STATE_BODY_OFFSET;
    let mut count = 0u8;
    for user in registry.users.iter() {
        let id = user.id.as_bytes();
        let name = user.display_name.as_bytes();
        let product = user.product.as_bytes();
        let need = 3 + id.len() + name.len() + product.len();
        if count == u8::MAX
            || id.len() > u8::MAX as usize
            || name.len() > u8::MAX as usize
            || product.len() > u8::MAX as usize
            || at + need > rsp.len()
        {
            break;
        }
        for part in [id, name, product] {
            rsp[at] = part.len() as u8;
            rsp[at + 1..at + 1 + part.len()].copy_from_slice(part);
            at += 1 + part.len();
        }
        count += 1;
    }
    rsp[7] = count;
    at
}

/// LOGIN response with the given status and product payload.
fn encode_login_status(status: u8, product: &[u8], rsp: &mut [u8; RSP_LEN]) -> usize {
    let plen = product.len().min(u8::MAX as usize).min(rsp.len() - 6);
    rsp[0] = wire::MAGIC0;
    rsp[1] = wire::MAGIC1;
    rsp[2] = wire::VERSION;
    rsp[3] = wire::OP_LOGIN | 0x80;
    rsp[4] = status;
    rsp[5] = plen as u8;
    rsp[6..6 + plen].copy_from_slice(&product[..plen]);
    6 + plen
}
