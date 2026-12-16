// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): find which controller the granted window is (the tree's
//! enabled controller whose page it is), have socd bring its node up (clocks, reset, pads), bind
//! its line, reset the unit, announce readiness, then ONE loop — the request endpoint, the line's
//! notify endpoint and the engine's one deadline (`Device`: the unit reset's hold, a recovery
//! pulse, a transfer's limit). A request is checked in the contract's order (the device, the
//! requester's `i2c.<class>` from policyd by the kernel-attributed sender, read-only, the range)
//! and queued with its reply capability; the answer leaves when the bus is done, never while the
//! handler waits.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board `i2cd: ready (…)`

extern crate alloc;

use alloc::format;

use nexus_abi::{CapQuery, MmioWindow};
use nexus_driverkit::MmioAt;
use nexus_fdt::{Fdt, Node};
use nexus_ipc::service_loop::{
    DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::ReplyCap;
use nexus_service_topology::slots;
use nexus_wire::i2c;

use crate::controller::Speed;
use crate::device;
use crate::engine::{Done, Engine, Job};

pub type Result<T> = core::result::Result<T, &'static str>;

/// The capability kind of a device window (`CapQuery::kind_tag`).
const KIND_DEVICE_MMIO: u32 = 2;
/// The grant's granularity (RFC-0017).
const PAGE: u64 = 4096;
/// The speed of a controller whose node names no `clock-frequency` (the bus's default).
const DEFAULT_HZ: u32 = 100_000;
/// The nonce of the one bring-up request.
const NONCE_GLUE: u32 = 1;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

struct State {
    tree: Fdt<'static>,
    /// The bound controller's register address (`reg`): a device on another bus is not ours.
    controller: u64,
    /// The controller's registers (the block's offset inside its page from the tree).
    regs: MmioAt,
    irq: u32,
    speed: Speed,
    engine: Engine<ReplyCap>,
    out: [u8; i2c::FRAME_MAX],
}

/// The answer to `done`, on its reply capability (closed whatever happens).
fn answer(out: &mut [u8], done: Done<'_, ReplyCap>) {
    let n = encode(out, done.read, done.status, done.nonce, done.bytes);
    match n {
        Some(n) => {
            let _ = done.reply.reply_and_close(&out[..n]);
        }
        None => done.reply.close(),
    }
}

fn encode(out: &mut [u8], read: bool, status: u8, nonce: u32, bytes: &[u8]) -> Option<usize> {
    if read {
        i2c::encode_read_rsp(out, status, nonce, bytes)
    } else {
        i2c::encode_status_rsp(out, i2c::OP_WRITE, status, nonce)
    }
}

/// policyd's verdict on `cap` (`i2c.<class>`) for the requester; anything but an allow —
/// including an unreachable authority — is a denial.
fn allowed(sender_service_id: u64, cap: &[u8]) -> bool {
    let decision = nexus_ipc::policyd::check_cap_on(
        slots::i2cd::POLICYD.send,
        slots::i2cd::REPLY.send,
        slots::i2cd::REPLY.recv,
        sender_service_id,
        cap,
    );
    matches!(decision, nexus_ipc::policyd::CapDecision::Allow)
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let mut out = [0u8; 16];
    let Some(req) = i2c::decode_request(request.frame) else {
        let read = i2c::decode_request_op(request.frame) != Some(i2c::OP_WRITE);
        if let Some(n) = encode(&mut out, read, i2c::STATUS_MALFORMED, 0, &[]) {
            let _ = responder.reply(&out[..n]);
        }
        return;
    };
    let (read, nonce) = (matches!(req, i2c::Request::Read { .. }), req.nonce());
    let checked = device::resolve(&state.tree, req.path())
        .and_then(|d| {
            let ours = d.controller.reg(0).ok().flatten().map(|r| r.addr) == Some(state.controller);
            if ours {
                Ok(d)
            } else {
                Err(i2c::STATUS_NOT_FOUND)
            }
        })
        .and_then(|d| {
            let ok = allowed(request.sender_service_id, d.access.class.capability());
            device::admit(&d, &req, ok)
        });
    let transfer = match checked {
        Ok(transfer) => transfer,
        Err(status) => {
            if let Some(n) = encode(&mut out, read, status, nonce, &[]) {
                let _ = responder.reply(&out[..n]);
            }
            return;
        }
    };
    // Nothing runs for a requester that moved no reply capability: no answer could reach it.
    let Some(cap) = responder.take_cap() else { return };
    let bytes = match req {
        i2c::Request::Write { bytes, .. } => bytes,
        i2c::Request::Read { .. } => &[],
    };
    let State { engine, regs, out: frame, .. } = state;
    let job = Job::new(transfer, bytes, nonce, cap);
    if let Err(refused) = engine.submit(regs, now(), job, &mut |done| answer(frame, done)) {
        let n = encode(frame, refused.read, i2c::STATUS_IO, refused.nonce, &[]);
        match n {
            Some(n) => {
                let _ = refused.reply.reply_and_close(&frame[..n]);
            }
            None => refused.reply.close(),
        }
    }
}

fn on_irq(state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {
    let State { engine, regs, out, irq, .. } = state;
    engine.on_irq(regs, now(), &mut |done| answer(out, done));
    let _ = nexus_abi::irq_complete(*irq);
}

fn next_deadline(state: &State) -> Option<u64> {
    state.engine.next_deadline()
}

fn on_deadline(state: &mut State, now: u64) {
    let State { engine, regs, out, .. } = state;
    engine.on_deadline(regs, now, &mut |done| answer(out, done));
}

/// The enabled controller whose page the window is.
fn controller_of<'t>(tree: &Fdt<'t>, base: u64) -> Option<Node<'t>> {
    device::controllers(tree)
        .find(|n| n.reg(0).ok().flatten().is_some_and(|r| r.addr & !(PAGE - 1) == base))
}

fn bind(tree: Fdt<'static>) -> core::result::Result<State, &'static str> {
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(slots::i2cd::MMIO, &mut info).is_err()
        || info.kind_tag != KIND_DEVICE_MMIO
    {
        return Err("window");
    }
    let node = controller_of(&tree, info.base).ok_or("node")?;
    let reg = node.reg(0).ok().flatten().ok_or("node")?;
    let hz = node.prop_u32("clock-frequency").unwrap_or(DEFAULT_HZ);
    let speed = Speed::from_hz(hz).ok_or("speed")?;
    let mut buf = [0u8; 96];
    let path = node.path_into(&mut buf).ok_or("path")?;
    match nexus_ipc::socd::bring_up(slots::i2cd::SOCD.send, slots::i2cd::REPLY, path, NONCE_GLUE) {
        Ok(r)
            if matches!(
                r.status,
                nexus_wire::soc::STATUS_OK | nexus_wire::soc::STATUS_NOT_NEEDED
            ) => {}
        _ => return Err("glue"),
    }
    let len = usize::try_from(info.len).map_err(|_| "window")?;
    let window = MmioWindow::map(slots::i2cd::MMIO, 0, len).map_err(|_| "map")?;
    if info.irq == 0 || nexus_abi::irq_bind(info.irq, slots::i2cd::IRQ_NOTIFY).is_err() {
        return Err("irq");
    }
    let offset = usize::try_from(reg.addr - info.base).map_err(|_| "node")?;
    let regs = MmioAt::new(window, offset);
    let mut engine = Engine::new(speed);
    // Nothing is queued yet: the reset answers nobody.
    engine.begin(&regs, now(), &mut |done: Done<'_, ReplyCap>| done.reply.close());
    Ok(State {
        tree,
        controller: reg.addr,
        regs,
        irq: info.irq,
        speed,
        engine,
        out: [0u8; i2c::FRAME_MAX],
    })
}

pub fn service_main_loop() -> Result<()> {
    let tree = nexus_abi::device_tree::map_read_only(slots::i2cd::DEVICE_TREE)
        .and_then(|bytes| Fdt::new(bytes).ok())
        .ok_or("tree")?;
    let mut state = match bind(tree) {
        Ok(state) => state,
        Err(step) => {
            emit(&format!("i2cd: FAIL (step={step})"));
            return Err(step);
        }
    };
    let speed = match state.speed {
        Speed::Fast => "fast",
        Speed::Standard => "standard",
    };
    let _ = nexus_service_entry::ready(&format!(
        "i2cd: ready (bus=0x{:x} irq={} speed={speed})",
        state.controller, state.irq
    ));
    ServiceLoop::new("i2cd", slots::i2cd::SERVER, on_request)
        .with_notifies([NotifySource { recv_slot: slots::i2cd::IRQ_NOTIFY, on_frame: on_irq }])
        .with_deadlines(
            slots::i2cd::TIMER,
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: next_deadline,
                run: on_deadline,
            }],
        )
        .run(&mut state)
}
