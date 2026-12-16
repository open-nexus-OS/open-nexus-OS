// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CPU cache maintenance for a non-coherent DMA master (Zicbom): write back (`cbo.clean`) before
//! the device reads, write back and drop (`cbo.flush`) before it writes and before the CPU reads
//! what it wrote. `cbo.inval` is never used, so user mode can never discard data. No-ops off
//! RISC-V hardware.

#[derive(Clone, Copy)]
enum Cbo {
    Clean,
    Flush,
}

/// Write back every cache block `bytes` touches (`cbo.clean`), then fence — before a
/// device reads memory the CPU wrote. Neighbouring bytes in the first and last block
/// are written back too; their contents never change. A no-op off RISC-V hardware.
pub fn cache_clean(bytes: &[u8], block: usize) {
    cbo_range(Cbo::Clean, bytes.as_ptr() as usize, bytes.len(), block);
}

/// Write back and drop every cache block `bytes` touches (`cbo.flush`), then fence —
/// before a device writes the memory, and again before the CPU reads what it wrote.
pub fn cache_flush(bytes: &[u8], block: usize) {
    cbo_range(Cbo::Flush, bytes.as_ptr() as usize, bytes.len(), block);
}

/// [`cache_clean`] over `len` bytes at `addr` — for memory a peer writes, where no `&[u8]` view
/// may exist (`MappedMem`). The caller guarantees `addr..addr + len` lies in its own mapping.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(crate) fn cache_clean_mapped(addr: usize, len: usize, block: usize) {
    cbo_range(Cbo::Clean, addr, len, block);
}

/// [`cache_flush`] over `len` bytes at `addr`, under `cache_clean_mapped`'s contract.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(crate) fn cache_flush_mapped(addr: usize, len: usize, block: usize) {
    cbo_range(Cbo::Flush, addr, len, block);
}

fn cbo_range(op: Cbo, addr: usize, len: usize, block: usize) {
    if len == 0 || !block.is_power_of_two() || block > 4096 {
        return;
    }
    let start = addr & !(block - 1);
    let end = addr.saturating_add(len);
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        let mut at = start;
        while at < end {
            // SAFETY: `at` lies in a cache block that overlaps `addr..addr + len`; a block
            // never crosses a page (block ≤ 4096, both powers of two), so the page is the
            // caller's mapping of that range (its contract). Clean/flush change no memory
            // contents.
            unsafe {
                match op {
                    Cbo::Clean => core::arch::asm!(
                        ".option push",
                        ".option arch, +zicbom",
                        "cbo.clean ({0})",
                        ".option pop",
                        in(reg) at,
                        options(nostack)
                    ),
                    Cbo::Flush => core::arch::asm!(
                        ".option push",
                        ".option arch, +zicbom",
                        "cbo.flush ({0})",
                        ".option pop",
                        in(reg) at,
                        options(nostack)
                    ),
                }
            }
            at += block;
        }
        // Order the maintenance before the doorbell (and every access) that follows.
        // SAFETY: a fence has no operands.
        unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (op, start, end);
    }
}
