// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the effect host's side of `svc.vault.*` and `svc.session.login` (RFC-0138 part 2).
//! Once the loop is armed a call is a chain in the table of calls (`svc_calls.rs`): the window
//! never waits for a proof. Before that (the boot's first effects) the same chain is driven
//! leg by leg with a waiting exchange. Either way the chain's end is turned into the DSL's
//! value here, the line is said and the deadlines of `VaultEvent` are armed.
//!
//! A reply read for a leg is in a buffer that is overwritten; `copy` hands the secret to the
//! clipboard's secret slot (a waiting exchange: it runs while no call is in flight, and is
//! kept here until then) and never makes it a value.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: codes, lines and deadlines `effect_vault.rs` (host); the legs
//!   `svc_calls_chain_tests.rs` (host); QEMU `apphost: dsl svc vault.…`

use super::call::{Call, Item, Method, Out};
use super::{line, Case, Deadlines, SHOWN_SECONDS};
use crate::effect_host::{raw_marker, AppEffectHost};
use crate::svc_calls::{Chain, Step};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use nexus_dsl_runtime::{Answer, Ticket, Value};
use zeroize::Zeroizing;

/// Tickets of chains: apart from the replayed effects' (`effect_replay.rs` counts from 1).
const FIRST_TICKET: u64 = 1 << 63;

/// What the effect host keeps for the vault's calls.
pub(crate) struct Side {
    set: Option<u32>,
    wait: Option<u32>,
    damaged: Option<u32>,
    can_show: Option<u32>,
    has_secret: Option<u32>,
    next: u64,
    /// Chains that are over and wait for an idle table (`copy`'s clipboard exchange).
    parked: Vec<(u64, Box<Call>)>,
    /// A secret was shown: from then on it was ordinary text to everything that keeps texts
    /// (`relayout_in_generation` tells the prepared ones).
    pub(crate) shown: bool,
    /// The deadlines of `VaultEvent`, on the timer's clock (`probe/overlay.rs`).
    pub(crate) deadlines: Deadlines,
}

impl Side {
    pub(crate) fn new(symbols: &[String]) -> Self {
        let sym = |name: &str| symbols.iter().position(|s| s == name).map(|i| i as u32);
        Self {
            set: sym("set"),
            wait: sym("wait"),
            damaged: sym("damaged"),
            can_show: sym("canShow"),
            has_secret: sym("hasSecret"),
            next: FIRST_TICKET,
            parked: Vec::new(),
            shown: false,
            deadlines: Deadlines::new(),
        }
    }
}

/// A record of the fields whose symbol the program has, sorted as `Value::Record` wants.
fn record(fields: impl IntoIterator<Item = (Option<u32>, Value)>) -> Value {
    let mut fields: Vec<(u32, Value)> =
        fields.into_iter().filter_map(|(sym, value)| Some((sym?, value))).collect();
    fields.sort_by_key(|(sym, _)| *sym);
    Value::Record(fields)
}

impl AppEffectHost {
    /// `begin_call` for a call of the vault once the loop is armed: `None` = not one of them.
    pub(crate) fn vault_begin(
        &mut self,
        service: &str,
        method: &str,
        args: &[Value],
    ) -> Option<Answer<Value>> {
        let method = Method::of(service, method)?;
        Some(match Call::start(method, args) {
            Err(code) => Answer::Now(self.vault_refused(method, code)),
            Ok((call, first)) => {
                let ticket = self.vault.next;
                self.vault.next = ticket.wrapping_add(1).max(FIRST_TICKET);
                self.replay.calls.borrow_mut().ask_chain(ticket, first, call);
                Answer::Pending(Ticket(ticket))
            }
        })
    }

    /// The same call with every leg waited for (before the loop is armed).
    pub(crate) fn vault_call(&mut self, method: Method, args: &[Value]) -> Result<Value, u32> {
        let (mut call, mut leg) = match Call::start(method, args) {
            Ok(started) => started,
            Err(code) => return self.vault_refused(method, code),
        };
        let mut reply = Zeroizing::new(alloc::vec![0u8; nexus_wire::vault::RSP_MAX_LEN]);
        loop {
            let len = crate::svc_call::call_blocking(leg.slot, &leg.req, &mut reply);
            match call.step(len.and_then(|len| reply.get(..len))) {
                Step::Leg(next) => leg = next,
                Step::Done => break,
            }
        }
        self.vault_value(*call)
    }

    fn vault_refused(&mut self, method: Method, code: u32) -> Result<Value, u32> {
        raw_marker(&line(method.name(), Some(code), None));
        Err(code)
    }

    /// A chain the table handed back: the plan's result, or `None` while its last step waits
    /// for an idle table ([`Self::vault_parked`]).
    pub(crate) fn vault_over(
        &mut self,
        ticket: u64,
        chain: Box<dyn Chain>,
    ) -> Option<Result<Value, u32>> {
        let call = chain.into_any().downcast::<Call>().ok()?;
        let waits = call.method == Method::Copy && matches!(call.out, Out::Secret(_));
        if waits && crate::svc_call::calls_out() {
            self.vault.parked.push((ticket, call));
            return None;
        }
        Some(self.vault_value(*call))
    }

    /// The chains kept for an idle table, now that it is: each plan's ticket and result.
    pub(crate) fn vault_parked(&mut self) -> Vec<(u64, Result<Value, u32>)> {
        if self.vault.parked.is_empty() || crate::svc_call::calls_out() {
            return Vec::new();
        }
        let parked = core::mem::take(&mut self.vault.parked);
        parked.into_iter().map(|(ticket, call)| (ticket, self.vault_value(*call))).collect()
    }

    /// The call's end as the DSL's value; says the line and arms the deadlines.
    fn vault_value(&mut self, call: Call) -> Result<Value, u32> {
        let now = nexus_abi::nsec().unwrap_or(0);
        if let Some(seconds) = call.wait_s {
            self.vault.deadlines.arm(Case::WaitOver, now, seconds);
        }
        let mut count = None;
        let result = match (call.method, call.out) {
            (_, Out::Err(code)) => Err(code),
            (_, Out::Done) => Ok(Value::Bool(true)),
            (_, Out::State { set, wait, damaged }) => Ok(record([
                (self.vault.set, Value::Bool(set)),
                (self.vault.wait, Value::Int(i64::from(wait))),
                (self.vault.damaged, Value::Bool(damaged)),
            ])),
            (_, Out::Items(items)) => {
                count = Some(items.len());
                Ok(Value::List(items.into_iter().map(|item| self.vault_item(item)).collect()))
            }
            (Method::Copy, Out::Secret(secret)) => {
                if self.clipboard_copy_secret(&secret) {
                    Ok(Value::Bool(true))
                } else {
                    Err(super::ERR_UNAVAILABLE)
                }
            }
            // Shown: from here it is the page's text, for `SHOWN_SECONDS`.
            (_, Out::Secret(secret)) => {
                self.vault.shown = true;
                self.vault.deadlines.arm(Case::ShownExpired, now, SHOWN_SECONDS);
                Ok(Value::Str(String::from_utf8_lossy(&secret).into_owned()))
            }
        };
        raw_marker(&line(call.method.name(), result.as_ref().err().copied(), count));
        result
    }

    fn vault_item(&self, item: Item) -> Value {
        record([
            (self.id_sym, Value::Int(i64::from(item.id))),
            (self.kind_sym, Value::Str(String::from(item.kind))),
            (self.label_sym, Value::Str(item.label)),
            (self.vault.can_show, Value::Bool(item.can_show)),
            (self.vault.has_secret, Value::Bool(item.has_secret)),
        ])
    }
}
