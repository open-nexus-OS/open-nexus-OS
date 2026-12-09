// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a hart's way to its lock statistics (`sync::class_stats`, TASK-0330 P10): a pointer
//! in its local block, so a lock take pays one range check and two loads instead of resolving
//! the CPU and its table entry.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: every QEMU lane (`KINIT: lock class …` on every hart)
//! INVARIANTS: a block's pointer is written by the boot hart before its hart starts and names
//!   an entry that is never freed or moved

use super::{HartLocal, HartLocalBlock, HART_LOCALS, HART_LOCAL_MAGIC};
use crate::sync::class_stats::{self, HartCells};

/// Points the blocks of CPUs `0..harts` at their cells (the boot hart, after the sizing and
/// before a secondary starts).
pub(super) fn point_blocks(harts: usize) {
    for (cpu, block) in HART_LOCALS.iter().enumerate().take(harts) {
        if let Some(cells) = class_stats::of(cpu) {
            // SAFETY: the boot hart, before a secondary starts; the field is this hart's or of a
            // hart that does not run yet.
            unsafe { (*block.0.get()).cells = cells };
        }
    }
}

/// The executing hart's cells; `None` before the sizing or while `tp` names no block.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
#[inline]
pub(crate) fn hart_cells() -> Option<&'static HartCells> {
    let raw_tp: usize;
    // SAFETY: reading `tp` is side-effect free.
    unsafe {
        core::arch::asm!("mv {o}, tp", o = out(reg) raw_tp, options(nomem, nostack, preserves_flags));
    }
    let offset = raw_tp.wrapping_sub(HART_LOCALS.as_ptr() as usize);
    if offset > core::mem::size_of::<HartLocalBlock>() * (HART_LOCALS.len() - 1)
        || !offset.is_multiple_of(core::mem::align_of::<HartLocalBlock>())
    {
        return None;
    }
    // SAFETY: `offset` leaves a whole, aligned block inside HART_LOCALS. The kernel's `tp` is a
    // block's start whenever it is in range (the trap prologue and `hart_local_adopt` write it),
    // which the magic confirms; a non-null `cells` is a leaked or static entry.
    unsafe {
        let block = raw_tp as *const HartLocal;
        if core::ptr::addr_of!((*block).magic).read() != HART_LOCAL_MAGIC {
            return None;
        }
        core::ptr::addr_of!((*block).cells).read().as_ref()
    }
}
