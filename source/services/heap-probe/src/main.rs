// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: heap-probe — a process with an app's memory limit and the runtime's own heap
//! (TASK-0111 P0, ADR-0118). It asks for its whole limit in one piece and must be refused with
//! nothing changed and the heap still serving; when its limit allows it, it then holds 256 MiB
//! in blocks the heap grows for, every byte written and read back, frees them and takes them
//! again without another growth. It holds no capability: the kernel's memory record, its own
//! heap and the console are all it uses. Its exit status is its verdict (0: every proof held).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU and board (`SELFTEST: heap limit refuse ok (`, `SELFTEST: heap grow 256m
//!   ok (`); the figures in `tests/plan.rs`

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> Result<(), &'static str> {
    probe::run()
}

#[cfg(nexus_env = "host")]
fn main() {
    println!("heap-probe: host mode - the probe runs on the OS (QEMU markers)");
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
extern crate alloc;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod probe {
    use alloc::vec::Vec;

    use heap_probe::{grows, refused_request, BLOCKS, BLOCK_BYTES, GROW_BYTES};
    use nexus_abi::{DebugLine, MmStats};
    use nexus_service_entry::os::heap_stats;

    type Verdict = Result<(), &'static str>;

    pub(super) fn run() -> Verdict {
        let limit = stats()?.own_limit_bytes;
        said("SELFTEST: heap limit refuse FAIL (why=", refuse(limit))?;
        if grows(limit) {
            said("SELFTEST: heap grow 256m FAIL (why=", grow())?;
        }
        Ok(())
    }

    /// Names a failed proof on the console; the process then ends with a non-zero status.
    fn said(prefix: &'static str, verdict: Verdict) -> Verdict {
        if let Err(why) = verdict {
            DebugLine::new().put(prefix.as_bytes()).str(why).put(b")").emit();
        }
        verdict
    }

    fn stats() -> Result<MmStats, &'static str> {
        nexus_abi::mm_stats().map_err(|_| "stats")
    }

    /// One block of `len` bytes, every one written with `fill`.
    fn block(len: usize, fill: u8) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).ok()?;
        bytes.resize(len, fill);
        Some(bytes)
    }

    /// The whole limit in one piece: refused, nothing charged, and the heap serves on.
    fn refuse(limit: u64) -> Verdict {
        let want = refused_request(limit).ok_or("no limit")?;
        let before = stats()?;
        let mut bytes: Vec<u8> = Vec::new();
        if bytes.try_reserve_exact(want).is_ok() {
            return Err("granted");
        }
        let after = stats()?;
        if after.own_charged_bytes != before.own_charged_bytes {
            return Err("charged");
        }
        if heap_stats().refused == 0 {
            return Err("not the heap's refusal");
        }
        // Refused is not broken: a smaller request is served, from memory that is there.
        let small = block(BLOCK_BYTES, 0x5A).ok_or("small refused")?;
        if small.iter().any(|byte| *byte != 0x5A) {
            return Err("small wrong");
        }
        DebugLine::new()
            .put(b"SELFTEST: heap limit refuse ok (want=")
            .u64(want as u64)
            .put(b" charged=")
            .u64(after.own_charged_bytes)
            .put(b" limit=")
            .u64(limit)
            .put(b")")
            .emit();
        Ok(())
    }

    /// The mark of block `n`: no two neighbours share it.
    fn mark(n: usize) -> u8 {
        (n % 251) as u8 + 1
    }

    /// Every block of the growth, held at once.
    fn blocks() -> Result<Vec<Vec<u8>>, &'static str> {
        let mut held = Vec::new();
        held.try_reserve_exact(BLOCKS).map_err(|_| "list")?;
        for n in 0..BLOCKS {
            held.push(block(BLOCK_BYTES, mark(n)).ok_or("refused")?);
        }
        Ok(held)
    }

    fn grow() -> Verdict {
        let before = stats()?;
        let held = blocks()?;
        let during = stats()?;
        // Read back after the last was written: a block that shared memory with another would
        // carry the later one's mark.
        if held.iter().enumerate().any(|(n, bytes)| bytes.iter().any(|byte| *byte != mark(n))) {
            return Err("overlap");
        }
        if during.own_rss_bytes.saturating_sub(before.own_rss_bytes) < GROW_BYTES * 9 / 10 {
            return Err("not committed");
        }
        if during.own_charged_bytes > during.own_limit_bytes {
            return Err("past the limit");
        }
        let grown = heap_stats();
        drop(held);
        // What was freed serves again: the same blocks, not one growth more.
        drop(blocks()?);
        if heap_stats().extents != grown.extents {
            return Err("grew again");
        }
        DebugLine::new()
            .put(b"SELFTEST: heap grow 256m ok (bytes=")
            .u64(GROW_BYTES)
            .put(b" extents=")
            .u64(grown.extents as u64)
            .put(b" charged=")
            .u64(during.own_charged_bytes)
            .put(b" limit=")
            .u64(during.own_limit_bytes)
            .put(b")")
            .emit();
        Ok(())
    }
}
