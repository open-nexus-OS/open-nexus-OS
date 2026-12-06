// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a scope with the hart's supervisor interrupts masked (TASK-0277) — the building
//! block of `PerCpu` and of the ranked lock (`sync::ranked`), which masks for its whole hold.
//! The spinlock that lived here guarded the kernel lock alone and went with it (TASK-0330
//! P10): every lock of the kernel is a `RankedLock`.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: through its users on the host (`sync::percpu`, `sync::ranked`); the CSR
//!   itself on every QEMU lane
//! PUBLIC API: IrqOffGuard
//! DEPENDS_ON: sstatus.SIE CSR (OS target only)
//! INVARIANTS: SIE is cleared on construction and restored to its prior state on drop.
//! ADR: docs/rfcs/RFC-0022-kernel-smp-v1b-scheduler-hardening-contract.md

/// Atomically clears `sstatus.SIE` and reports whether it was set before.
///
/// Interrupts must be off *before* a lock is taken: a trap taken while holding it on the same
/// hart would re-enter and deadlock.
#[inline(always)]
fn irq_save_disable() -> bool {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SIE_BIT: usize = 1 << 1;
        let prev: usize;
        // SAFETY: csrrci atomically clears SIE and returns the prior sstatus;
        // masking supervisor interrupts has no memory-safety implications.
        unsafe {
            core::arch::asm!(
                "csrrci {prev}, sstatus, 2",
                prev = out(reg) prev,
                options(nomem, nostack, preserves_flags)
            );
        }
        prev & SIE_BIT != 0
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        false
    }
}

/// Re-enables `sstatus.SIE`. Only called when `irq_save_disable` reported it set.
#[inline(always)]
fn irq_restore(was_enabled: bool) {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        if was_enabled {
            // SAFETY: setting SIE re-enables supervisor interrupts; the caller
            // observed SIE set before the paired irq_save_disable.
            unsafe {
                core::arch::asm!(
                    "csrrsi zero, sstatus, 2",
                    options(nomem, nostack, preserves_flags)
                );
            }
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = was_enabled;
    }
}

/// RAII scope with supervisor interrupts masked: SIE is cleared on
/// construction and restored to its prior state on drop.
///
/// Building block for `PerCpu`, the ranked lock and other CPU-local critical sections that
/// need trap-reentrancy protection.
pub struct IrqOffGuard {
    was_enabled: bool,
}

impl IrqOffGuard {
    #[inline]
    pub fn new() -> Self {
        Self { was_enabled: irq_save_disable() }
    }
}

impl Default for IrqOffGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for IrqOffGuard {
    fn drop(&mut self) {
        irq_restore(self.was_enabled);
    }
}
