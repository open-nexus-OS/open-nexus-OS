// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Effect-plan execution (the only place IO happens).
//!
//! Written semantics (docs/dev/dsl/ir.md): steps run in order; a `call` step
//! binds its result slot on Ok and **continues**, dispatches `onErr` (if set)
//! and **stops** on Err; `dispatch` steps enqueue follow-up events. Effects
//! never mutate state directly — everything re-enters through the queue.
//!
//! A `call` or `query` step may be answered later (TASK-0367 P5): the host
//! says [`Answer::Pending`], [`run_plan`] reports where the plan waits, and
//! the runtime re-enters it at that step with the answer (`suspend`). The
//! answer is bound by the same function whether it arrives at once or later.

mod suspend;

pub(crate) use suspend::Suspended;
pub use suspend::{Answer, ResumeAnswer, Ticket};

use crate::reduce::{eval, EvalCtx};
use crate::store::{StoreSlot, Value};
use crate::{DeviceEnv, EffectHost, LocaleSource, QueryCall, QueryPage, RtError};
use alloc::{string::String, vec::Vec};
use nexus_dsl_ir::ui_ir_capnp as ir;
use suspend::StepKind;

/// A queued follow-up dispatch produced by an effect.
pub(crate) struct Pending {
    pub event: u32,
    pub case: u32,
    pub payload: Vec<Value>,
    /// The (event, case, generation) of the trigger whose plan enqueued this.
    /// `None` = a root dispatch (user/handler) — never cancelled.
    pub origin: Option<(u32, u32, u32)>,
}

pub(crate) struct EffectCtx<'a> {
    /// The running plan's trigger identity + generation (for cancellation).
    pub origin: (u32, u32, u32),
    pub stores: &'a [StoreSlot],
    /// The instance whose state this plan reads (TASK-0077B P1).
    pub instance: u64,
    pub locals: &'a mut [Option<Value>],
    pub device: &'a dyn DeviceEnv,
    pub locale: &'a dyn LocaleSource,
    pub host: &'a mut dyn EffectHost,
    pub symbols: &'a [alloc::string::String],
    /// The program root (query steps read `querySpecs` from it).
    pub root: ir::ui_program::Reader<'a>,
}

/// Where a plan run starts.
pub(crate) enum Entry<'a> {
    /// At the first step, with the trigger's payload bound.
    Trigger(&'a [Value]),
    /// With the answer to step `step` — the one the plan waits at — and on
    /// with the step after it. The caller hands in the plan's own locals.
    Resume { step: u32, answer: ResumeAnswer },
}

/// How a plan run ended.
pub(crate) enum Outcome {
    /// Ran to its end, or stopped on an Err answer — by contract.
    Done,
    /// The host answers step `step` later, under `ticket`.
    Waiting { ticket: Ticket, step: u32, kind: StepKind },
}

pub(crate) fn run_plan(
    ctx: &mut EffectCtx<'_>,
    plan: ir::effect_plan::Reader<'_>,
    entry: Entry<'_>,
    queue: &mut Vec<Pending>,
) -> Result<Outcome, RtError> {
    use ir::effect_step::Which;
    let steps = plan.get_steps().map_err(|_| RtError::Malformed)?;
    let start = match entry {
        Entry::Trigger(payload) => {
            let binds = plan.get_binds().map_err(|_| RtError::Malformed)?;
            for (i, value) in payload.iter().enumerate() {
                if i < binds.len() as usize {
                    let slot = binds.get(i as u32) as usize;
                    *ctx.locals.get_mut(slot).ok_or(RtError::MissingLocal)? = Some(value.clone());
                }
            }
            0
        }
        Entry::Resume { step, answer } => {
            if step >= steps.len() {
                return Err(RtError::Malformed);
            }
            let which = steps.get(step).which().map_err(|_| RtError::Malformed)?;
            let goes_on = match (which, answer) {
                (Which::Call(call), ResumeAnswer::Call(result)) => {
                    bind_call(ctx, call.map_err(|_| RtError::Malformed)?, result, queue)?
                }
                (Which::Query(qstep), ResumeAnswer::Query(result)) => {
                    bind_query(ctx, qstep.map_err(|_| RtError::Malformed)?, result, queue)?
                }
                _ => return Err(RtError::TypeMismatch),
            };
            if !goes_on {
                return Ok(Outcome::Done);
            }
            step + 1
        }
    };

    for index in start..steps.len() {
        match steps.get(index).which().map_err(|_| RtError::Malformed)? {
            Which::Call(call) => {
                let call = call.map_err(|_| RtError::Malformed)?;
                let service = symbol(ctx.symbols, call.get_service())?;
                let method = symbol(ctx.symbols, call.get_method())?;
                let args_list = call.get_args().map_err(|_| RtError::Malformed)?;
                let mut args = Vec::with_capacity(args_list.len() as usize);
                for arg in args_list.iter() {
                    args.push(eval_in(ctx, arg)?);
                }
                let answer = ctx.host.begin_call(service, method, &args);
                // An argument may be what a secure field bound (RFC-0138): the copy the call
                // was given does not outlive it.
                args.iter_mut().for_each(crate::store::wipe);
                match answer {
                    Answer::Now(result) => {
                        if !bind_call(ctx, call, result, queue)? {
                            return Ok(Outcome::Done);
                        }
                    }
                    Answer::Pending(ticket) => {
                        return Ok(Outcome::Waiting { ticket, step: index, kind: StepKind::Call });
                    }
                }
            }
            Which::Dispatch(dispatch) => {
                let dispatch = dispatch.map_err(|_| RtError::Malformed)?;
                enqueue(ctx, dispatch, queue)?;
            }
            Which::Query(qstep) => {
                let qstep = qstep.map_err(|_| RtError::Malformed)?;
                match begin_query_step(ctx, qstep)? {
                    Answer::Now(result) => {
                        if !bind_query(ctx, qstep, result, queue)? {
                            return Ok(Outcome::Done);
                        }
                    }
                    Answer::Pending(ticket) => {
                        return Ok(Outcome::Waiting { ticket, step: index, kind: StepKind::Query });
                    }
                }
            }
        }
    }
    Ok(Outcome::Done)
}

/// Binds a call's answer — at once or late, the same way: Ok fills the result
/// slot and enqueues `onOk`; Err puts the code in the result slot for `onErr`
/// and enqueues it. Returns `false` when the plan must stop (the Err path).
fn bind_call(
    ctx: &mut EffectCtx<'_>,
    call: ir::call_step::Reader<'_>,
    result: Result<Value, u32>,
    queue: &mut Vec<Pending>,
) -> Result<bool, RtError> {
    let slot = call.get_result_slot();
    match result {
        Ok(value) => {
            if slot != u32::MAX {
                *ctx.locals.get_mut(slot as usize).ok_or(RtError::MissingLocal)? = Some(value);
            }
            if call.has_on_ok() {
                let ok = call.get_on_ok().map_err(|_| RtError::Malformed)?;
                enqueue(ctx, ok, queue)?;
            }
            Ok(true)
        }
        Err(code) => {
            if call.has_on_err() {
                // The error code is available to the onErr payload via a
                // reserved local (slot = resultSlot).
                if slot != u32::MAX {
                    *ctx.locals.get_mut(slot as usize).ok_or(RtError::MissingLocal)? =
                        Some(Value::Int(i64::from(code)));
                }
                let err = call.get_on_err().map_err(|_| RtError::Malformed)?;
                enqueue(ctx, err, queue)?;
            }
            Ok(false)
        }
    }
}

/// Starts one query step: resolve the spec against the step's args and hand
/// the flattened [`QueryCall`] to the host. [`bind_query`] takes its answer.
fn begin_query_step(
    ctx: &mut EffectCtx<'_>,
    qstep: ir::query_step::Reader<'_>,
) -> Result<Answer<QueryPage>, RtError> {
    let specs = ctx.root.get_query_specs().map_err(|_| RtError::Malformed)?;
    let spec_idx = qstep.get_spec();
    if spec_idx >= specs.len() {
        return Err(RtError::Malformed);
    }
    let spec = specs.get(spec_idx);

    // Query params: the step's arg expressions, declaration order.
    let args_list = qstep.get_args().map_err(|_| RtError::Malformed)?;
    let mut params = Vec::with_capacity(args_list.len() as usize);
    for arg in args_list.iter() {
        params.push(eval_in(ctx, arg)?);
    }
    let token = match eval_in(ctx, qstep.get_token().map_err(|_| RtError::Malformed)?)? {
        Value::Str(s) => s,
        _ => return Err(RtError::TypeMismatch),
    };

    // Flatten predicates (values eval against the query params).
    let mut call = QueryCall {
        source: String::from(symbol(ctx.symbols, spec.get_source())?),
        eq: Vec::new(),
        low: None,
        high: None,
        order_col: String::from(symbol(ctx.symbols, spec.get_order_col())?),
        descending: spec.get_descending(),
        limit: spec.get_limit(),
        token,
    };
    for pred in spec.get_preds().map_err(|_| RtError::Malformed)?.iter() {
        let value = {
            let mut eval_ctx = EvalCtx {
                stores: ctx.stores,
                instance: ctx.instance,
                locals: ctx.locals,
                params: &params,
                device: ctx.device,
                locale: ctx.locale,
            };
            eval(&mut eval_ctx, pred.get_value().map_err(|_| RtError::Malformed)?)?
        };
        let col = String::from(symbol(ctx.symbols, pred.get_col())?);
        match pred.get_op().map_err(|_| RtError::Malformed)? {
            ir::QueryOp::Eq => call.eq.push((col, value)),
            ir::QueryOp::Ge => call.low = Some(value),
            ir::QueryOp::Le => call.high = Some(value),
        }
    }

    Ok(ctx.host.begin_query(&call))
}

/// Binds a query's answer — at once or late, the same way: rows/next (Ok) or
/// the error code (Err), then the follow-up dispatch. Returns `false` when
/// the plan must stop (the Err path).
fn bind_query(
    ctx: &mut EffectCtx<'_>,
    qstep: ir::query_step::Reader<'_>,
    result: Result<QueryPage, u32>,
    queue: &mut Vec<Pending>,
) -> Result<bool, RtError> {
    match result {
        Ok(page) => {
            let rows_slot = qstep.get_rows_slot() as usize;
            let next_slot = qstep.get_next_slot() as usize;
            *ctx.locals.get_mut(rows_slot).ok_or(RtError::MissingLocal)? = Some(page.rows);
            *ctx.locals.get_mut(next_slot).ok_or(RtError::MissingLocal)? =
                Some(Value::Str(page.next));
            if qstep.has_on_page() {
                let on_page = qstep.get_on_page().map_err(|_| RtError::Malformed)?;
                enqueue(ctx, on_page, queue)?;
            }
            Ok(true)
        }
        Err(code) => {
            let rows_slot = qstep.get_rows_slot() as usize;
            *ctx.locals.get_mut(rows_slot).ok_or(RtError::MissingLocal)? =
                Some(Value::Int(i64::from(code)));
            if qstep.has_on_err() {
                let on_err = qstep.get_on_err().map_err(|_| RtError::Malformed)?;
                enqueue(ctx, on_err, queue)?;
            }
            Ok(false)
        }
    }
}

fn enqueue(
    ctx: &mut EffectCtx<'_>,
    dispatch: ir::dispatch_step::Reader<'_>,
    queue: &mut Vec<Pending>,
) -> Result<(), RtError> {
    let payload_list = dispatch.get_payload().map_err(|_| RtError::Malformed)?;
    let mut payload = Vec::with_capacity(payload_list.len() as usize);
    for arg in payload_list.iter() {
        payload.push(eval_in(ctx, arg)?);
    }
    queue.push(Pending {
        event: dispatch.get_event(),
        case: dispatch.get_case(),
        payload,
        origin: Some(ctx.origin),
    });
    Ok(())
}

fn eval_in(ctx: &mut EffectCtx<'_>, expr: ir::expr::Reader<'_>) -> Result<Value, RtError> {
    let mut eval_ctx = EvalCtx {
        stores: ctx.stores,
        instance: ctx.instance,
        locals: ctx.locals,
        params: &[],
        device: ctx.device,
        locale: ctx.locale,
    };
    eval(&mut eval_ctx, expr)
}

fn symbol(symbols: &[alloc::string::String], id: u32) -> Result<&str, RtError> {
    symbols.get(id as usize).map(|s| s.as_str()).ok_or(RtError::Malformed)
}
