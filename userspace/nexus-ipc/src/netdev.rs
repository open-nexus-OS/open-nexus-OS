// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite", feature = "kernel-ipc"))]

//! CONTEXT: What every net driver's process has in common on the OS. [`serve`]: the loop around its
//! device (`nexus_driverkit::netring::shell`, the pure part) over the declared endpoints — request,
//! interrupt, doorbell, timer. [`attach`]: the hand-over of the device ring to the stack (RFC-0105 §1 "Control";
//! the frames are `nexus_driverkit::netring::control`). ATTACH moves a clone of the device ring
//! object, NOTIFY is answered with the SEND half of the stack's `DEVICE_NOTIFY`, RING moves the
//! SEND half of the driver's `RING_NOTIFY`. Three frames because a message moves one
//! capability. Nothing here consults a clock: the stack answers or dies, and its death ends the
//! wait (EOF on the reply inbox). One exchange for every net driver (virtionetd, emacd).
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the shell by driverkit `netring::shell::tests`; the frames by driverkit `tests/netring_control.rs`; the exchange by QEMU
//!   (`net: virtio-net up`) and netstackd's `tests/contract/attach.rs` (the stack's side)

use nexus_abi::MappedMem;
use nexus_driverkit::netring::control as wire;
use nexus_driverkit::netring::shell::{Asked, Kernel, NetDriver, Shell};
use nexus_driverkit::netring::Drained;
use nexus_service_topology::SlotPair;

use crate::exchange;
use crate::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};

/// The declared endpoints of a net driver.
pub struct Endpoints {
    /// The request endpoint.
    pub server: SlotPair,
    /// The RECV slot the interrupt line is bound to.
    pub irq: u32,
    /// The RECV half of the ring's doorbell.
    pub ring: u32,
    /// The timer of a device that has deadlines.
    pub timer: Option<SlotPair>,
}

struct Os;

impl Kernel for Os {
    fn line(&mut self, line: &str) {
        let _ = nexus_abi::debug_println(line);
    }
    fn complete(&mut self, irq: u32, _proof: Drained) {
        let _ = nexus_abi::irq_complete(irq);
    }
    fn notify(&mut self, stack: u32) {
        let _ = exchange::send_nonblocking(stack, &[1]);
    }
}

fn on_request<D: NetDriver>(
    shell: &mut Shell<D>,
    request: &Request<'_>,
    responder: &mut Responder<'_>,
) {
    match shell.request(request.frame, request.sender_service_id, &mut Os) {
        Asked::Answer(answer) => {
            let _ = responder.reply(&answer);
        }
        Asked::Crash => nexus_abi::exit(wire::CRASH_EXIT),
        // The responder closes a moved capability.
        Asked::Nothing => {}
    }
}

/// Runs `dev` until this process ends: one loop, never polled. A device without a timer endpoint
/// has no deadline source at all.
pub fn serve<D: NetDriver>(at: Endpoints, dev: D) -> ! {
    let mut shell = Shell::new(dev);
    let serving = ServiceLoop::new(D::NAME, at.server, on_request::<D>).with_notifies::<2>([
        NotifySource { recv_slot: at.irq, on_frame: |s: &mut Shell<D>, _, _| s.on_irq() },
        NotifySource { recv_slot: at.ring, on_frame: |s: &mut Shell<D>, _, _| s.on_ring() },
    ]);
    let drained = |s: &mut Shell<D>, now| {
        if s.drained(now, &mut Os) {
            AfterDrain::Park
        } else {
            AfterDrain::Again
        }
    };
    match at.timer {
        None => serving.on_drained(drained).run(&mut shell),
        Some(timer) => serving
            .with_deadlines(
                timer,
                [DeadlineSource {
                    kind: DeadlineKind::Device,
                    slack_ns: 0,
                    next: |s: &Shell<D>| s.next_deadline(),
                    run: |s: &mut Shell<D>, _| s.on_deadline(),
                }],
            )
            .on_drained(drained)
            .run(&mut shell),
    }
}

/// Hands the device ring `object` to the stack on `stack` (the SEND slot of netstackd's request
/// endpoint), collects the NOTIFY answer on `reply`, and moves `doorbell` (the SEND half of the
/// driver's `RING_NOTIFY`). `Ok` = the slot of the SEND half of the stack's notify endpoint,
/// the caller's from now on. `Err` names the frame that failed.
pub fn attach(
    stack: u32,
    reply: SlotPair,
    doorbell: u32,
    object: &MappedMem,
) -> Result<u32, &'static str> {
    let clone = nexus_abi::cap_clone(object.handle()).map_err(|_| "clone")?;
    if exchange::send_with_cap(stack, &wire::request(wire::OP_ATTACH), clone).is_err() {
        let _ = nexus_abi::cap_close(clone);
        return Err("attach");
    }

    exchange::send_call(stack, reply, &wire::request(wire::OP_NOTIFY)).map_err(|_| "notify")?;
    let mut answer = [0u8; 2 * wire::ANSWER_LEN];
    let (len, moved) =
        exchange::recv_reply_with_cap(reply.recv, &mut answer).map_err(|_| "notify-answer")?;
    let frame = answer.get(..len).unwrap_or(&[]);
    let notify = match (wire::parse_answer(frame, wire::OP_NOTIFY), moved) {
        (Ok(wire::STATUS_OK), Some(cap)) => cap,
        (_, moved) => {
            if let Some(cap) = moved {
                let _ = nexus_abi::cap_close(cap);
            }
            return Err("notify-answer");
        }
    };

    // The declared SEND half itself: the driver only receives on its doorbell.
    if exchange::send_with_cap(stack, &wire::request(wire::OP_RING), doorbell).is_err() {
        // The stack could never wake this driver: no half-attached device.
        let _ = nexus_abi::cap_close(notify);
        return Err("ring");
    }
    Ok(notify)
}
