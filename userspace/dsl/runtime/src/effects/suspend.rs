// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A plan waiting on an answer (TASK-0367 P5): the host's "pending" answer,
//! the record the runtime keeps for the waiting plan, and
//! [`Runtime::resume`], which continues it at the step after the call.
//!
//! Three rules hold here and nowhere else:
//! - a waiting plan owns its locals — copied out when it suspends, the plan
//!   runs on that copy when it resumes, so plans that ran in between cannot
//!   have touched them;
//! - a newer trigger of the same `(event, case)` removes the older waiting
//!   plans of it at the moment it fires, which bounds the waiting plans by
//!   the program's plan count — nothing is counted, nothing is refused;
//! - an answer for a plan that is no longer waiting runs nothing.

use super::{run_plan, EffectCtx, Entry, Outcome, Pending};
use crate::store::Value;
use crate::{
    ChangedField, DeviceEnv, EffectHost, LocaleSource, QueryPage, RtError, Runtime,
    MAX_DISPATCH_CASCADE,
};
use alloc::vec::Vec;
use nexus_dsl_ir::ui_ir_capnp as ir;

/// Names one answer a host owes the runtime. Chosen by the host, opaque to
/// the runtime; it must be unique among the plans waiting at one time (a
/// ticket handed out twice replaces the plan that waited on it first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(pub u64);

/// What a host says to a `call` or `query` step: the result at once, or a
/// ticket for a result it delivers later through [`Runtime::resume`].
#[derive(Debug, Clone, PartialEq)]
#[must_use = "a pending answer names a plan the runtime must keep"]
pub enum Answer<T> {
    Now(Result<T, u32>),
    Pending(Ticket),
}

/// The late answer to a step that answered [`Answer::Pending`]: a call's
/// result or a query's page, with the same `Ok`/`Err` meaning as at once.
#[derive(Debug, Clone, PartialEq)]
pub enum ResumeAnswer {
    Call(Result<Value, u32>),
    Query(Result<QueryPage, u32>),
}

impl ResumeAnswer {
    fn kind(&self) -> StepKind {
        match self {
            Self::Call(_) => StepKind::Call,
            Self::Query(_) => StepKind::Query,
        }
    }
}

/// Which kind of step a plan waits at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepKind {
    Call,
    Query,
}

/// A plan waiting on an answer.
pub(crate) struct Suspended {
    /// Index of the plan in the program's `effects`.
    plan: u32,
    /// Index of the step the plan waits at.
    step: u32,
    kind: StepKind,
    /// The plan's own locals, as they were when it suspended.
    locals: Vec<Option<Value>>,
    /// The trigger's `(event, case, generation)`.
    origin: (u32, u32, u32),
    instance: u64,
}

impl Runtime<'_> {
    /// How many plans wait on an answer right now.
    #[must_use]
    pub fn pending_plans(&self) -> usize {
        self.suspended.len()
    }

    /// Whether a plan still waits on `ticket`. False once it was answered or a newer trigger
    /// of its event case removed it: a host that owes such a plan several steps stops there.
    #[must_use]
    pub fn waits_on(&self, ticket: Ticket) -> bool {
        self.suspended.contains_key(&ticket)
    }

    /// Delivers the answer a host announced with [`Answer::Pending`]: binds
    /// it exactly as an answer at once is bound, runs the plan's remaining
    /// steps (which may wait again), then drains the follow-ups like a
    /// dispatch and returns the changed fields.
    ///
    /// An unknown ticket, and a ticket whose plan a newer trigger of the same
    /// event case has cancelled, run nothing and change nothing.
    ///
    /// # Errors
    /// As [`Runtime::dispatch`]; [`RtError::TypeMismatch`] when the answer is
    /// not of the kind the plan waits for (the plan is dropped).
    pub fn resume(
        &mut self,
        ticket: Ticket,
        answer: ResumeAnswer,
        env: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
    ) -> Result<Vec<ChangedField>, RtError> {
        let Some(mut waiting) = self.suspended.remove(&ticket) else {
            return Ok(Vec::new());
        };
        let (event, case, generation) = waiting.origin;
        if self.generations.get(&(event, case)).copied().unwrap_or(0) != generation {
            return Ok(Vec::new());
        }
        if waiting.kind != answer.kind() {
            return Err(RtError::TypeMismatch);
        }
        self.changed.clear();
        let mut queue = Vec::new();
        let reader = self.reader();
        let root = reader.root().map_err(|_| RtError::Malformed)?;
        let plans = root.get_effects().map_err(|_| RtError::Malformed)?;
        if waiting.plan >= plans.len() {
            return Err(RtError::Malformed);
        }
        let mut ctx = EffectCtx {
            instance: waiting.instance,
            origin: waiting.origin,
            stores: &self.stores,
            locals: &mut waiting.locals,
            device: env,
            locale,
            host,
            symbols: &self.symbols,
            root,
        };
        let entry = Entry::Resume { step: waiting.step, answer };
        let outcome = run_plan(&mut ctx, plans.get(waiting.plan), entry, &mut queue)?;
        let instance = waiting.instance;
        if let Outcome::Waiting { ticket, step, kind } = outcome {
            waiting.step = step;
            waiting.kind = kind;
            self.suspended.insert(ticket, waiting);
        }
        self.drain(instance, env, locale, host, queue)
    }

    /// Runs the queued dispatches in FIFO order, bounded by
    /// [`MAX_DISPATCH_CASCADE`], and returns the changed fields (deduplicated,
    /// deterministic order). Shared by a dispatch and a resume.
    pub(crate) fn drain(
        &mut self,
        instance: u64,
        env: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        mut queue: Vec<Pending>,
    ) -> Result<Vec<ChangedField>, RtError> {
        // FIFO: follow-up dispatches run in the order effects produced them
        // (a LIFO Vec::pop would reverse sibling dispatches — observed-order
        // determinism is part of the written semantics).
        let mut steps = 0usize;
        while !queue.is_empty() {
            let pending = queue.remove(0);
            steps += 1;
            if steps > MAX_DISPATCH_CASCADE {
                return Err(RtError::Budget);
            }
            // Cancellation: a follow-up whose originating trigger has been
            // re-fired since it was enqueued is stale — latest wins.
            if let Some((oe, oc, ogen)) = pending.origin {
                if self.generations.get(&(oe, oc)).copied().unwrap_or(0) != ogen {
                    continue;
                }
            }
            self.dispatch_one(instance, env, locale, host, &pending, &mut queue)?;
        }
        // Deterministic order + dedup.
        self.changed.sort_by_key(|c| (c.store, c.field));
        self.changed.dedup();
        Ok(core::mem::take(&mut self.changed))
    }

    /// The effect half of one dispatch: firing the trigger moves its
    /// generation — older follow-ups in flight die, older plans of it waiting
    /// on an answer are dropped here — then every plan of the trigger runs
    /// until it ends or waits.
    // reason: the ambient environments of a dispatch plus its queue.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_trigger_plans(
        &mut self,
        root: ir::ui_program::Reader<'_>,
        instance: u64,
        env: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        pending: &Pending,
        queue: &mut Vec<Pending>,
    ) -> Result<(), RtError> {
        let (event, case) = (pending.event, pending.case);
        let generation = {
            let slot = self.generations.entry((event, case)).or_insert(0);
            *slot += 1;
            *slot
        };
        self.suspended.retain(|_, s| (s.origin.0, s.origin.1) != (event, case));
        let origin = (event, case, generation);
        let plans = root.get_effects().map_err(|_| RtError::Malformed)?;
        for (index, plan) in plans.iter().enumerate() {
            if plan.get_event() != event || plan.get_case() != case {
                continue;
            }
            self.locals.fill(None);
            let mut ctx = EffectCtx {
                instance,
                origin,
                stores: &self.stores,
                locals: &mut self.locals,
                device: env,
                locale,
                host,
                symbols: &self.symbols,
                root,
            };
            let outcome = run_plan(&mut ctx, plan, Entry::Trigger(&pending.payload), queue)?;
            if let Outcome::Waiting { ticket, step, kind } = outcome {
                let locals = self.locals.clone();
                let plan = index as u32;
                self.suspended
                    .insert(ticket, Suspended { plan, step, kind, locals, origin, instance });
            }
        }
        Ok(())
    }
}
