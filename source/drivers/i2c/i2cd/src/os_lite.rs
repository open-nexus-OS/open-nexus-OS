// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service (OS target): for every declared window slot that holds a window, find
//! which controller it is (the tree's enabled controller whose page it is and that no earlier
//! slot took), have socd bring its node up (clocks, reset, pads), bind its line to the ONE
//! notify endpoint and reset the unit. A controller whose bring-up fails is named and absent —
//! only its devices answer `NOT_FOUND`; readiness needs one bus. Then ONE loop — the request
//! endpoint, the notify endpoint (the kernel's frame names the line: only that bus's engine
//! advances, only that line is completed) and one deadline, the earliest of all engines
//! (`Device`: a unit reset's hold, a recovery pulse, a transfer's limit). A request is checked
//! in the contract's order (the device, on a driven controller; the requester's `i2c.<class>`
//! from policyd by the kernel-attributed sender; read-only; the range) and queued on its
//! parent controller's bus with its reply capability; the answer leaves when the bus is done,
//! never while the handler waits.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2; every enabled controller since TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board
//!   `i2cd: ready (buses=<n>)`

extern crate alloc;

use alloc::boxed::Box;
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

use crate::buses::{Bus, Buses};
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
/// The nonce of the first controller's bring-up request (the n-th: this plus n).
const NONCE_GLUE: u32 = 1;

fn emit(line: &str) {
    let _ = nexus_abi::debug_println(line);
}

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

struct State {
    tree: Fdt<'static>,
    /// The driven controllers: a device on any other is not ours.
    buses: Buses<MmioAt, ReplyCap>,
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
            // The device's parent controller names its bus; one that is not driven (no window,
            // or its bring-up failed) has no devices.
            match d.controller.reg(0).ok().flatten().map(|r| r.addr) {
                Some(controller) if state.buses.drives(controller) => Ok((d, controller)),
                _ => Err(i2c::STATUS_NOT_FOUND),
            }
        })
        .and_then(|(d, controller)| {
            let ok = allowed(request.sender_service_id, d.access.class.capability());
            device::admit(&d, &req, ok).map(|transfer| (transfer, controller))
        });
    let (transfer, controller) = match checked {
        Ok(admitted) => admitted,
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
    let State { buses, out: frame, .. } = state;
    let job = Job::new(transfer, bytes, nonce, cap);
    let queued = buses.submit(controller, now(), job, &mut |done| answer(frame, done));
    if let Err((status, refused)) = queued {
        let n = encode(frame, refused.read, status, refused.nonce, &[]);
        match n {
            Some(n) => {
                let _ = refused.reply.reply_and_close(&frame[..n]);
            }
            None => refused.reply.close(),
        }
    }
}

fn on_irq(state: &mut State, hdr: &nexus_abi::MsgHeader, frame: &[u8]) {
    let State { buses, out, .. } = state;
    // Only the line the frame names is completed, and only when a bus of ours has it: its
    // engine read and acknowledged the unit's status first.
    if let Some(line) = buses.on_irq(hdr.ty, frame, now(), &mut |done| answer(out, done)) {
        let _ = nexus_abi::irq_complete(line);
    }
}

fn next_deadline(state: &State) -> Option<u64> {
    state.buses.next_deadline()
}

fn on_deadline(state: &mut State, now: u64) {
    let State { buses, out, .. } = state;
    buses.on_deadline(now, &mut |done| answer(out, done));
}

/// The enabled controller whose page the window is and that no earlier window was bound to
/// (two controllers may share a page; each window binds one).
fn controller_of<'t>(
    tree: &Fdt<'t>,
    base: u64,
    buses: &Buses<MmioAt, ReplyCap>,
) -> Option<Node<'t>> {
    device::controllers(tree).find(|n| {
        n.reg(0)
            .ok()
            .flatten()
            .is_some_and(|r| r.addr & !(PAGE - 1) == base && !buses.drives(r.addr))
    })
}

/// What one declared window slot gave.
enum Slot {
    /// No window: the tree has fewer enabled controllers.
    Empty,
    Up(Box<Bus<MmioAt, ReplyCap>>),
    /// The controller (its `reg`; the window's base while the node is unknown) and the step.
    Failed(u64, &'static str),
}

/// Brings up the controller whose window is in `slot` (`nonce`: its bring-up request's).
fn bring_up(tree: &Fdt<'static>, buses: &Buses<MmioAt, ReplyCap>, slot: u32, nonce: u32) -> Slot {
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(slot, &mut info).is_err() {
        return Slot::Empty;
    }
    if info.kind_tag != KIND_DEVICE_MMIO {
        return Slot::Failed(info.base, "window");
    }
    let Some((node, reg)) = controller_of(tree, info.base, buses)
        .and_then(|node| node.reg(0).ok().flatten().map(|reg| (node, reg)))
    else {
        return Slot::Failed(info.base, "node");
    };
    match bind(node, reg.addr, &info, buses, slot, nonce) {
        Ok(bus) => Slot::Up(bus),
        Err(step) => Slot::Failed(reg.addr, step),
    }
}

/// The node's glue, its window, its line and the unit's reset — the line last, so a line is
/// bound only for a bus that is then driven.
fn bind(
    node: Node<'static>,
    controller: u64,
    info: &CapQuery,
    buses: &Buses<MmioAt, ReplyCap>,
    slot: u32,
    nonce: u32,
) -> Result<Box<Bus<MmioAt, ReplyCap>>> {
    let hz = node.prop_u32("clock-frequency").unwrap_or(DEFAULT_HZ);
    let speed = Speed::from_hz(hz).ok_or("speed")?;
    let mut buf = [0u8; 96];
    let path = node.path_into(&mut buf).ok_or("path")?;
    match nexus_ipc::socd::bring_up(slots::i2cd::SOCD.send, slots::i2cd::REPLY, path, nonce) {
        Ok(r)
            if matches!(
                r.status,
                nexus_wire::soc::STATUS_OK | nexus_wire::soc::STATUS_NOT_NEEDED
            ) => {}
        _ => return Err("glue"),
    }
    let len = usize::try_from(info.len).map_err(|_| "window")?;
    let offset = usize::try_from(controller - info.base).map_err(|_| "node")?;
    let window = MmioWindow::map(slot, 0, len).map_err(|_| "map")?;
    // No line, a line another bus has (its frames would be ambiguous) or a full set: refused
    // before the bind.
    if buses.admits(controller, info.irq).is_err()
        || nexus_abi::irq_bind(info.irq, slots::i2cd::IRQ_NOTIFY).is_err()
    {
        return Err("irq");
    }
    let regs = MmioAt::new(window, offset);
    let mut engine = Engine::new(speed);
    // Nothing is queued yet: the reset answers nobody.
    engine.begin(&regs, now(), &mut |done: Done<'_, ReplyCap>| done.reply.close());
    let speed = match speed {
        Speed::Fast => "fast",
        Speed::Standard => "standard",
    };
    emit(&format!("i2cd: bus 0x{controller:x} up (irq={} speed={speed})", info.irq));
    Ok(Box::new(Bus { controller, line: info.irq, regs, engine }))
}

pub fn service_main_loop() -> Result<()> {
    let tree = nexus_abi::device_tree::map_read_only(slots::i2cd::DEVICE_TREE)
        .and_then(|bytes| Fdt::new(bytes).ok())
        .ok_or("tree")?;
    let mut state = State { tree, buses: Buses::default(), out: [0u8; i2c::FRAME_MAX] };
    // Why no bus is up, when none is: the last failure, or no window at all.
    let mut last = "window";
    for (nonce, slot) in (NONCE_GLUE..).zip(slots::i2cd::MMIO) {
        let failed = match bring_up(&state.tree, &state.buses, slot, nonce) {
            Slot::Empty => continue,
            Slot::Up(bus) => {
                let controller = bus.controller;
                state.buses.insert(bus).err().map(|_| (controller, "bound"))
            }
            Slot::Failed(controller, step) => Some((controller, step)),
        };
        if let Some((controller, step)) = failed {
            emit(&format!("i2cd: bus 0x{controller:x} FAIL (step={step})"));
            last = step;
        }
    }
    let count = state.buses.count();
    if count == 0 {
        emit(&format!("i2cd: FAIL (step={last})"));
        return Err(last);
    }
    let _ = nexus_service_entry::ready(&format!("i2cd: ready (buses={count})"));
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
