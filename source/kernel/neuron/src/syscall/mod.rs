// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Syscall dispatcher and error handling
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: QEMU selftests + boot markers
//! PUBLIC API: SyscallTable, Args, Error, Handler, SYSCALL_* IDs
//! DEPENDS_ON: cap, ipc, mm, task, syscall::api
//! INVARIANTS: Fixed MAX_SYSCALL window; stable IDs; decode/check/execute discipline
//! ADR: docs/adr/0001-runtime-roles-and-boundaries.md

pub mod api;

use core::fmt;

use crate::{cap, ipc, mm, task};

/// The syscall window: numbers 0..MAX_SYSCALL dispatch, every other number is `InvalidSyscall`.
/// Registering outside the window is a boot-time failure, never a silent drop (ADR-0080: the
/// seal, number 64, fell out of a 64-wide window and init died of `invalid-syscall`).
const MAX_SYSCALL: usize = 128;

/// Result type used by syscall handlers.
pub type SyscallResult<T> = Result<T, Error>;
pub type SysResult<T> = SyscallResult<T>;

/// Syscall arguments passed in registers a0-a5.
#[derive(Default, Clone, Copy)]
pub struct Args {
    regs: [usize; 6],
}

impl Args {
    /// Creates a new argument pack from the provided registers.
    pub const fn new(regs: [usize; 6]) -> Self {
        Self { regs }
    }

    /// Returns the raw register at `index`.
    pub fn get(&self, index: usize) -> usize {
        self.regs[index]
    }
}

// Public syscall numbers.
/// Gives up the CPU to the next runnable task.
pub const SYSCALL_YIELD: usize = 0;
pub const SYSCALL_NSEC: usize = 1;
pub const SYSCALL_SEND: usize = 2;
pub const SYSCALL_RECV: usize = 3;
// RETIRED (RFC-0085 P6): 4 was the fixed-VA `sys_map`; the number is never
// reused (the 44-collision scar). Kernel-chosen maps are 53/54/55.
/// Creates a VMO. Args: (slot, len, flags, device_slot) — flag bit 0 = one
/// physically contiguous block; `device_slot` (`usize::MAX` = none) names the device
/// capability the object is for, whose DMA reach its frames come from inside
/// (TASK-0246 P1). A contiguous object needs its device.
pub const SYSCALL_VMO_CREATE: usize = 5;
pub const SYSCALL_VMO_WRITE: usize = 6;
// 7: `spawn` — a thread started on a stack and in a space the caller named by raw handle —
// RETIRED by RFC-0124 §4 (`thread_spawn`, 75: the kernel makes the stack, the caller names no
// space); never reused. With it 29 (the last spawn's failure reason, which nothing set but 7)
// and 49 (the caller's own space as a raw handle, which nothing took but 7).
pub const SYSCALL_CAP_TRANSFER: usize = 8;
// 9/10: `as_create`/`as_map` — a fresh address space and a fixed-VA map into ANY space named by
// a raw handle (ambient authority) — RETIRED by ADR-0091; never reused. Spaces come from
// `exec_vmo` (63) only; a task maps into its own space only (53/54/55).
pub const SYSCALL_EXIT: usize = 11;
pub const SYSCALL_WAIT: usize = 12;
// 13: the pointer-and-length exec loader — RETIRED by ADR-0080 (`exec_vmo`, 63); never reused.
/// IPC v1 (payload copy-in): see RFC-0005.
pub const SYSCALL_IPC_SEND_V1: usize = 14;
/// Task QoS ABI (get/set self + privileged set-for-target).
pub const SYSCALL_TASK_QOS: usize = 15;
/// B (TASK-0042): multiplexed scheduling-attribute syscall (affinity + shares).
pub const SYSCALL_SCHED: usize = 48;
// 17: exec loader v2 (name ptr/len) — RETIRED by ADR-0080 (`exec_vmo`, 63); never reused.
/// Debug UART putc for userspace (best-effort, no permissions required).
pub const SYSCALL_DEBUG_PUTC: usize = 16;
/// Debug UART slice write: emits a whole byte slice atomically under the UART lock so a
/// userspace log line cannot interleave mid-line with the kernel or another process.
pub const SYSCALL_DEBUG_WRITE: usize = 44;
/// Boot mode query: returns 1 when the kernel resolved an INTERACTIVE boot (verdict folding on),
/// 0 for proof/unknown (raw markers). Lets U-mode services share the mode the kernel read from
/// `/chosen/nexus,boot-mode` (RFC-0098 C2) — the keystone for per-service verdict folding.
pub const SYSCALL_BOOT_MODE: usize = 45;
// 50 was the boot display-mode relay (RFC-0074); retired with RFC-0098 C7 — gpud, the display-mode
// authority, reads the lane's request from its own tree slot. The number stays unused.
/// RFC-0080: derive a READ-ONLY alias (`VmoRo`) of a VMO for shared read-only
/// mapping (the glyph atlas). Args: (vmo_cap_slot) → new alias slot.
pub const SYSCALL_VMO_SHARE_RO: usize = 51;
/// RFC-0081: non-blocking reap of ONE ready zombie child. Like `SYSCALL_WAIT`
/// (12) but returns 0 (in a0) instead of blocking when no child is ready; a
/// reaped child returns its pid in a0 and exit status in a1. Lets a service
/// (execd) reap fire-and-forget children in its serve loop so their address
/// space is reclaimed without a client waiting.
pub const SYSCALL_WAIT_NOHANG: usize = 52;
/// RFC-0085: maps a whole VMO range at a KERNEL-CHOSEN va inside the managed
/// user window and returns that va. Args: (vmo_slot, offset, len, flags).
/// Always the caller's own address space — no handle argument, no confused
/// deputy. ≥2 MiB ranges get a pa-congruent va so interiors promote to
/// 2 MiB superpage leaves.
pub const SYSCALL_VM_MAP: usize = 53;
/// RFC-0085: unmaps ONE exact region previously returned by `vm_map`/
/// `mmio_map_auto` (whole region, v1 has no splitting). Args: (va, len).
/// One TLB shootdown per call.
pub const SYSCALL_VM_UNMAP: usize = 54;
/// RFC-0085: maps a device-MMIO window at a kernel-chosen va (USER|RW floor,
/// never EXEC). Args: (mmio_slot, offset, len). Replaces the retired
/// fixed-VA `SYSCALL_MMIO_MAP` (27).
pub const SYSCALL_MMIO_MAP_AUTO: usize = 55;
/// TASK-0050 (ADR-0055): SBI SRST system reset. Args: (kind) — 0 = cold
/// reboot, 1 = shutdown. The primitive is dumb (no policy in the kernel);
/// it is identity-bound to bootctld, the single boot-state authority —
/// every other caller gets EPERM. Does not return on success.
pub const SYSCALL_SYSTEM_RESET: usize = 56;
/// TASK-0289 B1 (ADR-0059): copies the loader's validated measured-boot
/// record (raw `bootfmt::handoff` bytes, 60) into a caller buffer. Args:
/// (ptr, len >= 60). Returns bytes written, or 0 when the boot was a
/// direct-kernel dev boot (no loader ran) — measurement is never
/// fabricated. Read-only; the record is public boot evidence (the kernel
/// prints the same fields on the uart), so no capability gate.
pub const SYSCALL_BOOT_HANDOFF: usize = 57;

/// TASK-0054C P4a (RFC-0096, ADR-0064): request + reply in ONE trap. No deadline
/// argument by ABI (RFC-0093 §7) — a call ends on its reply or on the death of the
/// last peer. A reply of at most `IPC_SHORT_MAX` comes back in a1..a4.
pub const SYSCALL_IPC_CALL_V1: usize = 58;

/// TASK-0054C P4b: reply + wait for the next request in ONE trap. Its reply half is
/// the ordinary send path, so an `ipc_call` peer is completed in registers from here.
pub const SYSCALL_IPC_REPLY_RECV_V1: usize = 59;

/// TASK-0286 P4a (RFC-0098 C4): the one door a physical address leaves the kernel
/// by, device-scoped since TASK-0246 P1. Args: (vmo_slot, device_slot, offset, len,
/// out_ptr, max). Writes the `(bus: u64, len: u64)` runs covering the byte range of
/// a writable VMO as the named device addresses them (its DMA reach translates),
/// adjacent runs merged, at most `max` (≤ `dma_runs::MAX_RUNS`), all or nothing;
/// returns the count. Only the holder of that device's capability may ask; a
/// read-only alias never answers; a byte outside the device's reach refuses the
/// whole answer.
pub const SYSCALL_VMO_RUNS: usize = 60;

/// TASK-0286 P5 (RFC-0098 C4): the memory record — the pool, the objects and the
/// caller's own residency (`accounting::MmStats`, versioned). Args: (out_ptr, out_len);
/// a buffer shorter than the record is refused. Returns the bytes written.
pub const SYSCALL_MM_STATS: usize = 61;
/// IPC v1 (payload copy-out): see RFC-0005.
pub const SYSCALL_IPC_RECV_V1: usize = 18;
/// Create a new kernel IPC endpoint and return a capability slot for it (privileged; RFC-0005).
pub const SYSCALL_IPC_ENDPOINT_CREATE: usize = 19;
/// Drops a capability slot and judges its object (RFC-0100 §1).
pub const SYSCALL_CAP_CLOSE: usize = 20;
/// Closes a kernel IPC endpoint referenced by a capability slot with `Rights::MANAGE`.
pub const SYSCALL_IPC_ENDPOINT_CLOSE: usize = 21;
/// Creates a new IPC endpoint using an explicit endpoint-factory capability (Phase-2 hardening).
pub const SYSCALL_IPC_ENDPOINT_CREATE_V2: usize = 22;
/// Creates a new IPC endpoint on behalf of `owner_pid` (init-lite bootstrap helper).
pub const SYSCALL_IPC_ENDPOINT_CREATE_FOR: usize = 23;
/// Clones a capability slot locally (creates a second reference in the caller).
pub const SYSCALL_CAP_CLONE: usize = 24;
/// Returns the current task PID.
pub const SYSCALL_GETPID: usize = 25;
/// Receives an IPC message and additionally returns sender service identity metadata (v2).
pub const SYSCALL_IPC_RECV_V2: usize = 26;
// RETIRED (RFC-0085 P6): 27 was the fixed-VA `sys_mmio_map`; the number is
// never reused. Kernel-chosen MMIO maps are `SYSCALL_MMIO_MAP_AUTO` (55).
/// Queries a capability slot and writes (kind_tag, base, len) to a user buffer.
///
/// This is a small introspection primitive needed by userspace drivers to obtain physical
/// addresses for DMA-capable resources (e.g., VMOs) without exposing ambient physical memory.
pub const SYSCALL_CAP_QUERY: usize = 28;
/// Creates a DeviceMmio capability in the caller's cap table (privileged; init-only).
/// Args: (desc_ptr, desc_len, slot) — the versioned device descriptor
/// (`dma_reach::decode_desc`: register window, PLIC line, coherence, DMA reach;
/// TASK-0246 P1). The kernel keeps one record per register window.
pub const SYSCALL_DEVICE_CAP_CREATE: usize = 30;
/// Resume a suspended task (enqueue into scheduler). Privileged.
pub const SYSCALL_TASK_RESUME: usize = 32;
/// Creates a kernel timer object and returns a timer capability slot.
pub const SYSCALL_TIMER_CREATE: usize = 33;
/// Arms a timer capability with an absolute monotonic deadline.
pub const SYSCALL_TIMER_SET: usize = 34;
/// Cancels a previously armed timer capability.
pub const SYSCALL_TIMER_CANCEL: usize = 35;
/// Binds an external interrupt (PLIC source) to an endpoint capability so the
/// kernel delivers that device IRQ to a userspace driver's endpoint (reactive
/// input). Args: (irq_source_id, endpoint_cap_slot).
pub const SYSCALL_IRQ_BIND: usize = 36;
/// Acknowledges a delivered IRQ so the PLIC can re-arm it. The driver calls this
/// after servicing the device. Args: (irq_source_id).
pub const SYSCALL_IRQ_COMPLETE: usize = 37;
/// Creates an empty waitset capability (RFC-0033). Returns the new cap slot.
pub const SYSCALL_WAITSET_CREATE: usize = 38;
/// Adds an endpoint (RECV right required) as a member of a waitset. Bounded to 16.
/// Args: (waitset_cap_slot, endpoint_cap_slot).
pub const SYSCALL_WAITSET_ADD: usize = 39;
/// Blocks until any member endpoint of a waitset has a pending message, then returns
/// the ready member index; `-ETIMEDOUT` on deadline. Args: (waitset_cap_slot, deadline_ns).
pub const SYSCALL_WAITSET_WAIT: usize = 40;
/// Creates a timeline fence capability (value starts at 0). Returns the new cap slot.
pub const SYSCALL_FENCE_CREATE: usize = 41;
/// Advances a fence monotonically to at least `value`, waking satisfied waiters.
/// Args: (fence_cap_slot, value).
pub const SYSCALL_FENCE_SIGNAL: usize = 42;
/// Blocks until the fence value reaches `target`; `-ETIMEDOUT` on deadline.
/// Args: (fence_cap_slot, target, deadline_ns).
pub const SYSCALL_FENCE_WAIT: usize = 43;
/// Releases a sole-owned VMO back to the kernel arena (task #124).
/// Args: (vmo_cap_slot). Refused while any other capability references the range.
/// (46: 44/45 are DEBUG_WRITE/BOOT_MODE — a 44 collision once dispatched
/// `vmo_destroy(slot)` into `debug_write(ptr, …)` and page-faulted the kernel.)
pub const SYSCALL_VMO_DESTROY: usize = 46;
/// Reads bytes out of a VMO into a caller buffer (mirror of `SYSCALL_VMO_WRITE`).
/// Args: (vmo_cap_slot, offset, user_ptr, len). The compositor's ADR-0042
/// damage-blit reads app surface VMOs through this — userspace has no VMO
/// mapping path, so read, like write, is an explicit bounded copy.
pub const SYSCALL_VMO_READ: usize = 47;
/// Binds the caller's child-death endpoint (TASK-0333 6a): each child's exit writes one
/// `OP_CHILD_EXITED` frame into it. Args: (endpoint_slot; `usize::MAX` clears).
pub const SYSCALL_CHILD_EXIT_BIND: usize = 62;
/// ADR-0080: makes a process from a SEALED image object — the one loader. Args: (vmo_slot,
/// stack_pages, global_pointer, name_ptr, name_len) → pid.
pub const SYSCALL_EXEC_VMO: usize = 63;
/// ADR-0080: seals the VMO in a slot — no writer for the rest of its life. Args: (vmo_slot).
pub const SYSCALL_VMO_SEAL: usize = 64;
/// ADR-0082 (RFC-0111): freezes a CHILD process — the child and every thread of it; a task
/// running on another hart parks at its next trap entry. Args: (pid) → tasks frozen.
pub const SYSCALL_TASK_SUSPEND: usize = 65;
/// ADR-0082 (RFC-0111): kills a CHILD process the parent marked `killable` at `exec_vmo`
/// (`ExitReason::Killed`, code -9); the threads go with it. Args: (pid).
pub const SYSCALL_TASK_KILL: usize = 66;
/// ADR-0085 (RFC-0100 §3, TASK-0333 6e): binds the caller's endpoint as the kernel's ONE memory
/// pressure sink — every level change writes one `OP_MEMORY_PRESSURE` frame into it, the bind
/// itself the level of the moment. Refused while another process holds the sink. Args:
/// (endpoint_slot; `usize::MAX` clears).
pub const SYSCALL_MEM_PRESSURE_BIND: usize = 67;
/// RFC-0100 §4 (TASK-0333 6e-3): unlocks (arg 1 = 1) a lazy VMO for purging — the kernel may
/// drop its pages at `warn`, and the object is untouchable until its lock — or locks it (arg 1
/// = 0) and answers 1 when a purge took the content since the unlock. Args: (vmo_slot, unlock).
pub const SYSCALL_VMO_PURGEABLE: usize = 68;
/// ADR-0087 (RFC-0100 §5, TASK-0333 6f-1): squeezes one bounded batch of a parked CHILD's private
/// lazy pages — zeroes dropped, the rest recorded compressed, a touch brings them back. Args:
/// (pid, from_va, out_ptr, out_len) → the next va (`0`: done); the batch record at `out_ptr`.
pub const SYSCALL_TASK_SQUEEZE: usize = 69;
/// ADR-0088 (RFC-0100 §5, TASK-0333 6f-2): seeds the boot's swap key — once, from the RNG
/// service's kernel identity alone (`EPERM` otherwise, `EBUSY` for a second key). Without a key
/// every export is refused. Args: (key_ptr, 32).
pub const SYSCALL_SWAP_KEY: usize = 70;
/// ADR-0088: seals one bounded batch of a process's records into the pager's buffer (header,
/// entries `token, ctr, len, sealed bytes`); the pages stay records until committed. The
/// pressure sink's holder only. Args: (pid, from_va, buf_ptr, buf_len) → the next va (`0`: done).
pub const SYSCALL_SWAP_EXPORT: usize = 71;
/// ADR-0088: the pager wrote the record of `token` sealed under `ctr` to `slot` — the page is
/// swapped, its record released (`ESRCH`: a touch or a later export superseded it). Args:
/// (token, ctr, slot).
pub const SYSCALL_SWAP_COMMIT: usize = 72;
/// ADR-0088: the pager's answer to `OP_PAGE_IN` (or its prefetch): the sealed record of `token`
/// from `slot`, opened, inflated into a fresh frame, every thread parked on it woken (`ESRCH`:
/// stale; `EINVAL`: it did not open — the parked threads are killed). Args: (token, slot,
/// sealed_ptr, len).
pub const SYSCALL_SWAP_PAGE_IN: usize = 73;
/// ADR-0092 (ADR-0079's deferred call): clean the CPU caches over `[offset, offset + len)` of an
/// object the caller may WRITE (`Vmo`, not sealed), so the non-coherent device it was made for
/// reads what was written. A no-op for a coherent device's object. Args: (vmo_slot, offset, len).
pub const SYSCALL_VMO_CLEAN: usize = 74;
/// Transfers a capability into a specific slot in the child task.
pub const SYSCALL_CAP_TRANSFER_TO: usize = 31;
/// RFC-0124 §4: starts a thread of the caller's process on a stack the kernel makes — a guard
/// page below it, its pages committed where they are touched. Args: (entry, arg0, arg1,
/// stack_bytes, flags = 0). The thread begins at `entry` with `a0 = arg0`, `a1 = arg1`, the
/// caller's `gp`, `tp = 0`. Answers its id, which `wait` joins. `EINVAL`: a set flag bit, a
/// stack outside the kernel's bounds (`thread_rules`), an entry that is no user address.
pub const SYSCALL_THREAD_SPAWN: usize = 75;
/// RFC-0124 §4: ends the calling thread with `status` for whoever joins it; its stack is given
/// back at the join. The process runs on (`exit`, 11, ends the process from any thread). From
/// the process's first thread this is the process's exit. Args: (status).
pub const SYSCALL_THREAD_EXIT: usize = 76;
/// RFC-0124 §2: waits while the 32-bit word at `addr` of the caller's space holds `expected`,
/// until a wake through that word or `deadline_ns` (0: none). Args: (addr, expected,
/// deadline_ns, flags). Flag bit 0: the word's low 30 bits name the thread that will wake the
/// caller — it runs with the caller's time right meanwhile (§3). Answers 0 (woken; a wake may
/// be spurious, the caller looks again). `EAGAIN`: the word holds another value. `ETIMEDOUT`.
/// `EFAULT`: no readable user word. `ESRCH`: the owner is no other live thread of the process.
pub const SYSCALL_FUTEX_WAIT: usize = 77;
/// RFC-0124 §2: wakes up to `n` threads that wait on the word at `addr` of the caller's space
/// — those that wait with a time right first, earliest deadline first. Args: (addr, n).
/// Answers how many it woke.
pub const SYSCALL_FUTEX_WAKE: usize = 78;
/// RFC-0134 (ADR-0109): the caller's process becomes the steward of the device in
/// `device_slot` — the only one `vmo_runs` answers for it — stating that the device, after the
/// caller's reset, holds no address of pool memory. Args: (device_slot, flags = 0). Answers the
/// bytes of the parked objects the claim freed. `EPERM`: no device capability with MAP in the
/// slot. `EINVAL`: a set flag bit. `EBUSY`: another living process is the steward.
pub const SYSCALL_DEVICE_CLAIM: usize = 79;

/// Error returned by the dispatcher and handler stack.
#[must_use = "kernel syscall errors must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Syscall number not present in the dispatch table.
    InvalidSyscall,
    /// Capability lookup failed.
    Capability(cap::CapError),
    /// IPC routing failed.
    Ipc(ipc::IpcError),
    /// Spawn operation failed.
    Spawn(task::SpawnError),
    /// Capability transfer failed.
    Transfer(task::TransferError),
    /// Address-space manager reported an error.
    AddressSpace(mm::AddressSpaceError),
    /// Process lifecycle operation failed.
    Wait(task::WaitError),
    /// Current task terminated and should not resume.
    TaskExit,
    /// Request an immediate reschedule **without** advancing the caller PC (`sepc`).
    ///
    /// Rationale: syscall handlers must not "switch tasks" by calling `sys_yield()` internally,
    /// because that would mutate `current_pid` without going through the trap-exit path that
    /// also switches SATP (address space). Doing so can accidentally run userspace code in the
    /// wrong address space. Instead, handlers return `Reschedule` and the kernel performs the
    /// switch on trap exit; the same syscall is retried when the task runs again.
    Reschedule,
    /// The caller blocked: its record is whoever wakes it's, and this hart runs it no more —
    /// the syscall's result is written by its waker or by its re-execution (TASK-0330 P10).
    Blocked,
    /// Task resume: target PID not found or not suspended.
    InvalidTarget,
    /// Task resume: scheduler run queue is full.
    RunQueueFull,
    /// RFC-0085: the VA allocation policy refused (window exhausted, table
    /// full, unknown/fixed region…). Each variant keeps its errno identity
    /// (ADR-0054).
    Va(crate::va_space::VaError),
    /// RFC-0085: the resource still has live `vm_map` regions (EBUSY) —
    /// e.g. `vmo_destroy` while an address space maps the range.
    ResourceBusy,
    /// ADR-0088: the syscall touched a swapped page. Never reaches user mode: the syscall entry
    /// parks the caller on `token` (the pager is asked for `slot`) and the syscall re-executes
    /// once the page is back, like `Reschedule`.
    PageIn { token: u64, slot: u32 },
    /// RFC-0124 §2: a wait on a word or a wake through it is refused — each refusal its own
    /// errno (ADR-0054).
    Word(crate::futex::Refused),
}

impl From<mm::vm_ops::VmOpError> for Error {
    fn from(value: mm::vm_ops::VmOpError) -> Self {
        match value {
            mm::vm_ops::VmOpError::Va(err) => Self::Va(err),
            mm::vm_ops::VmOpError::Map(err) => {
                Self::AddressSpace(mm::AddressSpaceError::Mapping(err))
            }
            // The object refused its mapper (gone, sealed against a writer, unlocked): the
            // errno a capability check gives. The heap's refusal is the region table's.
            mm::vm_ops::VmOpError::Object(mm::vmo::mapping::MapRefusal::Heap) => {
                Self::Va(crate::va_space::VaError::TableFull)
            }
            mm::vm_ops::VmOpError::Object(_) => {
                Self::Capability(crate::cap::CapError::PermissionDenied)
            }
        }
    }
}

impl From<cap::CapError> for Error {
    fn from(value: cap::CapError) -> Self {
        Self::Capability(value)
    }
}

impl From<ipc::IpcError> for Error {
    fn from(value: ipc::IpcError) -> Self {
        Self::Ipc(value)
    }
}

impl From<task::SpawnError> for Error {
    fn from(value: task::SpawnError) -> Self {
        Self::Spawn(value)
    }
}

impl From<task::TransferError> for Error {
    fn from(value: task::TransferError) -> Self {
        Self::Transfer(value)
    }
}

impl From<mm::AddressSpaceError> for Error {
    fn from(value: mm::AddressSpaceError) -> Self {
        Self::AddressSpace(value)
    }
}

impl From<task::WaitError> for Error {
    fn from(value: task::WaitError) -> Self {
        Self::Wait(value)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// Type alias for a syscall handler.
pub type Handler = fn(&mut api::Context<'_>, &Args) -> SysResult<usize>;

/// Dispatch table storing handlers by syscall number.
pub struct SyscallTable {
    handlers: [Option<Handler>; MAX_SYSCALL],
}

impl SyscallTable {
    /// Creates an empty dispatch table.
    pub const fn new() -> Self {
        const NONE: Option<Handler> = None;
        Self { handlers: [NONE; MAX_SYSCALL] }
    }

    /// Registers a handler.
    pub fn register(&mut self, number: usize, handler: Handler) {
        // Fail-closed at boot, both ways: a number outside the window would never dispatch
        // (every caller would see `invalid-syscall`), and a duplicate number silently
        // replacing an earlier handler is exactly how the SCHED/AS_SELF vs
        // VMO_DESTROY/VMO_READ collision (46/47) shipped — the later registration hijacked
        // vmo_read and every VMO poll read nothing.
        assert!(number < MAX_SYSCALL, "syscall number outside the dispatch window");
        assert!(self.handlers[number].is_none(), "syscall number registered twice");
        self.handlers[number] = Some(handler);
    }

    /// Executes the handler referenced by `number`.
    pub fn dispatch(
        &self,
        number: usize,
        ctx: &mut api::Context<'_>,
        args: &Args,
    ) -> SysResult<usize> {
        self.handlers
            .get(number)
            .and_then(|entry| *entry)
            .ok_or(Error::InvalidSyscall)
            .and_then(|handler| handler(ctx, args))
    }

    #[inline]
    #[allow(dead_code)]
    pub fn debug_handler_addr(&self, number: usize) -> Option<usize> {
        self.handlers.get(number).and_then(|entry| (*entry).map(|f| f as usize))
    }
}
