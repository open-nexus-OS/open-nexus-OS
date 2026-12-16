// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A DMA object's runs as a net driver addresses them: a buffer's bus address is computed from
//! its index through the runs, never taken from the stack.

/// The bus address of `len` bytes at `offset` of a DMA object laid out as `runs` (in order),
/// or `None` if the range is not inside ONE run. Shared by every net driver.
pub fn bus_at(runs: &[nexus_abi::DmaRun], offset: usize, len: usize) -> Option<u64> {
    let (offset, len) = (u64::try_from(offset).ok()?, u64::try_from(len).ok()?);
    let mut start = 0u64;
    for run in runs {
        let end = start.checked_add(run.len)?;
        if offset < end {
            return (offset.checked_add(len)? <= end)
                .then(|| run.bus.checked_add(offset - start))
                .flatten();
        }
        start = end;
    }
    None
}
