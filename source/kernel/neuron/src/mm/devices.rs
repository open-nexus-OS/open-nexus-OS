// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the kernel's live device table (TASK-0246 P1, RFC-0098 C4) — the one owner
//! of each device's description (`crate::dma_reach::DeviceTable`, host-proven).
//! `device_cap_create` registers init's descriptor here and the capability names the
//! record (`DeviceMmio { dev, .. }`); `vmo_create` allocates a device's memory within
//! the record's DMA reach and `vmo_runs` answers in its bus addresses. Beside the table,
//! under the same lock, who drives each device (ADR-0109, RFC-0134: `device_tenure::Tenures`):
//! `claim` makes the caller's process the steward, `may_name` is the door of `vmo_runs`,
//! `steward_gone` ends a dead process's tenures. The devices without a steward are also one
//! atomic word, which the object table reads at an object's end — a registry lock is never
//! taken under it (`sync::lock_rank`).
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the table rules are host-tested in `crate::dma_reach`, the tenure rules in
//!   `crate::device_tenure`; the wiring by `KSELFTEST: vmo reach ok (…)`, `KSELFTEST: device
//!   tenure ok (…)` and every driver's first DMA on every boot
//! INVARIANTS: one table, one lock (a registry: never held across an allocation or a log
//!   line); a record is immutable once registered and never retired while a
//!   capability names it; the unclaimed word is written only under the lock, and it is the
//!   stewards' image at every release of it; no process whose exit ran its `steward_gone` is a
//!   steward afterwards.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::device_tenure::{ClaimRefusal, Commit, DeviceMask, Tenures};
use crate::dma_reach::{DeviceDesc, DeviceId, DeviceTable, DmaReach, TableError, MAX_DEVICES};
use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;

struct Registry {
    table: DeviceTable,
    tenures: Tenures,
}

impl Registry {
    /// The stewards' image for the object table, before the lock is released.
    fn publish(&self) {
        UNCLAIMED.store(self.tenures.unclaimed().bits(), Ordering::SeqCst);
    }
}

static TABLE: RankedLock<Registry> = RankedLock::new(
    Class::Registry,
    Registry { table: DeviceTable::new(), tenures: Tenures::new() },
);

/// The devices without a steward, one bit each: every device until its first claim. Written
/// under the registry lock; read by an object's end and a claim's walk inside their hold of the
/// object table. What orders a reader after a writer is a lock handed over or the program's own
/// order, so any ordering would do; `SeqCst` asks for nothing less.
static UNCLAIMED: AtomicU64 = AtomicU64::new(u64::MAX);

/// How often a claim looks again when exits pass between its two holds.
const CLAIM_LOOKS: usize = 4;

/// The record for `desc` (the existing one when the window is already described
/// identically).
pub fn register(desc: DeviceDesc) -> Result<DeviceId, TableError> {
    TABLE.lock().table.register(desc)
}

/// What the device `dev` can address (`None`: no such record).
pub fn reach(dev: DeviceId) -> Option<DmaReach> {
    TABLE.lock().table.get(dev).map(|d| d.reach)
}

/// Whether the device `dev` does not snoop the CPU caches (`None`: no such record) — what an
/// object made for it needs cleaned before it reads a CPU write (ADR-0092).
pub fn noncoherent(dev: DeviceId) -> Option<bool> {
    TABLE.lock().table.get(dev).map(|d| d.noncoherent)
}

/// Drop a record no capability names (the kernel selftest's synthetic devices). The next
/// device of that id is born without a steward.
pub fn retire(dev: DeviceId) -> Result<(), TableError> {
    let mut registry = TABLE.lock();
    registry.table.retire(dev)?;
    registry.tenures.retired(dev);
    registry.publish();
    Ok(())
}

/// The devices without a steward now (ADR-0109): what an object named to them waits for.
pub fn unclaimed() -> DeviceMask {
    DeviceMask::from_bits(UNCLAIMED.load(Ordering::SeqCst))
}

/// Whether `process` may name memory to `dev`: only its steward (RFC-0134).
pub fn may_name(dev: DeviceId, process: u32) -> bool {
    TABLE.lock().tenures.may_name(dev, process).is_ok()
}

/// `process` — a leader's pid — becomes the steward of `dev` (RFC-0134); `Ok(true)` when the
/// steward changed, `Ok(false)` for the steward's own claim again. From the return on, the
/// device counts as claimed: the caller's walk of the parked objects comes after.
///
/// `lives` answers whether the process's exit is not claimed yet, and is asked with no lock
/// held. A thread may get here after its leader's exit ran `steward_gone`; a claim written then
/// would make a dead process the steward for good. So the commit holds only if no exit passed
/// between the hold before the look and the hold of the commit (`Tenures::commit_claim`): an
/// exit claimed before the look is seen by it, one that passed `steward_gone` after it changed
/// the count.
pub fn claim(dev: DeviceId, process: u32, lives: impl Fn() -> bool) -> Result<bool, ClaimRefusal> {
    for _ in 0..CLAIM_LOOKS {
        let seen = TABLE.lock().tenures.exits();
        if !lives() {
            // Its capability table is gone with its exit's claim: it holds no device.
            return Err(ClaimRefusal::NoDevice);
        }
        let mut registry = TABLE.lock();
        if registry.table.get(dev).is_none() {
            return Err(ClaimRefusal::NoDevice);
        }
        if let Commit::Steward { changed } = registry.tenures.commit_claim(seen, dev, process)? {
            registry.publish();
            return Ok(changed);
        }
    }
    // Exits kept passing between the holds: the caller's start fails and may be tried again.
    Err(ClaimRefusal::Held)
}

/// The task `pid` ended, whatever the cause: every device it was the steward of has none from
/// here on (a thread's pid is no steward's: nothing changes). Called by the exit funnel before
/// anything the task held is dropped, so an object that ends with it finds the device
/// unclaimed. One line per device, after the lock.
pub fn steward_gone(pid: u32) {
    let left = {
        let mut registry = TABLE.lock();
        let left = registry.tenures.steward_gone(pid);
        if !left.is_empty() {
            registry.publish();
        }
        left
    };
    for dev in (1..=MAX_DEVICES as DeviceId).filter(|&dev| left.contains(dev)) {
        log_info!(target: "mm", "KINIT: device orphaned (dev={} pid={})", dev, pid);
    }
}
