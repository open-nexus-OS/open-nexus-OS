// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the supervision path's time and the event of an exhausted budget (TASK-0365 P4,
//! RFC-0120 amendment 2026-12-07). init derives a third right from the root — the supervision
//! right — and binds it to itself: a restart starts within one period whatever spins in the
//! fair class. And init binds an endpoint to the root right (`time_right::watch`): every
//! reservation below the root that runs out of its budget — a chain service's, an app's, init's
//! own — arrives here as one `OP_BUDGET_EXHAUSTED` frame per episode, named on the console.
//! What a supervisor does about a service that keeps running out (demote, revoke) is not
//! decided here: the event and the count are.
//!
//! Boot proof, every boot: before the supervision reservation is bound with its real period,
//! init binds the same share in the contract's shortest period, runs through that budget and
//! must hear its own exhaustion on the endpoint — the whole path (the queue's enforcement, the
//! table's books, the kernel's delivery, the capability's watch) with nothing staged.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `init: budget exhausted event ok`, `init: supervision right ok`; the
//!   rule in `nexus-sched/tests/watch.rs`, the kernel's side in `KSELFTEST: budget exhausted
//!   event ok`; the table in `service_topology_tests.rs`

use crate::bootstrap::diag::Line;
use crate::bootstrap::CtrlChannel;
use crate::os_payload::*;
use crate::service_topology::SUPERVISION;
use core::fmt::Write as _;

/// Tasks named on the console per boot, each once.
const NAMED: usize = 16;
/// The boot proof's period: the contract's shortest (its budget: the share of it).
const PROOF_PERIOD_NS: u64 = nexus_sched::time_right::PERIOD_MIN_NS;
/// The longest the boot proof runs before it says it heard nothing.
const PROOF_LIMIT_NS: u64 = 200_000_000;

/// init's watch on the root right.
pub(crate) struct BudgetWatch {
    ep: Option<u32>,
    /// The tasks named so far (0: free).
    named: [u32; NAMED],
    /// The line that says the names ran out was printed.
    full: bool,
}

impl BudgetWatch {
    /// Binds the watch and the supervision reservation, and proves the event once.
    pub(crate) fn start(ctrl_channels: &[CtrlChannel]) -> Self {
        let ep = nexus_abi::ipc_endpoint_create_v2(ENDPOINT_FACTORY_CAP_SLOT, 8).ok();
        let root = crate::bootstrap::resume::root_right();
        let watching = match (ep, root) {
            (Some(ep), Some(root)) => nexus_abi::time_right::watch(root, ep).is_ok(),
            _ => false,
        };
        if !watching {
            debug_write_bytes(b"init: FAIL budget watch (no event of an exhausted budget)\n");
        }
        let mut watch = Self { ep: ep.filter(|_| watching), named: [0; NAMED], full: false };
        watch.supervise(ctrl_channels);
        watch
    }

    /// The endpoint the frames arrive on — a member of the responder's waitset.
    pub(crate) fn ep(&self) -> Option<u32> {
        self.ep
    }

    /// The supervision reservation: the proof first, then the real period.
    fn supervise(&mut self, ctrl_channels: &[CtrlChannel]) {
        let Some(right) = crate::bootstrap::resume::supervision_right() else {
            debug_write_bytes(b"init: FAIL supervision right (derive)\n");
            return;
        };
        self.prove(right, ctrl_channels);
        match nexus_abi::time_right::bind(right, SUPERVISION.share_ppm, SUPERVISION.period_ns) {
            Ok(hart) => {
                let mut line = Line::new();
                let (share, period) = (SUPERVISION.share_ppm, SUPERVISION.period_ns);
                let _ = write!(
                    line,
                    "init: supervision right ok (share_ppm={share} period_ns={period} hart={hart})"
                );
                line.emit();
            }
            Err(_) => debug_write_bytes(b"init: FAIL supervision right (bind)\n"),
        }
    }

    /// init runs through a budget of its own and hears of it.
    fn prove(&mut self, right: nexus_abi::Cap, ctrl_channels: &[CtrlChannel]) {
        let me = nexus_abi::pid().unwrap_or(0);
        let share = SUPERVISION.share_ppm;
        if self.ep.is_none() || nexus_abi::time_right::bind(right, share, PROOF_PERIOD_NS).is_err()
        {
            debug_write_bytes(b"init: FAIL budget exhausted event (bind)\n");
            return;
        }
        let start = nexus_abi::nsec().unwrap_or(0);
        let mut heard = None;
        let mut waited = 0;
        while heard.is_none() && waited < PROOF_LIMIT_NS {
            while let Some((task, run_outs)) = self.recv() {
                if task == me {
                    heard = Some(run_outs);
                } else {
                    self.name(task, run_outs, ctrl_channels);
                }
            }
            waited = nexus_abi::nsec().unwrap_or(start).saturating_sub(start);
        }
        match heard {
            Some(run_outs) => {
                let mut line = Line::new();
                let us = waited / 1_000;
                let _ = write!(line, "init: budget exhausted event ok (us={us} n={run_outs})");
                line.emit();
            }
            None => debug_write_bytes(b"init: FAIL budget exhausted event (none heard)\n"),
        }
    }

    /// One frame off the endpoint without waiting: `(task, run_outs)`.
    fn recv(&self) -> Option<(u32, u32)> {
        let ep = self.ep?;
        let mut buf = [0u8; 32];
        let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
        let flags = nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE;
        let n = nexus_abi::ipc_recv_v1(ep, &mut hdr, &mut buf, flags, 0).ok()?;
        let frame = buf.get(..(n as usize).min(buf.len()))?;
        // Anything else on the endpoint is not the kernel's frame: dropped, never trusted.
        let (task, run_outs, _right) =
            nexus_abi::time_right::decode_budget_exhausted(frame).unwrap_or((0, 0, 0));
        Some((task, run_outs))
    }

    /// The frames that arrived since the last wake, named.
    pub(crate) fn drain(&mut self, ctrl_channels: &[CtrlChannel]) {
        while let Some((task, run_outs)) = self.recv() {
            self.name(task, run_outs, ctrl_channels);
        }
    }

    /// `init: budget exhausted svc=<name> pid= n=` once per task of a boot — the first time its
    /// budget runs out; what follows is the kernel's count in the next frame (boot spends budgets:
    /// one line per frame would bury the task that runs out in steady use).
    fn name(&mut self, task: u32, run_outs: u32, ctrl_channels: &[CtrlChannel]) {
        if task == 0 {
            return;
        }
        if self.named.contains(&task) {
            return;
        }
        let Some(free) = self.named.iter_mut().find(|slot| **slot == 0) else {
            if !self.full {
                self.full = true;
                debug_write_bytes(b"init: budget exhausted (further tasks are not named)\n");
            }
            return;
        };
        *free = task;
        let me = nexus_abi::pid().unwrap_or(0);
        let svc = match ctrl_channels.iter().find(|chan| chan.pid == task) {
            Some(chan) => chan.svc_name,
            None if task == me => "init",
            None => "app",
        };
        let mut line = Line::new();
        let _ = write!(line, "init: budget exhausted svc={svc} pid={task} n={run_outs}");
        line.emit();
    }
}
