// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: memory accounting (RFC-0098 C4, TASK-0286 P5). The frame pool, the
//! page tables, the VMO table and each address space's region table already hold
//! the truth; `MmStats` is a read of them, never a second set of counters. This
//! module is the record's wire form (`mm_stats`, syscall 61), the check a caller's
//! buffer must pass, and the bounded logging of exhaustion events (RFC-0087 §1) —
//! pure, so all of it runs on host. The collection itself is `mm::usage` (riscv). What a
//! process pays for and its limit (ADR-0118) is the child module `charge`, pure as well.
//! NOT target-gated; `mod mm` is riscv/none-only, hence the `#[path]` in `lib.rs`.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Unstable (versioned record: `MM_STATS_VERSION`)
//! TEST_COVERAGE: `tests` below; `KSELFTEST: mm frames (…)` and
//!   `metricsd: mm snapshot ok (…)` on every QEMU boot
//! INVARIANTS: the record never names another task; a buffer shorter than the
//!   record is refused, never half-written; an exhaustion is always counted and
//!   logged on the 1st, 2nd, 4th, 8th … occurrence.

/// What a process pays for and its limit (ADR-0118): the account, the charge an object carries,
/// the birth word. Pure like this module, and included with it.
#[path = "charge.rs"]
pub mod charge;

/// The record's layout version (bumped on any field change). v3 (TASK-0333 6b-1, ADR-0077):
/// committed and reserved bytes — a lazy object spans more than it holds. v4 (TASK-0333 6e,
/// ADR-0085): the caller's shared and purgeable bytes, the pressure level and its watermarks,
/// the pages purged since boot. v5 (TASK-0333 6f-1, ADR-0087): the pages held compressed, the
/// bytes and frames their stores hold, the pages brought back since boot. v6 (TASK-0333 6f-2,
/// ADR-0088): the pages on the pager's disk, the pages paged back in and the threads parked on
/// one since boot, whether the boot has its swap key. v7 (TASK-0330 P10): the address spaces
/// alive and the tasks not yet released. v8 (TASK-0111 P0, ADR-0118): the caller's charge and
/// its limit.
pub const MM_STATS_VERSION: u32 = 8;
/// 64-bit fields after the 8-byte header.
pub const MM_STATS_FIELDS: usize = 39;
/// Bytes of the record: `version: u32`, `fields: u32`, then the fields.
pub const MM_STATS_BYTES: usize = 8 + MM_STATS_FIELDS * 8;

/// What `mm_stats` answers: the pool, the objects, and the caller's own space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MmStats {
    /// Memory banks the tree named.
    pub banks: u64,
    /// Frames handed to the pool.
    pub total: u64,
    /// Frames free now.
    pub free: u64,
    /// Frames the tree reserved.
    pub reserved: u64,
    /// Frames the kernel excluded (its image, the tree).
    pub excluded: u64,
    /// Blocks allocated since boot.
    pub allocs: u64,
    /// Blocks returned since boot.
    pub frees: u64,
    /// Requests the pool could not satisfy at all.
    pub exhausted: u64,
    /// Frames holding page tables.
    pub pt_frames: u64,
    /// Live VMOs.
    pub vmos: u64,
    /// Bytes they hold.
    pub vmo_bytes: u64,
    /// Bytes held by physically contiguous (DMA) VMOs.
    pub dma_bytes: u64,
    /// The caller's resident bytes: VMO and kernel-placed regions of its space.
    pub own_rss_bytes: u64,
    /// The part of those that is contiguous-DMA memory.
    pub own_dma_bytes: u64,
    /// Live kernel endpoints (TASK-0333 6a: the objects that die with their last capability,
    /// counted so a loop of exits proves they do).
    pub endpoints: u64,
    /// Live kernel timers.
    pub timers: u64,
    /// Live waitsets.
    pub waitsets: u64,
    /// Live fences.
    pub fences: u64,
    /// Bytes the VMOs hold in frames: an eager object's length, a lazy one's committed pages
    /// (`vmo_bytes` is what they span).
    pub vmo_committed: u64,
    /// The caller's reserved bytes: regions over lazy objects not yet touched (its
    /// `own_rss_bytes` counts only what is committed).
    pub own_reserved_bytes: u64,
    /// The part of the caller's resident bytes over objects another space maps too (v4): a
    /// shared image's text, a shared atlas. Private = `own_rss_bytes - own_shared_bytes`.
    pub own_shared_bytes: u64,
    /// The caller's resident bytes over purgeable objects (v4, RFC-0100 §4): what the kernel may
    /// drop at `warn` and above.
    pub own_purgeable_bytes: u64,
    /// The pressure level now (v4, `pressure::Level` as its wire byte).
    pub pressure_level: u64,
    /// Free frames at or below which the level is `warn` (v4).
    pub watermark_warn: u64,
    /// … `critical`.
    pub watermark_critical: u64,
    /// … `emergency`.
    pub watermark_emergency: u64,
    /// Purgeable pages dropped since boot (v4).
    pub purged_pages: u64,
    /// Pages held compressed now, as records in their objects' stores (v5, ADR-0087).
    pub squeezed_pages: u64,
    /// Bytes the records occupy (whole 64-byte slots, v5).
    pub store_bytes: u64,
    /// Frames the stores hold (v5).
    pub store_frames: u64,
    /// Squeezed pages brought back since boot (v5).
    pub inflated_pages: u64,
    /// Pages swapped now: their sealed records on the pager's disk (v6, ADR-0088).
    pub swapped_pages: u64,
    /// Swapped pages brought back since boot (v6).
    pub page_ins: u64,
    /// Threads parked on a swapped page since boot — a fault or a syscall (v6).
    pub parked_faults: u64,
    /// 1 when the boot has its swap key (the RNG service seeded it), 0 when swap is off (v6).
    pub swap_key: u64,
    /// Address spaces alive now (v7, TASK-0330 P10): a storm of exits brings it back to where
    /// it began (`SELFTEST: exit storm ok (… spaces_left=0 …)`).
    pub spaces: u64,
    /// Tasks born and not yet released — live, dying, or a zombie nobody has reaped (v7).
    pub tasks: u64,
    /// The bytes of the memory objects the caller's process pays for (v8, ADR-0118): what it
    /// created and what exec made for it, for their whole length, until each object's end.
    pub own_charged_bytes: u64,
    /// The limit of that charge (v8); `u64::MAX`: none.
    pub own_limit_bytes: u64,
}

/// A buffer shorter than the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooSmall;

impl MmStats {
    /// The fields in wire order.
    pub fn fields(&self) -> [u64; MM_STATS_FIELDS] {
        [
            self.banks,
            self.total,
            self.free,
            self.reserved,
            self.excluded,
            self.allocs,
            self.frees,
            self.exhausted,
            self.pt_frames,
            self.vmos,
            self.vmo_bytes,
            self.dma_bytes,
            self.own_rss_bytes,
            self.own_dma_bytes,
            self.endpoints,
            self.timers,
            self.waitsets,
            self.fences,
            self.vmo_committed,
            self.own_reserved_bytes,
            self.own_shared_bytes,
            self.own_purgeable_bytes,
            self.pressure_level,
            self.watermark_warn,
            self.watermark_critical,
            self.watermark_emergency,
            self.purged_pages,
            self.squeezed_pages,
            self.store_bytes,
            self.store_frames,
            self.inflated_pages,
            self.swapped_pages,
            self.page_ins,
            self.parked_faults,
            self.swap_key,
            self.spaces,
            self.tasks,
            self.own_charged_bytes,
            self.own_limit_bytes,
        ]
    }

    /// Write the record into `out`; returns the bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, TooSmall> {
        check_out_len(out.len())?;
        out[0..4].copy_from_slice(&MM_STATS_VERSION.to_le_bytes());
        out[4..8].copy_from_slice(&(MM_STATS_FIELDS as u32).to_le_bytes());
        for (i, value) in self.fields().iter().enumerate() {
            out[8 + i * 8..16 + i * 8].copy_from_slice(&value.to_le_bytes());
        }
        Ok(MM_STATS_BYTES)
    }
}

/// A caller's buffer must hold the whole record.
pub fn check_out_len(len: usize) -> Result<(), TooSmall> {
    if len < MM_STATS_BYTES {
        Err(TooSmall)
    } else {
        Ok(())
    }
}

/// Log the `count`-th exhaustion? The 1st, 2nd, 4th, 8th …: a storm stays
/// bounded on the console, the counter holds every one.
pub fn log_exhaustion(count: u64) -> bool {
    count.is_power_of_two()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_is_a_versioned_header_and_the_fields_in_order() {
        let stats = MmStats {
            banks: 2,
            total: 77280,
            free: 1,
            own_dma_bytes: 0x1234,
            fences: 0x77,
            own_reserved_bytes: 0x1234,
            purged_pages: 0x4321,
            inflated_pages: 0x5678,
            swap_key: 1,
            tasks: 0x99,
            own_charged_bytes: 0x30_0000,
            own_limit_bytes: u64::MAX,
            ..Default::default()
        };
        let mut out = [0xffu8; MM_STATS_BYTES + 3];
        assert_eq!(stats.encode(&mut out), Ok(MM_STATS_BYTES));
        assert_eq!(u32::from_le_bytes(out[0..4].try_into().unwrap()), MM_STATS_VERSION);
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), MM_STATS_FIELDS as u32);
        let field = |i: usize| u64::from_le_bytes(out[8 + i * 8..16 + i * 8].try_into().unwrap());
        assert_eq!((field(0), field(1), field(2)), (2, 77280, 1));
        assert_eq!(field(19), 0x1234, "v3's last field keeps its place");
        assert_eq!(field(26), 0x4321, "v4's last field keeps its place");
        assert_eq!(field(30), 0x5678, "v5's last field keeps its place");
        assert_eq!(field(34), 1, "v6 ends with the key's presence");
        assert_eq!(field(36), 0x99, "v7 ends with the tasks not yet released");
        assert_eq!((MM_STATS_VERSION, MM_STATS_FIELDS), (8, 39));
        assert_eq!(field(37), 0x30_0000, "v8: the caller's charge");
        assert_eq!(field(MM_STATS_FIELDS - 1), u64::MAX, "v8 ends with its limit: none");
        assert_eq!(out[MM_STATS_BYTES..], [0xff; 3], "nothing past the record");
    }

    #[test]
    fn test_reject_mm_stats_into_a_short_buffer() {
        let mut out = [0x5au8; MM_STATS_BYTES - 1];
        assert_eq!(MmStats::default().encode(&mut out), Err(TooSmall));
        assert!(out.iter().all(|b| *b == 0x5a), "refused, never half-written");
        assert_eq!(check_out_len(0), Err(TooSmall));
        assert_eq!(check_out_len(MM_STATS_BYTES), Ok(()));
    }

    #[test]
    fn exhaustion_is_logged_on_powers_of_two_and_never_on_zero() {
        let logged: Vec<u64> = (0..=17).filter(|c| log_exhaustion(*c)).collect();
        assert_eq!(logged, [1, 2, 4, 8, 16]);
    }
}
