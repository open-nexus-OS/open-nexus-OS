// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The I2C controller owner's (`i2cd`, RFC-0130, TASK-0138 P2, TASK-0299 P2) declared
//! slots: one window per controller it drives (`MMIO`, at most `BUS_MAX`; the first is the
//! fleet-wide `DEVICE_MMIO_SLOT`, each a `device.mmio.i2c` grant carrying its line); its loop
//! waits on its server endpoint, ONE notify endpoint every controller's line is bound to (the
//! kernel's frame names the line) and the one-shot of the earliest deadline. Outbound: policyd
//! (does the requester hold the device's class, `i2c.<class>`?) and socd (a controller node's
//! clock, reset and pads, RFC-0106). High slots on purpose, as every driver's. The compatibles
//! it binds are here so init (which resumes it) and i2cd (which resolves a device path to its
//! controller) read one list.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal — the numbers are the contract between init and i2cd
//! TEST_COVERAGE: `test_reject_i2c_window_slot_collision` (below)

use super::SlotPair;

/// The controller nodes this driver binds (init resumes it only when the tree names one,
/// enabled; the first `BUS_MAX` in tree order are driven).
pub const COMPATIBLES: &[&str] = &["spacemit,k1-i2c"];
/// Controllers i2cd drives at most; an enabled controller beyond them stays unused (init names
/// it) and its devices answer `NOT_FOUND`.
pub const BUS_MAX: usize = 4;
/// i2cd's own server endpoint: `READ` / `WRITE` of a device named by its tree path.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The controllers' windows (`device.mmio.i2c`), granted by init before i2cd runs: the n-th
/// enabled controller in tree order lands in the n-th slot; a slot without a controller is empty.
pub const MMIO: [u32; BUS_MAX] = [crate::DEVICE_MMIO_SLOT, 0xFC, 0xFD, 0xFE];
/// RECV half of the ONE interrupt notify endpoint every controller's line is bound to
/// (`irq_bind` target; the frame's payload is the line).
pub const IRQ_NOTIFY: u32 = 0xF3;
/// The one-shot of a transfer's deadline and the bus recovery's pulses.
pub const TIMER: SlotPair = SlotPair::new(0xF5, 0xF4);
/// The CAP_MOVE reply inbox of its outbound calls.
pub const REPLY: SlotPair = SlotPair::new(0xF8, 0xF7);
/// Delegated policy checks of a requester (kernel-attributed) for the device's class.
pub const POLICYD: SlotPair = SlotPair::new(0xF9, REPLY.recv);
/// The route to socd: `BRING_UP` of the controller node.
pub const SOCD: SlotPair = SlotPair::new(0xFA, REPLY.recv);
/// The read-only device tree (RFC-0098 C3): the controller, its devices and their classes.
pub const DEVICE_TREE: u32 = 0xFB;

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::vec::Vec;

    use super::*;
    use crate::RouteKind;

    /// A window slot that is also another declared slot of i2cd, a fleet-wide slot or another
    /// window would be pinned into an occupied slot — the grant would fail at boot.
    #[test]
    fn test_reject_i2c_window_slot_collision() {
        let spec = crate::spec_for(b"i2cd").expect("i2cd is declared");
        let mut taken: Vec<u32> = Vec::new();
        taken.extend([spec.server_slots.send, spec.server_slots.recv]);
        taken.extend([spec.reply_slots.send, spec.reply_slots.recv]);
        for route in spec.routes_to {
            taken.extend([route.slots.send, route.slots.recv]);
            if let RouteKind::PrivateInbox { inbox_send } = route.kind {
                taken.push(inbox_send);
            }
        }
        taken.extend(spec.extra_slots.iter().map(|binding| binding.slot));
        taken.extend([crate::CTRL_SLOTS.send, crate::CTRL_SLOTS.recv]);
        taken.extend([crate::STAGE_FENCE_SLOT, crate::TIME_RIGHT_SLOT]);
        taken.extend(crate::INPUT_MMIO_SLOTS);
        taken.extend(crate::SYSCON_MMIO_SLOTS);
        taken.extend([crate::BLK_PLANE_REQ_SLOT, crate::BLK_PLANE_REPLY.recv]);
        taken.push(crate::BLK_PLANE_REPLY.send);
        assert_eq!(MMIO[0], crate::DEVICE_MMIO_SLOT, "bus 0 keeps the fleet-wide window slot");
        for (i, slot) in MMIO.iter().enumerate() {
            assert!(!taken.contains(slot), "window {i} lands on the taken slot {slot:#x}");
            assert!(!MMIO[..i].contains(slot), "window {i} repeats the slot {slot:#x}");
        }
    }
}
