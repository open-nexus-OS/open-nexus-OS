// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an exhausted budget is an event for the supervisor (TASK-0365 P4, RFC-0120
//! amendment 2026-12-07) — through the syscall table and the kernel's own delivery: a
//! supervisor holds a right, hands a part of it to a child and binds an endpoint to its own
//! (`Watch`); the child's reservation runs out (booked as the meter's charge books it) and the
//! supervisor's endpoint receives one `OP_BUDGET_EXHAUSTED` frame naming the child's task, its
//! right and its count — one per episode, the count going on. Refused: a watch through a slot
//! that holds no right, one without `MANAGE`, one of another kind, and a sink that is no
//! endpoint; and a child that watches its own right hears nothing of its own reservation while
//! its supervisor still does. The rule itself is host-tested (`nexus-sched/tests/watch.rs`).
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `KSELFTEST: budget exhausted event ok`,
//!   `KSELFTEST: test_reject_watch_of_a_right_not_held ok`,
//!   `KSELFTEST: test_reject_a_child_watches_its_own_exhaustion_away ok`

use super::super::Context;
use super::time_right::{PERIOD_NS, SHARE_PPM};
use crate::cap::{CapError, Capability, CapabilityKind, Held, Rights};
use crate::mm::pressure_endpoint;
use crate::sched::reserve;
use crate::syscall::{api, Args, Error as SysError, SyscallTable, SYSCALL_SCHED};
use crate::task::Pid;
use crate::types::CpuId;
use crate::{log_error, log_info};
use nexus_sched::time_right::decode_budget_exhausted;
use nexus_sched::{TimeRightOp, TIME_RIGHT_OP};

const SINK_SLOT: usize = 59;
const RIGHT_SLOT: usize = 60;
const VIEW_SLOT: usize = 61;
const KIND_SLOT: usize = 62;
const EMPTY_SLOT: usize = 63;

/// The one frame waiting on `ep`, decoded: `(task, run_outs, right)`.
fn heard(router: &crate::ipc::Router, ep: u32) -> Option<(u32, u32, u64)> {
    router.recv(ep).ok().and_then(|msg| decode_budget_exhausted(msg.payload.as_slice()))
}

fn said(name: &str, ok: bool) {
    if ok {
        log_info!(target: "selftest", "KSELFTEST: {} ok", name);
    } else {
        log_error!(target: "selftest", "KSELFTEST: {} FAIL", name);
    }
}

pub(super) fn run(ctx: &mut Context<'_>, boot: CpuId) {
    const FAIL: &str = "KSELFTEST: budget exhausted event FAIL";
    let [supervisor, child] =
        [(); 2].map(|()| ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler));
    let root = reserve::selftest_root();
    let before = reserve::held(root);
    let rights = reserve::derive(root, 2 * SHARE_PPM, 0)
        .and_then(|held| reserve::derive(held, SHARE_PPM, 0).map(|handed| (held, handed)));
    let Ok((held, handed)) = rights else {
        log_error!(target: "selftest", "{} (derive)", FAIL);
        return;
    };
    let cap = |kind, rights| Held::plain(Capability { kind, rights });
    let time = |right: nexus_sched::RightId| CapabilityKind::TimeRight(right.to_raw());
    let mut sinks = [0u32; 2];
    let mut staged = true;
    for (sink, (pid, right)) in sinks.iter_mut().zip([(supervisor, held), (child, handed)]) {
        let Ok(ep) = ctx.router.create_endpoint(4, Some(pid.as_raw())) else {
            staged = false;
            break;
        };
        *sink = ep;
        let send = ctx.router.mint(ep, Rights::RECV | Rights::SEND).ok();
        staged &= ctx.tasks.caps_of_mut(pid).is_some_and(|mut caps| {
            send.is_some_and(|send| caps.set(SINK_SLOT, send).is_ok())
                && [
                    (RIGHT_SLOT, cap(time(right), Rights::MANAGE)),
                    (VIEW_SLOT, cap(time(right), Rights::empty())),
                    (KIND_SLOT, cap(CapabilityKind::Timer(u32::MAX), Rights::MANAGE)),
                ]
                .into_iter()
                .all(|(slot, held)| held.is_ok_and(|held| caps.set(slot, held).is_ok()))
        });
    }
    let on_boot = core::iter::once(boot.as_index());
    if !staged || reserve::bind(child, handed, SHARE_PPM, PERIOD_NS, on_boot).is_err() {
        log_error!(target: "selftest", "{} (stage)", FAIL);
        return;
    }

    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    let watch = |sys: &mut api::Context<'_>, right: usize, sink: usize| {
        let args = Args::new([TIME_RIGHT_OP, TimeRightOp::Watch as usize, right, sink, 0, 0]);
        table.dispatch(SYSCALL_SCHED, sys, &args)
    };
    let refused = |r: Result<usize, SysError>| matches!(r, Err(SysError::Capability(_)));

    // A watch needs the right: a slot that holds none, a view of it, another kind — and a
    // sink that is an endpoint the caller may send to.
    sys.tasks.set_current(supervisor);
    let denied = SysError::Capability(CapError::PermissionDenied);
    said(
        "test_reject_watch_of_a_right_not_held",
        refused(watch(&mut sys, EMPTY_SLOT, SINK_SLOT))
            && watch(&mut sys, VIEW_SLOT, SINK_SLOT) == Err(denied)
            && refused(watch(&mut sys, KIND_SLOT, SINK_SLOT))
            && refused(watch(&mut sys, RIGHT_SLOT, EMPTY_SLOT))
            && refused(watch(&mut sys, RIGHT_SLOT, KIND_SLOT)),
    );

    // The supervisor watches the right it holds; the child watches its own.
    let watched = watch(&mut sys, RIGHT_SLOT, SINK_SLOT) == Ok(0);
    sys.tasks.set_current(child);
    let own = watch(&mut sys, RIGHT_SLOT, SINK_SLOT) == Ok(0);
    // The child's budget runs out: one frame to the supervisor, none to the child.
    let ran = reserve::selftest_ran_out(child);
    pressure_endpoint::selftest_dispatch(sys.router);
    let first = heard(sys.router, sinks[0]);
    let childs = heard(sys.router, sinks[1]);
    // Again in the same period: counted, no second frame.
    let _ = reserve::selftest_ran_out(child);
    pressure_endpoint::selftest_dispatch(sys.router);
    let second = heard(sys.router, sinks[0]);
    let (sent, dropped) = reserve::notice_counts();

    let ended = watch(&mut sys, RIGHT_SLOT, usize::MAX) == Ok(0);
    sys.tasks.set_current(supervisor);
    let ended = ended && watch(&mut sys, RIGHT_SLOT, usize::MAX) == Ok(0);
    sys.tasks.set_current(Pid::KERNEL);
    reserve::release(child);
    let balanced =
        reserve::revoke(held).is_ok() && reserve::audit() && reserve::held(root) == before;

    said(
        "test_reject_a_child_watches_its_own_exhaustion_away",
        own && ran && childs.is_none() && first.is_some(),
    );
    let named = first == Some((child.as_raw(), 1, handed.to_raw()));
    if watched && named && second.is_none() && ended && balanced {
        log_info!(
            target: "selftest",
            "KSELFTEST: budget exhausted event ok (frames=1 run_outs=2 sent={} dropped={})",
            sent,
            dropped
        );
    } else {
        log_error!(
            target: "selftest",
            "{} (watched={} named={} second={} ended={} balanced={})",
            FAIL,
            watched,
            named,
            second.is_some(),
            ended,
            balanced
        );
    }
}
