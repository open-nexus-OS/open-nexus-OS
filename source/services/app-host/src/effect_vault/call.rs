// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one `svc.vault.*` call or one `svc.session.login` as a chain of legs (RFC-0138
//! part 2). `PROVE` gives a grant, the next leg uses it: `ITEM_REVEAL`, `USER_SET`, or sessiond's
//! `LOGIN`. A list pages `ITEM_LIST` itself. The chain does no I/O — the table of calls
//! (`svc_calls.rs`) or the waiting driver (`host.rs`) sends its legs and hands it the replies.
//!
//! What a leg carries is built in a buffer that is overwritten when dropped; the grant is
//! wiped once its frame is built; the new password waits for its leg in such a buffer and
//! leaves it there. Every reply is decoded as the answer of the op that was asked: any other
//! frame ends the chain as "does not answer".
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the order of legs `svc_calls_chain_tests.rs` (host); the wire
//!   `nexus-wire` (`vault`, `vault::user`, `sessiond`); QEMU `apphost: dsl svc vault.…`

use super::{ERR_DAMAGED, ERR_DENIED, ERR_LENGTH, ERR_NO_PASSWORD, ERR_UNAVAILABLE};
use super::{ERR_WAIT, ERR_WRONG};
use crate::effect_args::{int_of, str_of};
use crate::svc_calls::{Chain, Leg, Step};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use nexus_dsl_runtime::Value;
use nexus_wire::sessiond as session;
use nexus_wire::settingsd::networks;
use nexus_wire::vault::user::{self, Grant, Prove, Purpose, UserSet, UserState};
use nexus_wire::vault::{self, KIND_NETWORK_KEY};
use zeroize::Zeroizing;

/// The pages of `ITEM_LIST` one `list` asks at most.
const LIST_PAGES_MAX: u8 = 16;

/// Who removes an item of a kind: the kind as a page names it, the wire's kind, the service.
const OWNERS: [(&str, u8, &str); 1] = [("wlan", KIND_NETWORK_KEY, "settings")];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    State,
    List,
    Reveal,
    Copy,
    Remove,
    SetPassword,
    Login,
}

impl Method {
    pub(crate) fn of(service: &str, method: &str) -> Option<Self> {
        Some(match (service, method) {
            ("vault", "state") => Self::State,
            ("vault", "list") => Self::List,
            ("vault", "reveal") => Self::Reveal,
            ("vault", "copy") => Self::Copy,
            ("vault", "remove") => Self::Remove,
            ("vault", "setPassword") => Self::SetPassword,
            ("session", "login") => Self::Login,
            _ => return None,
        })
    }

    /// The name a line carries.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::State => "vault.state",
            Self::List => "vault.list",
            Self::Reveal => "vault.reveal",
            Self::Copy => "vault.copy",
            Self::Remove => "vault.remove",
            Self::SetPassword => "vault.setPassword",
            Self::Login => "session.login",
        }
    }
}

/// One item of a list, as a page gets it.
pub(crate) struct Item {
    pub id: u32,
    pub kind: &'static str,
    pub label: String,
    pub can_show: bool,
    pub has_secret: bool,
}

/// What a chain came to.
pub(crate) enum Out {
    Err(u32),
    Done,
    State {
        set: bool,
        wait: u32,
        damaged: bool,
    },
    Items(Vec<Item>),
    /// An item's `reveal` part.
    Secret(Zeroizing<Vec<u8>>),
}

pub(crate) struct Call {
    pub method: Method,
    /// The `PROVE` leg is out; else the leg whose answer ends the call (or a list's page).
    proving: bool,
    user: Vec<u8>,
    id: u32,
    /// The new password, until `USER_SET` carries it.
    new: Zeroizing<Vec<u8>>,
    /// The login went without a grant.
    bare: bool,
    items: Vec<Item>,
    pages: u8,
    pub out: Out,
    /// The seconds an answer named: the wait before the next attempt.
    pub wait_s: Option<u32>,
}

/// The slot and the kernel id of the service behind `svc`.
fn service(svc: &str) -> Result<(u32, u64), u32> {
    let route = nexus_sdk_routes::route_for_svc(svc).ok_or(ERR_UNAVAILABLE)?;
    Ok((route.child_slot, nexus_abi::service_id_from_name(route.route.as_bytes())))
}

/// A leg to `svc` whose frame `encode` writes into a buffer of `max` bytes.
fn leg(svc: &str, max: usize, encode: impl FnOnce(&mut [u8]) -> Option<usize>) -> Result<Leg, u32> {
    let (slot, sid) = service(svc)?;
    let mut req = Zeroizing::new(alloc::vec![0u8; max]);
    let len = encode(&mut req).ok_or(ERR_LENGTH)?;
    req.truncate(len);
    Ok(Leg { slot, sid, req })
}

fn prove(purpose: Purpose, user: &[u8], password: &str) -> Result<Leg, u32> {
    let req = Prove { purpose, user, password: password.as_bytes() };
    leg("vault", user::PROVE_MAX_LEN, |out| user::encode_prove(&req, out))
}

fn user_set(grant: Grant, new: &[u8]) -> Result<Leg, u32> {
    let mut req = UserSet { grant, new };
    let leg = leg("vault", user::USER_SET_MAX_LEN, |out| user::encode_user_set(&req, out));
    req.grant.wipe();
    leg
}

fn login(user_id: &[u8], grant: &Grant) -> Result<Leg, u32> {
    leg("session", session::LOGIN_REQ_MAX_LEN, |out| session::encode_login_req(user_id, grant, out))
}

fn list(after: u32) -> Result<Leg, u32> {
    leg("vault", 8, |out| {
        let frame = user::encode_item_list(after);
        out.get_mut(..frame.len())?.copy_from_slice(&frame);
        Some(frame.len())
    })
}

/// The code of a vault status that is not `OK`.
const fn refused(status: u8) -> u32 {
    match status {
        vault::STATUS_WRONG => ERR_WRONG,
        vault::STATUS_WAIT => ERR_WAIT,
        vault::STATUS_DAMAGED => ERR_DAMAGED,
        vault::STATUS_DENY | vault::STATUS_NOT_FOUND | vault::STATUS_UNSUPPORTED => ERR_DENIED,
        vault::STATUS_MALFORMED | vault::STATUS_TOO_LARGE => ERR_LENGTH,
        _ => ERR_UNAVAILABLE,
    }
}

impl Call {
    /// The call and its first leg, from the DSL's arguments. `Err`: nothing is to be sent.
    pub(crate) fn start(method: Method, args: &[Value]) -> Result<(Box<Self>, Leg), u32> {
        let text = |at: usize| args.get(at).and_then(str_of).ok_or(ERR_DENIED);
        let item = |at: usize| {
            let id = args.get(at).and_then(int_of).ok_or(ERR_DENIED)?;
            u32::try_from(id).ok().filter(|id| *id != 0).ok_or(ERR_DENIED)
        };
        let mut call = Box::new(Self {
            method,
            proving: false,
            user: Vec::new(),
            id: 0,
            new: Zeroizing::new(Vec::new()),
            bare: false,
            items: Vec::new(),
            pages: 1,
            out: Out::Err(ERR_UNAVAILABLE),
            wait_s: None,
        });
        let first = match method {
            Method::State => {
                let who = text(0)?.as_bytes();
                leg("vault", user::USER_STATE_MAX_LEN, |out| user::encode_user_state(who, out))?
            }
            Method::List => list(0)?,
            Method::Reveal | Method::Copy => {
                call.id = item(0)?;
                call.proving = true;
                prove(Purpose::Reveal, b"", text(1)?)?
            }
            Method::Remove => {
                call.id = item(0)?;
                let kind = text(1)?;
                let owner = OWNERS.iter().find(|(name, ..)| *name == kind).ok_or(ERR_DENIED)?;
                leg(owner.2, networks::REQ_MAX_LEN, |out| {
                    networks::Request::ForgetItem(call.id).encode(out)
                })?
            }
            Method::SetPassword => {
                let (old, new) = (text(0)?, text(1)?);
                if old.is_empty() {
                    user_set(Grant::NONE, new.as_bytes())?
                } else {
                    // The new one is checked before the old one is spent on a proof.
                    drop(user_set(Grant::NONE, new.as_bytes())?);
                    call.new.extend_from_slice(new.as_bytes());
                    call.proving = true;
                    prove(Purpose::Reveal, b"", old)?
                }
            }
            Method::Login => {
                call.user.extend_from_slice(text(0)?.as_bytes());
                let secret = text(1)?;
                call.bare = secret.is_empty();
                if call.bare {
                    login(&call.user, &Grant::NONE)?
                } else {
                    call.proving = true;
                    prove(Purpose::Login, &call.user, secret)?
                }
            }
        };
        Ok((call, first))
    }

    fn fail(&mut self, code: u32) -> Step {
        self.out = Out::Err(code);
        Step::Done
    }

    fn done(&mut self, out: Out) -> Step {
        self.out = out;
        Step::Done
    }

    /// The next leg, or the call's end with the code the leg could not be built for.
    fn go(&mut self, leg: Result<Leg, u32>) -> Step {
        match leg {
            Ok(leg) => Step::Leg(leg),
            Err(code) => self.fail(code),
        }
    }

    /// The answer to `PROVE`: the grant goes into the next leg and is wiped here.
    fn proved(&mut self, reply: &[u8]) -> Step {
        self.proving = false;
        let Some((status, value)) = vault::decode_rsp(vault::OP_PROVE, reply) else {
            return self.fail(ERR_UNAVAILABLE);
        };
        match status {
            vault::STATUS_OK => {
                let Some(mut grant) = user::decode_grant_value(value) else {
                    return self.fail(ERR_UNAVAILABLE);
                };
                let next = match self.method {
                    Method::SetPassword => user_set(grant, &core::mem::take(&mut self.new)),
                    Method::Login => login(&self.user, &grant),
                    _ => leg("vault", user::REVEAL_REQ_LEN, |out| {
                        user::encode_item_reveal(self.id, &grant, out)
                    }),
                };
                grant.wipe();
                self.go(next)
            }
            // The state the page had was stale: a user without a password logs in without one.
            vault::STATUS_NOT_FOUND if self.method == Method::Login => {
                self.bare = true;
                let next = login(&self.user, &Grant::NONE);
                self.go(next)
            }
            vault::STATUS_NOT_FOUND => self.fail(ERR_NO_PASSWORD),
            vault::STATUS_WRONG | vault::STATUS_WAIT => {
                self.wait_s = user::decode_wait_value(value);
                self.fail(refused(status))
            }
            status => self.fail(refused(status)),
        }
    }

    /// The answer to the leg that is not a proof.
    fn answered(&mut self, reply: &[u8]) -> Step {
        let op = match self.method {
            Method::State => vault::OP_USER_STATE,
            Method::List => vault::OP_ITEM_LIST,
            Method::Reveal | Method::Copy => vault::OP_ITEM_REVEAL,
            Method::SetPassword => vault::OP_USER_SET,
            Method::Remove => return self.removed(reply),
            Method::Login => return self.logged_in(reply),
        };
        let Some((status, value)) = vault::decode_rsp(op, reply) else {
            return self.fail(ERR_UNAVAILABLE);
        };
        if status != vault::STATUS_OK {
            let none_to_remove =
                self.method == Method::SetPassword && status == vault::STATUS_NOT_FOUND;
            return self.fail(if none_to_remove { ERR_NO_PASSWORD } else { refused(status) });
        }
        match self.method {
            Method::State => match user::decode_state_value(value) {
                Some((state, wait)) => {
                    self.wait_s = Some(wait);
                    let (set, damaged) = (state == UserState::Set, state == UserState::Damaged);
                    self.done(Out::State { set, wait, damaged })
                }
                None => self.fail(ERR_UNAVAILABLE),
            },
            Method::List => self.page(value),
            Method::SetPassword => match user::decode_persisted_value(value) {
                Some(_) => self.done(Out::Done),
                None => self.fail(ERR_UNAVAILABLE),
            },
            _ => match user::decode_reveal_value(value) {
                Some((_, secret)) => self.done(Out::Secret(Zeroizing::new(secret.to_vec()))),
                None => self.fail(ERR_UNAVAILABLE),
            },
        }
    }

    /// One page of the list: the next one while the vault has more, within the bound.
    fn page(&mut self, value: &[u8]) -> Step {
        let Some((more, entries)) = user::decode_list_value(value) else {
            return self.fail(ERR_UNAVAILABLE);
        };
        let mut last = None;
        for entry in entries {
            last = Some(entry.id);
            let known = OWNERS.iter().find(|(_, kind, _)| *kind == entry.kind);
            let has_secret = entry.flags & user::ENTRY_HAS_REVEAL != 0;
            self.items.push(Item {
                id: entry.id,
                kind: known.map_or("", |(name, ..)| name),
                label: crate::wlan_record::text(entry.label),
                can_show: has_secret && entry.flags & user::ENTRY_OWNED != 0,
                has_secret,
            });
        }
        match last {
            Some(after) if more && self.pages < LIST_PAGES_MAX => {
                self.pages += 1;
                self.go(list(after))
            }
            _ => {
                let items = core::mem::take(&mut self.items);
                self.done(Out::Items(items))
            }
        }
    }

    fn removed(&mut self, reply: &[u8]) -> Step {
        use nexus_wire::settingsd::{STATUS_DENIED, STATUS_OK};
        match networks::decode_rsp(networks::OP_NET_FORGET_ITEM, reply) {
            Some((STATUS_OK, _)) => self.done(Out::Done),
            Some((STATUS_DENIED | networks::STATUS_NOT_KNOWN, _)) => self.fail(ERR_DENIED),
            _ => self.fail(ERR_UNAVAILABLE),
        }
    }

    fn logged_in(&mut self, reply: &[u8]) -> Step {
        match session::decode_login_rsp(reply).map(|(status, _)| status) {
            Some(session::STATUS_OK) => self.done(Out::Done),
            // Nothing was typed for a user who has a password.
            Some(session::STATUS_DENIED) if self.bare => self.fail(ERR_WRONG),
            Some(session::STATUS_DAMAGED) => self.fail(ERR_DAMAGED),
            Some(session::STATUS_MALFORMED) => self.fail(ERR_LENGTH),
            Some(session::STATUS_UNAVAILABLE) | None => self.fail(ERR_UNAVAILABLE),
            Some(_) => self.fail(ERR_DENIED),
        }
    }
}

impl Chain for Call {
    fn step(&mut self, reply: Option<&[u8]>) -> Step {
        match reply {
            None => self.fail(ERR_UNAVAILABLE),
            Some(reply) if self.proving => self.proved(reply),
            Some(reply) => self.answered(reply),
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn core::any::Any> {
        self
    }
}
