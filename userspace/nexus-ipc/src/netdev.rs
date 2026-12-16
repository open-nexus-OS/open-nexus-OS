// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

//! CONTEXT: The hand-over of a net driver's device ring to the stack (RFC-0105 §1 "Control";
//! the frames are `nexus_driverkit::netring::control`). ATTACH moves a clone of the device ring
//! object, NOTIFY is answered with the SEND half of the stack's `DEVICE_NOTIFY`, RING moves the
//! SEND half of the driver's `RING_NOTIFY`. Three frames because a message moves one
//! capability. Nothing here consults a clock: the stack answers or dies, and its death ends the
//! wait (EOF on the reply inbox). One exchange for every net driver (virtionetd, emacd).
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the frames by driverkit `tests/netring_control.rs`; the exchange by QEMU
//!   (`net: virtio-net up`) and netstackd's `tests/contract/attach.rs` (the stack's side)

use nexus_abi::MappedMem;
use nexus_driverkit::netring::control as wire;
use nexus_service_topology::SlotPair;

use crate::exchange;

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
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    let mut answer = [0u8; 2 * wire::ANSWER_LEN];
    let len = nexus_abi::ipc_recv_v1(
        reply.recv,
        &mut hdr,
        &mut answer,
        nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF,
        0,
    )
    .map_err(|_| "notify-answer")?;
    let moved = ((hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0).then_some(hdr.src);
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
