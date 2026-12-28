// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a task's process lock holds (TASK-0330 P10, RFC-0102 rank 2) — its capability
//! table, its lifecycle (`task::life`) and its estate, so one hold reads `Live` and gives. The
//! guard an IPC path takes derefs to the table: it looks a slot up and sees nothing else.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `task::life` (host); every QEMU lane, the lock order on the
//!   rank-check lanes
//! INVARIANTS: two processes are held in ascending pid; whatever is given from outside is given
//!   in a hold that reads `Live`; what a hold takes out (a table, a pin) is dropped after it;
//!   a process's account (ADR-0118) is given once, at its birth by the one loader, and is
//!   charged with this lock released — a hold only clones the reference

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::accounting::charge::{Account, NO_LIMIT};
use crate::cap::{CapTable, PinnedEndpoint};
use crate::image_allocs::ImageAllocs;
use crate::mm::AsHandle;
use crate::sync::ranked::RankedGuard;
use crate::task::life;
use crate::task::ExitReason;

/// What the process lock holds. In this order: the table beside the lock's own word — an IPC
/// path takes the lock for a slot and touches nothing behind it.
#[repr(C)]
pub struct Process {
    pub caps: CapTable,
    pub life: Life,
}

impl Process {
    pub(super) const fn new() -> Self {
        Self { caps: CapTable::empty(), life: Life::new(Estate::new()) }
    }

    /// The account the process pays its memory objects from (ADR-0118), for a caller that
    /// charges it after this hold. `None`: the kernel's own task and what it starts itself —
    /// nothing born through the loader.
    pub fn account(&self) -> Option<Arc<Account>> {
        self.life.estate.account.clone()
    }

    /// `(charged, limit)` of its account in bytes, read in this hold; `(0, NO_LIMIT)` without
    /// one.
    pub fn charge_figures(&self) -> (u64, u64) {
        let account = self.life.estate.account.as_ref();
        account.map_or((0, NO_LIMIT), |account| (account.charged(), account.limit()))
    }
}

/// A task's lifecycle as the kernel holds it.
pub type Life = life::Life<Estate, ExitReason>;

/// What a task owns besides its capability table.
pub struct Estate {
    /// The address space it runs in, until its release (`Record::space` is its dispatch's copy).
    pub space: Option<AsHandle>,
    /// The endpoint it bound for its children's deaths (TASK-0333 6a, like a timer's notify
    /// endpoint): every child's exit funnel writes one `OP_CHILD_EXITED` frame into it. Held,
    /// not named: while it is bound the id is that endpoint's — dead, it takes no frame, and no
    /// new endpoint gets the id (so nothing walks the tasks at its death).
    pub exit_notify: Option<PinnedEndpoint>,
    /// The frame-pool blocks backing its image (`exec` records; its exit's claim takes them).
    pub image_allocs: ImageAllocs,
    /// The VMOs its capabilities named when it exited (TASK-0333 6a, RFC-0100 §1): the zombie
    /// carries them to its reap, where the ones nobody else names or maps are freed together
    /// with what its address space mapped.
    pub orphan_vmos: Vec<u32>,
    /// The slot that seeded its bootstrap endpoint.
    pub bootstrap_slot: Option<usize>,
    /// A thread's stack region in its process's space (RFC-0124 §4: the guard page and the
    /// stack above it, `mm::vm_ops::map_stack`), released when the thread is reaped.
    pub stack: Option<(usize, usize)>,
    /// The exit a thread of this process asked for it (`exit`, a fault — ADR-0105), left for
    /// the leader's own hart when the leader runs elsewhere: what its kill order ends it with.
    pub ended: Option<(i32, ExitReason)>,
    /// ADR-0082: its parent may `task_kill` it and the kernel's last resort may take it. Set by
    /// the parent at `exec_vmo`, never by the task about itself.
    pub killable: bool,
    /// ADR-0082: how many threads this leader's exit took (the reap's proof line).
    pub threads_taken: u8,
    /// ADR-0082: when its parent froze it (`Thread::frozen` is the flag) — the proof line's
    /// clock.
    pub frozen_at: u64,
    /// ADR-0118: what the process pays for and its limit — a leader's, given by `exec_vmo` at
    /// the birth and never changed; a limited spawner's child holds the spawner's own. The
    /// objects charged to it hold it too, so it lives as long as the last of them. `None` for
    /// a thread (it pays from its process's) and for a task the loader did not make.
    pub account: Option<Arc<Account>>,
}

impl Estate {
    /// What a task owns before it is born.
    pub const fn new() -> Self {
        Self {
            space: None,
            exit_notify: None,
            image_allocs: ImageAllocs::new(),
            orphan_vmos: Vec::new(),
            bootstrap_slot: None,
            stack: None,
            ended: None,
            killable: false,
            threads_taken: 0,
            frozen_at: 0,
            account: None,
        }
    }
}

/// A process lock, held for its capability table.
pub struct Caps<'a>(pub(super) RankedGuard<'a, Process>);

impl core::ops::Deref for Caps<'_> {
    type Target = CapTable;
    fn deref(&self) -> &CapTable {
        &self.0.caps
    }
}

impl core::ops::DerefMut for Caps<'_> {
    fn deref_mut(&mut self) -> &mut CapTable {
        &mut self.0.caps
    }
}

impl Caps<'_> {
    /// Whether the process is `Live` in this hold: what another task gives into the table is
    /// given only then (its exit's claim takes the table in a hold of this lock).
    pub fn live(&self) -> bool {
        self.0.life.is_live()
    }
}
