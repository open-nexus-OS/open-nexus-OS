// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Shared syscall types — Rights, Pid/Cap/Handle, SysResult, AbiError, QosClass
//! (Mechanical split out of the former lib.rs monolith — ADR-0051 hygiene
//! pass; behavior and syscall IDs unchanged.)

// ——— Task and capability primitives (OS build) ———

// `Rights` is cfg-free on purpose: pure bitflags data consumed by
// host-tested logic (init's RouteTable, ADR-0057) — same rule as
// `ExitReason` below. The syscalls taking it stay os-gated.
bitflags::bitflags! {
    /// Rights mask accepted by capability-transfer syscalls.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct Rights: u32 {
        /// Permit the holder to send messages through the endpoint.
        const SEND = 1 << 0;
        /// Permit the holder to receive messages from the endpoint.
        const RECV = 1 << 1;
        /// Permit the holder to map VMOs into its address space.
        const MAP = 1 << 2;
        /// Permit the holder to manage capabilities (reserved for kernel tests).
        const MANAGE = 1 << 3;
        /// Permit the holder to WAIT on a timeline fence, but not to signal it (ADR-0062).
        /// `fence_create` mints `MANAGE | WAIT`; a stage fence is handed to children as `WAIT`.
        const WAIT = 1 << 4;
    }
}

/// Kernel task identifier returned from [`spawn`].
#[cfg(nexus_env = "os")]
pub type Pid = u32;

/// Capability slot handle returned from [`cap_transfer`].
#[cfg(nexus_env = "os")]
pub type Cap = u32;

/// Handle identifying a virtual memory object (VMO).
#[cfg(nexus_env = "os")]
pub type Handle = u32;

/// Result returned by privileged syscalls that expose kernel operations.
#[cfg(nexus_env = "os")]
pub type SysResult<T> = core::result::Result<T, AbiError>;

/// Errors surfaced when invoking privileged syscalls from userland.
#[cfg(nexus_env = "os")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiError {
    /// Syscall number is not implemented by the kernel build.
    InvalidSyscall,
    /// Kernel rejected the request due to missing rights or invalid slots.
    CapabilityDenied,
    /// Kernel-side IPC machinery reported a routing error.
    IpcFailure,
    /// Kernel rejected capability transfer.
    TransferFailed,
    /// Caller does not have any children to wait on.
    ChildUnavailable,
    /// Requested process identifier does not belong to the caller.
    NoSuchPid,
    /// Syscall arguments were invalid for the requested operation.
    InvalidArgument,
    /// The operation's deadline elapsed (ETIMEDOUT).
    TimedOut,
    /// The operation would block / resource temporarily unavailable (EAGAIN).
    WouldBlock,
    /// The target is already occupied (EEXIST) — for a map syscall: a page is
    /// already mapped at that virtual address (ADR-0054). Before this variant
    /// every map refusal arrived as `InvalidArgument`, which cost a full
    /// instrumented-boot investigation to tell "you passed nonsense" apart
    /// from "someone was here first" (TASK-0309).
    AlreadyExists,
    /// The address itself is bad (EFAULT) — outside the canonical range.
    BadAddress,
    /// Memory/window exhausted (ENOMEM) — RFC-0085: `vm_map` found no hole
    /// of the requested size; a process or a thread the kernel has no memory to make.
    OutOfMemory,
    /// A bounded table/quota is full (ENOSPC) — RFC-0085: the region table.
    NoSpace,
    /// Nothing there (ENOENT) — RFC-0085: `vm_unmap` of an unmapped va.
    NotFound,
    /// The resource still has live users (EBUSY) — RFC-0085: `vmo_destroy`
    /// while an address space still maps the range.
    Busy,
    /// ADR-0082: the receiver is frozen (EDEADLK) — a send that would park on it, or a call
    /// to it, is refused at once. The non-IPC wrappers never see it.
    Frozen,
    /// ADR-0118: the caller's process is at its memory limit (EDQUOT) — `vmo_create`,
    /// `thread_spawn` or `exec_vmo` would take its charge past it. Nothing was made and
    /// nothing changed; `OutOfMemory` is the machine's pool or the window, this is the limit.
    OverLimit,
    /// Kernel returned an error code this ABI build does not know. NEVER
    /// treated as success (fail closed) — a Phase C workpool hang traced back
    /// to -ETIMEDOUT being decoded as Ok.
    Unknown,
    /// Operation unsupported on the current build target.
    Unsupported,
}

/// What a spawner decides about a process at its birth (`exec_vmo`'s last argument, ADR-0118
/// and ADR-0082) — once, never changed: whether the parent may ever kill it, and how much
/// memory it may pay for. cfg-free on purpose: the word is pure logic, host-tested below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Birth {
    /// ADR-0082: the parent may `task_kill` it and the kernel's last resort may take it.
    pub killable: bool,
    /// ADR-0118: the bytes of memory objects it may pay for; `None`: counted, never refused.
    /// The kernel refuses a killable birth without one unless the spawner itself is limited —
    /// then the child shares the spawner's account and this field is ignored.
    pub memory_limit: Option<core::num::NonZeroU64>,
}

impl Birth {
    /// The limit's place in the word: bits 12..=63, in 4 KiB pages.
    const LIMIT_SHIFT: u32 = 12;
    /// The most pages the word holds.
    const LIMIT_PAGES_MAX: u64 = (1 << (64 - Self::LIMIT_SHIFT)) - 1;

    /// A service: never killed by its parent, an account of its own, no limit.
    pub const fn service() -> Self {
        Self { killable: false, memory_limit: None }
    }

    /// An app: its parent may kill it, and it pays for at most `limit` bytes.
    pub const fn app(limit: core::num::NonZeroU64) -> Self {
        Self { killable: true, memory_limit: Some(limit) }
    }

    /// The word the kernel decodes: bit 0 killable, bits 1..=11 zero, bits 12..=63 the limit
    /// in 4 KiB pages — rounded UP (a limit is never tightened by its encoding) and held at
    /// the most the word carries; 0 pages = no limit.
    pub const fn word(self) -> u64 {
        let pages = match self.memory_limit {
            Some(bytes) => {
                let pages = bytes.get().div_ceil(1 << Self::LIMIT_SHIFT);
                if pages > Self::LIMIT_PAGES_MAX {
                    Self::LIMIT_PAGES_MAX
                } else {
                    pages
                }
            }
            None => 0,
        };
        (pages << Self::LIMIT_SHIFT) | self.killable as u64
    }
}

#[cfg(test)]
mod birth_tests {
    use super::Birth;
    use core::num::NonZeroU64;

    fn limit(bytes: u64) -> NonZeroU64 {
        NonZeroU64::new(bytes).unwrap_or(NonZeroU64::MIN)
    }

    #[test]
    fn the_birth_word_is_killable_and_the_limit_in_pages() {
        assert_eq!(Birth::service().word(), 0);
        assert_eq!(Birth::app(limit(64 << 20)).word(), (16384 << 12) | 1);
        let limited_service = Birth { killable: false, memory_limit: Some(limit(8192)) };
        assert_eq!(limited_service.word(), 2 << 12);
        // Bits 1..=11 are never set: the kernel refuses a word that has one.
        for bytes in [1, 4095, 4096, 4097, 1 << 40, u64::MAX] {
            assert_eq!(Birth::app(limit(bytes)).word() & 0xffe, 0, "limit {bytes}");
        }
    }

    #[test]
    fn a_limit_is_rounded_up_to_pages_and_never_becomes_none() {
        assert_eq!(Birth::app(limit(1)).word() >> 12, 1, "one byte is one page, not no limit");
        assert_eq!(Birth::app(limit(4097)).word() >> 12, 2);
        // More than the word holds: the most it holds — still a limit.
        assert_eq!(Birth::app(limit(u64::MAX)).word() >> 12, (1 << 52) - 1);
    }
}

/// The exit status a service ends with to be started again on purpose (RFC-0112: the
/// compositor's restart chord): not a crash, not a clean shutdown — EX_TEMPFAIL, "try again".
/// init's supervision restarts a service that exits with it at once and counts it toward no
/// crash window (RFC-0087 §2, like a clean exit); a fault or any other code is a failure.
pub const EXIT_RESTART_REQUESTED: i32 = 75;

/// WHY a child died — kernel truth delivered alongside the exit code by
/// `wait_with_reason`/`wait_nohang_with_reason` (ADR-0056). `Clean`/`Error`
/// are the consumer-side split of a voluntary exit by its code; `Fault` and
/// `Killed` come from the kernel and can never be asserted by the child.
/// (cfg-free on purpose: the decode is pure logic, host-tested below.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// Voluntary `exit(0)`.
    Clean,
    /// Voluntary `exit(code != 0)` (panic-abort paths land here too).
    Error,
    /// Kernel killed the task on a trap. `cause` is the scause low byte, or
    /// a synthetic code ≥ 0xF0 (0xF1 = ecall from unmapped sepc).
    Fault {
        /// scause low byte / synthetic ≥0xF0 code.
        cause: u8,
    },
    /// An authority terminated the task (kernel fail-fast; policy/OOM later).
    Killed,
    /// The kernel sent a reason tag this ABI build does not know. NEVER
    /// folded into another variant (ADR-0054 discipline; fail closed).
    Unknown,
}

impl ExitReason {
    /// Decodes the packed a1 status register from `wait`/`wait_nohang`:
    /// low 32 bits = exit code, high 32 bits = the kernel wire word
    /// (low byte reason tag 0/2/3, next byte fault cause).
    pub fn decode_wait_status(raw_status: usize) -> (i32, Self) {
        let code = raw_status as u32 as i32;
        let word = (raw_status >> 32) as u32;
        let reason = match word & 0xff {
            0 => {
                if code == 0 {
                    Self::Clean
                } else {
                    Self::Error
                }
            }
            2 => Self::Fault { cause: ((word >> 8) & 0xff) as u8 },
            3 => Self::Killed,
            _ => Self::Unknown,
        };
        (code, reason)
    }

    /// Deterministic label for markers/log fields.
    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Error => "error",
            Self::Fault { .. } => "fault",
            Self::Killed => "killed",
            Self::Unknown => "unknown",
        }
    }
}

/// Scheduler quality-of-service hint classes (stable wire values).
#[cfg(nexus_env = "os")]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QosClass {
    /// Lowest-priority background work.
    Idle = 0,
    /// Default service-level scheduling class.
    Normal = 1,
    /// Latency-sensitive interactive class.
    Interactive = 2,
    /// Highest-performance burst class.
    PerfBurst = 3,
}

#[cfg(nexus_env = "os")]
impl QosClass {
    /// Decodes a kernel wire value into a typed QoS class.
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Idle),
            1 => Some(Self::Normal),
            2 => Some(Self::Interactive),
            3 => Some(Self::PerfBurst),
            _ => None,
        }
    }
}

#[cfg(nexus_env = "os")]
impl AbiError {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    pub(crate) fn from_raw(value: usize) -> Option<Self> {
        if (value as isize) >= 0 {
            return None;
        }
        // Kernel returns negative errno values for syscall failures.
        match -(value as isize) as usize {
            38 => Some(Self::InvalidSyscall),   // ENOSYS
            1 => Some(Self::CapabilityDenied),  // EPERM
            22 => Some(Self::InvalidArgument),  // EINVAL
            10 => Some(Self::ChildUnavailable), // ECHILD
            3 => Some(Self::NoSuchPid),         // ESRCH
            12 => Some(Self::OutOfMemory),      // ENOMEM
            28 => Some(Self::NoSpace),          // ENOSPC
            110 => Some(Self::TimedOut),        // ETIMEDOUT
            11 => Some(Self::WouldBlock),       // EAGAIN
            17 => Some(Self::AlreadyExists),    // EEXIST (ADR-0054: map overlap)
            14 => Some(Self::BadAddress),       // EFAULT (ADR-0054: VA out of range)
            2 => Some(Self::NotFound),          // ENOENT (RFC-0085: unmap miss)
            16 => Some(Self::Busy),             // EBUSY (RFC-0085: destroy w/ live maps)
            35 => Some(Self::Frozen),           // EDEADLK (ADR-0082: frozen receiver)
            122 => Some(Self::OverLimit),       // EDQUOT (ADR-0118: the memory limit)
            // Fail closed: an unknown NEGATIVE code is an error, never a
            // success value (Phase C: -ETIMEDOUT used to decode as Ok and
            // turned every fence/waitset timeout into a silent pseudo-Ok).
            _ => Some(Self::Unknown),
        }
    }
}

#[cfg(test)]
mod exit_reason_tests {
    use super::ExitReason;

    /// Mirrors the kernel's `ExitReason::wire_bits` packing (a1 high half).
    fn pack(tag: u32, cause: u32, code: i32) -> usize {
        (((tag | (cause << 8)) as usize) << 32) | (code as u32 as usize)
    }

    #[test]
    fn decode_clean_and_error_split_voluntary_by_code() {
        assert_eq!(ExitReason::decode_wait_status(pack(0, 0, 0)), (0, ExitReason::Clean));
        assert_eq!(ExitReason::decode_wait_status(pack(0, 0, 42)), (42, ExitReason::Error));
        assert_eq!(ExitReason::decode_wait_status(pack(0, 0, -22)), (-22, ExitReason::Error));
    }

    #[test]
    fn decode_fault_carries_cause() {
        assert_eq!(
            ExitReason::decode_wait_status(pack(2, 13, -22)),
            (-22, ExitReason::Fault { cause: 13 })
        );
        assert_eq!(
            ExitReason::decode_wait_status(pack(2, 0xF1, -22)),
            (-22, ExitReason::Fault { cause: 0xF1 })
        );
    }

    #[test]
    fn decode_killed_and_unknown_never_collapse() {
        assert_eq!(ExitReason::decode_wait_status(pack(3, 0, -22)), (-22, ExitReason::Killed));
        // Unknown tag stays Unknown (ADR-0054: no wildcard folding).
        assert_eq!(ExitReason::decode_wait_status(pack(9, 0, 0)), (0, ExitReason::Unknown));
        // Reserved tag 1 (consumer-side error) must not arrive from the
        // kernel; if it ever does, it is Unknown — not silently Error.
        assert_eq!(ExitReason::decode_wait_status(pack(1, 0, 5)), (5, ExitReason::Unknown));
    }
}
