// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the system under the broker on the OS (`sys::Sys`) — the capabilities it holds
//! and the calls it makes. Three endpoint pairs are minted once at start through init's
//! control plane: the done endpoint (every worker holds SEND to it and to nothing else),
//! the child-death endpoint (the kernel's notices) and the job clock's. A worker process is
//! made from the sealed image init handed over (ADR-0080, ADR-0074), named
//! `pinched-worker.<slot>` — the kernel's id of that name is how its answers are told from
//! another worker's — and granted its three standing capabilities before its first run; a
//! job's object and source are granted for the length of the job into the worker's declared
//! slots, which the worker empties before it answers.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched isolation ok` / `pinched queue ok`; the
//!   contract it serves is host-tested in tests/contract.rs
//! ADR: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md

use alloc::vec::Vec;

use nexus_abi::Rights;
use nexus_ipc::route::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::timer::{NotifyTimer, Waitset};
use nexus_ipc::{IpcError, KernelClient, KernelServer, SlotPair, Wait};
use nexus_service_topology::slots::{pinched as own, pinched_worker as worker};

use super::{emit_line, trusted};
use crate::dispatch::MAX_WORKER_PROCESSES;
use crate::protocol::{Event, Header, WorkerJob, DONE_MAGIC, HDR_CANCEL_OFFSET};
use crate::sys::{Sent, Sys, WorkerIds};
use crate::MAX_JOB_ELEMS;

/// A worker's stack, in pages: the decoders keep their tables on the heap.
const WORKER_STACK_PAGES: usize = 16;
/// The names workers run under, by table slot (RFC-0004: the name is the identity).
const WORKER_NAMES: [&str; MAX_WORKER_PROCESSES] = [
    "pinched-worker.0",
    "pinched-worker.1",
    "pinched-worker.2",
    "pinched-worker.3",
    "pinched-worker.4",
    "pinched-worker.5",
    "pinched-worker.6",
    "pinched-worker.7",
];

/// What the broker holds for one worker process.
struct Process {
    pid: u32,
    /// The wake fence: its value is the sequence number of the job to run.
    fence: u32,
    /// The control object: the record of the job to run.
    control: u32,
}

/// The broker's capabilities and its calls.
pub(super) struct System {
    waitset: Waitset,
    done: KernelServer,
    /// SEND to the done endpoint, cloned into every worker.
    done_send: u32,
    exits: KernelClient,
    timer: NotifyTimer,
    armed_ns: Option<u64>,
    processes: [Option<Process>; MAX_WORKER_PROCESSES],
    has_image: bool,
    /// Staging for the trusted kinds, allocated once.
    io_buf: Vec<u8>,
}

/// A private endpoint pair from init (the endpoint factory's holder): `(send, recv)`.
fn mint() -> Option<(u32, u32)> {
    match route::route_with_nonce(b"@mint-pair", NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

impl System {
    /// Mints the broker's endpoints, binds its children's deaths and its clock, and builds
    /// the waitset over them and the server's endpoint. `None` names why on the console.
    pub(super) fn new(server_recv: u32) -> Option<Self> {
        let (Some(done), Some(exits), Some(clock)) = (mint(), mint(), mint()) else {
            emit_line("pinched: FAIL endpoints (mint)");
            return None;
        };
        if nexus_abi::child_exit_bind(Some(exits.0)).is_err() {
            emit_line("pinched: FAIL child exit bind");
            return None;
        }
        let timer = NotifyTimer::bind(SlotPair::new(clock.0, clock.1)).ok()?;
        let waitset = Waitset::over(&[server_recv, done.1, exits.1, clock.1]).ok()?;
        let mut image = nexus_abi::CapQuery::default();
        let has_image =
            nexus_abi::cap_query(own::WORKER_IMAGE, &mut image).is_ok() && image.len != 0;
        if !has_image {
            emit_line("pinched: no worker image (untrusted jobs unavailable)");
        }
        Some(Self {
            waitset,
            done: KernelServer::new_with_slots(done.1, done.0).ok()?,
            done_send: done.0,
            exits: KernelClient::new_with_slots(exits.0, exits.1).ok()?,
            timer,
            armed_ns: None,
            processes: [const { None }; MAX_WORKER_PROCESSES],
            has_image,
            io_buf: Vec::with_capacity(MAX_JOB_ELEMS * 4),
        })
    }

    /// Blocks until a request, a worker's answer, a child's death or the clock is pending,
    /// or a client's queue armed writable has room.
    pub(super) fn wait(&self) {
        let _ = self.waitset.wait();
    }

    /// The next answer on the done endpoint: the kernel's id of its sender and its length.
    pub(super) fn next_done(&mut self, frame: &mut [u8]) -> Option<(u64, usize)> {
        let (len, sender, moved) =
            self.done.recv_request_with_meta_into(Wait::NonBlocking, frame).ok()?;
        // A worker has nothing to move; whatever it moved is closed by dropping it.
        drop(moved);
        Some((sender, len))
    }

    /// The next child that ended, reaped: its process id.
    pub(super) fn next_exit(&mut self) -> Option<u32> {
        // Each notice is a wake, not the truth: the zombie table is.
        let mut notice = [0u8; 32];
        while self.exits.recv_into(Wait::NonBlocking, &mut notice).is_ok() {}
        nexus_abi::wait_nohang().ok().flatten().map(|(pid, _)| pid)
    }

    /// Whether the job clock fired since the last pass.
    pub(super) fn clock_fired(&mut self) -> bool {
        let fired = self.timer.drain();
        if fired {
            self.armed_ns = None;
        }
        fired
    }

    fn grant(pid: u32, cap: u32, rights: Rights, slot: u32) -> bool {
        nexus_abi::cap_transfer_to_slot(pid, cap, rights, slot).is_ok()
    }
}

impl Sys for System {
    fn now_ns(&mut self) -> u64 {
        nexus_abi::nsec().unwrap_or(0)
    }

    fn close(&mut self, cap: u32) {
        let _ = nexus_abi::cap_close(cap);
    }

    fn write_header(&mut self, object: u32, header: &Header) {
        if nexus_abi::vmo_write(object, 0, &header.encode()).is_err() {
            emit_line("pinched: FAIL finish (hdr write)");
        }
    }

    fn header_done(&mut self, object: u32) -> bool {
        let mut magic = [0u8; 4];
        nexus_abi::vmo_read(object, 0, &mut magic).is_ok()
            && u32::from_le_bytes(magic) == DONE_MAGIC
    }

    fn seal(&mut self, object: u32) -> bool {
        // Sealed already (its client did it) is as good: the object has no writer either way.
        nexus_abi::vmo_seal(object).is_ok()
    }

    fn set_cancel(&mut self, object: u32) {
        let _ = nexus_abi::vmo_write(object, HDR_CANCEL_OFFSET, &1u32.to_le_bytes());
    }

    fn send_event(&mut self, events: u32, event: &Event) -> Sent {
        match KernelServer::send_on_cap(events, &event.encode()) {
            Ok(()) => Sent::Delivered,
            // A full queue, or a frozen client's: owed until it has room.
            Err(IpcError::WouldBlock | IpcError::Kernel(nexus_abi::IpcError::Frozen)) => Sent::Full,
            Err(_) => Sent::Dead,
        }
    }

    fn arm_writable(&mut self, events: u32) {
        if self.waitset.arm_writable(events).is_err() {
            emit_line("pinched: FAIL event owed (no writable arm)");
        }
    }

    fn run_trusted(&mut self, kind: u8, params: &[u8], object: u32) -> Header {
        trusted::run(kind, params, object, &mut self.io_buf)
    }

    fn has_worker_image(&mut self) -> bool {
        self.has_image
    }

    fn spawn_worker(&mut self, index: usize) -> Option<WorkerIds> {
        let name = WORKER_NAMES.get(index)?;
        // ADR-0118: a worker parses a client's untrusted input — killable (ADR-0082) and so
        // limited, by the memory authority's rule for an app on this machine. A machine whose
        // size cannot be read gives one page: the worker is not started, never unlimited.
        let frame = nexus_abi::FRAME_BYTES;
        let total = nexus_abi::mm_stats().map_or(0, |mm| mm.total.saturating_mul(frame));
        let birth = nexus_abi::Birth::app(memd::limit::for_app(total, None));
        let pid =
            nexus_abi::exec_vmo(own::WORKER_IMAGE, WORKER_STACK_PAGES, 0, name, birth).ok()?;
        let made = (|| {
            let fence = nexus_abi::fence_create().ok()?;
            let Ok(control) = nexus_abi::vmo_create(4096) else {
                let _ = nexus_abi::cap_close(fence);
                return None;
            };
            // The worker reads its job's record and never writes it: a read-only alias.
            let record = nexus_abi::vmo_share_readonly(control);
            let granted = Self::grant(pid, fence, Rights::WAIT, worker::WAKE_FENCE)
                && Self::grant(pid, self.done_send, Rights::SEND, worker::DONE_SEND)
                && record.is_ok_and(|alias| {
                    let ok = Self::grant(pid, alias, Rights::MAP, worker::CONTROL);
                    let _ = nexus_abi::cap_close(alias);
                    ok
                });
            if granted && nexus_abi::task_resume(pid).is_ok() {
                Some(Process { pid, fence, control })
            } else {
                let _ = nexus_abi::cap_close(fence);
                let _ = nexus_abi::cap_close(control);
                None
            }
        })();
        let Some(process) = made else {
            emit_line("pinched: FAIL worker start (grants)");
            let _ = nexus_abi::task_kill(pid);
            return None;
        };
        self.processes[index] = Some(process);
        Some(WorkerIds { pid, sid: nexus_abi::service_id_from_name(name.as_bytes()) })
    }

    fn start_job(
        &mut self,
        index: usize,
        job: &WorkerJob,
        object: u32,
        source: Option<u32>,
    ) -> bool {
        let Some(process) = self.processes.get(index).and_then(Option::as_ref) else {
            return false;
        };
        // Thawed first (a refusal says it was not frozen: its first job).
        let _ = nexus_abi::task_resume(process.pid);
        Self::grant(process.pid, object, Rights::MAP, worker::JOB)
            && source.map_or(true, |s| Self::grant(process.pid, s, Rights::MAP, worker::SOURCE))
            && nexus_abi::vmo_write(process.control, 0, &job.encode()).is_ok()
            && nexus_abi::fence_signal(process.fence, u64::from(job.seq)).is_ok()
    }

    fn freeze(&mut self, index: usize) {
        if let Some(process) = self.processes.get(index).and_then(Option::as_ref) {
            let _ = nexus_abi::task_suspend(process.pid);
        }
    }

    fn kill(&mut self, index: usize) {
        if let Some(process) = self.processes.get_mut(index).and_then(Option::take) {
            // Already dead when its death brought us here: the kill is refused, the zombie
            // was reaped by `next_exit`.
            let _ = nexus_abi::task_kill(process.pid);
            let _ = nexus_abi::cap_close(process.fence);
            let _ = nexus_abi::cap_close(process.control);
        }
    }

    fn arm_deadline(&mut self, at_ns: Option<u64>) {
        if at_ns == self.armed_ns {
            return;
        }
        match at_ns {
            Some(at) => self.timer.arm_at(at),
            None => self.timer.disarm(),
        }
        self.armed_ns = at_ns;
    }

    fn heap_bytes(&mut self) -> u32 {
        let (start, current, _) = nexus_service_entry::os::heap_cursor();
        u32::try_from(current.saturating_sub(start)).unwrap_or(u32::MAX)
    }

    fn line(&mut self, text: core::fmt::Arguments<'_>) {
        emit_line(&alloc::format!("{text}"));
    }
}
