// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Task lifecycle syscalls — yield/pid/qos/spawn/thread/exec/exit/wait; the sched
//! syscall's operations (CPU set, shares, topology) live in `sched.rs`.
//! (Mechanical split out of the former lib.rs monolith — ADR-0051 hygiene
//! pass; behavior and syscall IDs unchanged.)

#[cfg(nexus_env = "os")]
use super::*;
/// Cooperative yield hint to the scheduler.
#[cfg(nexus_env = "os")]
pub fn yield_() -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_YIELD: usize = 0;
        let raw = unsafe {
            // SAFETY: performs a kernel ecall with no arguments; return value is decoded below.
            ecall0(SYSCALL_YIELD)
        };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// Returns the current task PID.
#[cfg(nexus_env = "os")]
pub fn pid() -> SysResult<u32> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_GETPID: usize = 25;
        let raw = unsafe { ecall0(SYSCALL_GETPID) };
        decode_syscall(raw).map(|v| v as u32)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// Returns the current task's scheduler QoS hint.
#[cfg(nexus_env = "os")]
#[must_use = "qos get result must be handled"]
pub fn task_qos_get() -> SysResult<QosClass> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_QOS: usize = 15;
        const TASK_QOS_OP_GET_SELF: usize = 0;
        let raw = unsafe { ecall3(SYSCALL_TASK_QOS, TASK_QOS_OP_GET_SELF, 0, 0) };
        decode_syscall(raw)
            .and_then(|value| QosClass::from_u8(value as u8).ok_or(AbiError::InvalidArgument))
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// Sets the current task's scheduler QoS hint.
///
/// Policy:
/// - equal/lower transitions are allowed for self;
/// - upward transitions require the privileged set-for-target path.
#[cfg(nexus_env = "os")]
#[must_use = "qos set-self result must be handled"]
pub fn task_qos_set_self(qos: QosClass) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_QOS: usize = 15;
        const TASK_QOS_OP_SET: usize = 1;
        let target = pid()? as usize;
        let raw = unsafe { ecall3(SYSCALL_TASK_QOS, TASK_QOS_OP_SET, target, qos as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = qos;
        Err(AbiError::Unsupported)
    }
}

/// Sets another task's scheduler QoS hint (privileged path).
#[cfg(nexus_env = "os")]
#[must_use = "qos set-for-target result must be handled"]
pub fn task_qos_set_for(target: Pid, qos: QosClass) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_QOS: usize = 15;
        const TASK_QOS_OP_SET: usize = 1;
        let raw =
            unsafe { ecall3(SYSCALL_TASK_QOS, TASK_QOS_OP_SET, target as usize, qos as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (target, qos);
        Err(AbiError::Unsupported)
    }
}

/// Threads of a process (RFC-0124, ADR-0105).
///
/// - A thread is a task of its process: it shares the address space, the ONE capability
///   table and the identity — a slot names the same capability on every thread, and a
///   receiver sees the process, whichever thread sent. Nothing is handed to a thread
///   (`cap_transfer` into one is `EPERM`); what a thread creates is the process's and
///   outlives the thread.
/// - The kernel makes the stack: [`spawn`] names its size, the kernel maps it with a guard
///   page below — an overflow is a fault that names the thread, never a write into what lies
///   under it — commits its pages where they are touched, and gives it back at the join.
/// - `tp` is the thread's own register: zero at its start, kept across every switch and
///   hart. The kernel reads nothing in it.
/// - The thread runs at once. On return from `entry` it ends with status 0; [`exit`] ends it
///   with another. Any thread of the process joins it with [`super::wait`]`(id)`.
/// - `super::exit` and a fault end the PROCESS, from whichever thread.
#[cfg(nexus_env = "os")]
pub mod thread {
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    use super::*;

    /// The smallest and the largest stack the kernel makes for a thread (bytes; a size
    /// between them is rounded up to pages, one outside is refused — never clamped).
    pub const STACK_MIN: usize = 16 * 1024;
    /// See [`STACK_MIN`].
    pub const STACK_MAX: usize = 8 * 1024 * 1024;

    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    core::arch::global_asm!(
        r#"
        .section .text.__nexus_thread_trampoline, "ax", @progbits
        .globl __nexus_thread_trampoline
        .align 2
    __nexus_thread_trampoline:
        /* the kernel starts a thread with a0 = entry, a1 = arg (thread_spawn's two words)
           and tp = 0 */
        mv    t0, a0
        mv    t1, tp
        /* the thread's control block: the top of its stack, zeroed, and tp names it */
        li    t2, {tcb}
        sub   sp, sp, t2
        mv    tp, sp
        mv    t3, sp
        add   t2, sp, t2
    1:  sd    zero, 0(t3)
        addi  t3, t3, 8
        bltu  t3, t2, 1b
        sd    t1, 0(tp)
        mv    a0, a1
        jalr  ra, t0, 0
        /* entry returned: the thread ends with status 0 */
        li    a0, 0
        call  __nexus_thread_end
    2:  j 2b
    "#,
        tcb = const core::mem::size_of::<Tcb>(),
    );

    /// Where the trampoline goes when a thread's entry returns.
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    #[no_mangle]
    extern "C" fn __nexus_thread_end(status: i32) -> ! {
        exit(status)
    }

    /// Words of a thread's control block that are the allocator's: its per-thread caches
    /// (`nexus-service-entry` lays them out and asserts they fit).
    pub const TCB_HEAP_WORDS: usize = 128;

    /// A thread's control block — the ONE definition the locks, the heap and the IPC client
    /// share (RFC-0124 §4: `tp` is a thread's own register; this is what the runtime keeps
    /// there). A started thread's lies at the top of its stack and ends with it; the
    /// process's first thread uses a static one.
    #[repr(C, align(16))]
    pub struct Tcb {
        /// What `tp` held when the kernel started the thread (the trampoline writes it;
        /// offset 0).
        tp_at_start: usize,
        /// The thread's id, asked of the kernel once (0: not yet).
        id: AtomicU32,
        /// The reply channel that is this thread's own: its SEND and RECV slots (0: none).
        reply: [AtomicU32; 2],
        heap: UnsafeCell<[usize; TCB_HEAP_WORDS]>,
    }

    // SAFETY: every field but `heap` is atomic or written once before the thread runs; `heap`
    // is reached only through `heap_words`, whose caller is the block's own thread.
    unsafe impl Sync for Tcb {}

    static FIRST: Tcb = Tcb {
        tp_at_start: 0,
        id: AtomicU32::new(0),
        reply: [AtomicU32::new(0), AtomicU32::new(0)],
        heap: UnsafeCell::new([0; TCB_HEAP_WORDS]),
    };

    /// What a thread's end runs before the kernel takes it (the allocator gives the thread's
    /// caches back): one hook for the process, a `fn(&Tcb)` or 0.
    static AT_EXIT: AtomicUsize = AtomicUsize::new(0);

    /// Registers the process's one end-of-thread hook. It runs on the ending thread, with
    /// that thread's block, before `thread_exit` — not for the first thread, whose end is
    /// the process's.
    pub fn at_exit(hook: fn(&Tcb)) {
        AT_EXIT.store(hook as usize, Ordering::Release);
    }

    /// The calling thread's control block. It is the calling thread's: hand it to no other
    /// thread — a started thread's block ends with its stack.
    #[must_use]
    pub fn current() -> &'static Tcb {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let mut at: usize;
            // SAFETY: reads one register; no memory, no stack.
            unsafe {
                core::arch::asm!("mv {0}, tp", out(reg) at, options(nomem, nostack, preserves_flags));
            }
            if at == 0 {
                // The process's first thread: the kernel started it with `tp = 0` and every
                // other thread got its block from the trampoline.
                at = core::ptr::addr_of!(FIRST) as usize;
                // SAFETY: `tp` is the thread's own register (RFC-0124 §4) and nothing this
                // program compiles keeps anything else in it.
                unsafe {
                    core::arch::asm!("mv tp, {0}", in(reg) at, options(nomem, nostack, preserves_flags));
                }
            }
            // SAFETY: `tp` names the first thread's static block or the block the trampoline
            // made at the top of this thread's stack, which lives as long as the thread.
            unsafe { &*(at as *const Tcb) }
        }
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        {
            &FIRST
        }
    }

    impl Tcb {
        /// The thread's id — what `spawn` answered its starter and a lock's owner word names.
        /// Asked of the kernel once per thread.
        #[must_use]
        pub fn id(&self) -> u32 {
            match self.id.load(Ordering::Relaxed) {
                0 => {
                    let id = super::pid().unwrap_or(0);
                    self.id.store(id, Ordering::Relaxed);
                    id
                }
                id => id,
            }
        }

        /// Whether this is the process's first thread — the one its declared inboxes belong to.
        #[must_use]
        pub fn is_first(&self) -> bool {
            core::ptr::eq(self, &FIRST)
        }

        /// What `tp` held when the kernel started the thread: 0 (RFC-0124 §4).
        #[must_use]
        pub fn tp_at_start(&self) -> usize {
            self.tp_at_start
        }

        /// The reply channel that is this thread's own (SEND slot, RECV slot), if it has one.
        #[must_use]
        pub fn reply(&self) -> Option<(Cap, Cap)> {
            let pair =
                (self.reply[0].load(Ordering::Acquire), self.reply[1].load(Ordering::Acquire));
            (pair.0 != 0 && pair.1 != 0).then_some(pair)
        }

        /// Makes `send`/`recv` this thread's own reply channel; its end closes both.
        pub fn set_reply(&self, send: Cap, recv: Cap) {
            self.reply[0].store(send, Ordering::Release);
            self.reply[1].store(recv, Ordering::Release);
        }

        /// The allocator's words of this block.
        ///
        /// # Safety
        /// The caller is the thread this block belongs to, and holds no other reference into
        /// the words.
        #[must_use]
        pub unsafe fn heap_words(&self) -> *mut [usize; TCB_HEAP_WORDS] {
            self.heap.get()
        }
    }

    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    extern "C" {
        fn __nexus_thread_trampoline();
    }

    /// Starts a thread of the caller's process running `entry(arg)` on a stack of
    /// `stack_bytes` the kernel makes. Returns the thread's id; join it with
    /// [`super::wait`]. `InvalidArgument`: a stack outside [`STACK_MIN`]`..=`[`STACK_MAX`].
    #[must_use = "thread spawn result must be handled"]
    pub fn spawn(entry: extern "C" fn(usize), arg: usize, stack_bytes: usize) -> SysResult<Pid> {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            const SYSCALL_THREAD_SPAWN: usize = 75;
            // SAFETY: raw register arguments; the kernel validates every one of them and
            // starts the thread at the trampoline above with `entry` and `arg` in a0/a1.
            let raw = unsafe {
                ecall5(
                    SYSCALL_THREAD_SPAWN,
                    __nexus_thread_trampoline as *const () as usize,
                    entry as usize,
                    arg,
                    stack_bytes,
                    0,
                )
            };
            decode_syscall(raw).map(|pid| pid as Pid)
        }
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        {
            let _ = (entry, arg, stack_bytes);
            Err(AbiError::Unsupported)
        }
    }

    /// Ends the calling thread with `status` for whoever joins it. The process runs on; from
    /// its first thread this is the process's exit.
    pub fn exit(status: i32) -> ! {
        let me = current();
        if !me.is_first() {
            let hook = AT_EXIT.load(Ordering::Acquire);
            if hook != 0 {
                // SAFETY: the word is 0 or a `fn(&Tcb)` stored by `at_exit`.
                let hook: fn(&Tcb) = unsafe { core::mem::transmute(hook) };
                hook(me);
            }
            if let Some((send, recv)) = me.reply() {
                me.set_reply(0, 0);
                let _ = super::cap_close(send);
                let _ = super::cap_close(recv);
            }
        }
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        // SAFETY: the call does not return; its argument is a plain word.
        unsafe {
            const SYSCALL_THREAD_EXIT: usize = 76;
            let _ = ecall1(SYSCALL_THREAD_EXIT, status as usize);
        }
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        let _ = status;
        loop {
            core::hint::spin_loop();
        }
    }
}

/// Resumes a suspended CHILD process — the one a spawn left Suspended, or one the caller froze
/// with [`task_suspend`] — and every thread of it (ADR-0082). The kernel checks parentage:
/// `Err(NoSuchPid)` for a task that is not the caller's live child, or not suspended.
#[cfg(nexus_env = "os")]
pub fn task_resume(pid: Pid) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_RESUME: usize = 32;
        let raw = unsafe { ecall1(SYSCALL_TASK_RESUME, pid as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = pid;
        Err(AbiError::Unsupported)
    }
}

/// Freezes a CHILD process (ADR-0082, RFC-0111): the child and every thread of it stop at
/// their next kernel entry and receive no CPU until [`task_resume`]. A sender that would
/// park on one of its endpoints gets [`crate::IpcError::Frozen`] instead. Returns how many
/// tasks parked at once (a running one parks at its hart's next trap entry). Idempotent;
/// `Err(NoSuchPid)` for a task that is not the caller's live child.
#[cfg(nexus_env = "os")]
pub fn task_suspend(pid: Pid) -> SysResult<usize> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_SUSPEND: usize = 65;
        let raw = unsafe { ecall1(SYSCALL_TASK_SUSPEND, pid as usize) };
        decode_syscall(raw)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = pid;
        Err(AbiError::Unsupported)
    }
}

/// Kills a CHILD process the caller spawned `killable` (ADR-0082, RFC-0111): the child and
/// every thread of it exit with [`ExitReason::Killed`]; the caller hears through its
/// child-death endpoint and reaps the zombie with `wait`. `Err(CapabilityDenied)` for a child
/// spawned without the killable flag, `Err(NoSuchPid)` for a task that is not the caller's
/// live child. The kill never waits for the child.
#[cfg(nexus_env = "os")]
pub fn task_kill(pid: Pid) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_TASK_KILL: usize = 66;
        let raw = unsafe { ecall1(SYSCALL_TASK_KILL, pid as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = pid;
        Err(AbiError::Unsupported)
    }
}

/// Makes a process from a SEALED image (ADR-0080, syscall 63) — the one loader. `image` is a
/// `Vmo`/`VmoRo` capability of an object sealed with [`crate::vmo_seal`] (or made by
/// [`crate::sealed_image`]); the kernel maps the image's read-only and executable segments
/// from the object's own frames — shared by every process of that image — copies its data
/// segment and gives the process a lazy `.bss` and stack. The task starts Suspended; the
/// caller grants its capabilities and resumes it. `service_name` (≤ 64 bytes, may be empty)
/// becomes the kernel-attributed identity (RFC-0004). `birth` ([`Birth`]) is the parent's
/// one-time decision: whether it may ever [`task_kill`] the process (ADR-0082: an app yes, a
/// service no) and its memory limit (ADR-0118). Killable without a limit is `InvalidArgument`
/// unless the caller is limited — then the child shares the caller's account. An image whose
/// own `.bss` and stack pass the limit is `OverLimit`.
#[cfg(nexus_env = "os")]
pub fn exec_vmo(
    image: Handle,
    stack_pages: usize,
    global_pointer: u64,
    service_name: &str,
    birth: Birth,
) -> SysResult<Pid> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_EXEC_VMO: usize = 63;
        if stack_pages == 0 || service_name.len() > 64 {
            return Err(AbiError::InvalidArgument);
        }
        let raw = unsafe {
            ecall6(
                SYSCALL_EXEC_VMO,
                image as usize,
                stack_pages,
                global_pointer as usize,
                service_name.as_ptr() as usize,
                service_name.len(),
                birth.word() as usize,
            )
        };
        decode_syscall(raw).map(|pid| pid as Pid)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (image, stack_pages, global_pointer, service_name, birth);
        Err(AbiError::Unsupported)
    }
}

/// Ends the PROCESS with the exit `status`, from whichever of its threads calls it (ADR-0105):
/// every other thread goes with it. One thread ends itself with [`thread::exit`].
#[cfg(nexus_env = "os")]
pub fn exit(status: i32) -> ! {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    unsafe {
        const SYSCALL_EXIT: usize = 11;
        let _ = ecall1(SYSCALL_EXIT, status as usize);
        core::hint::spin_loop();
        loop {
            core::hint::spin_loop();
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = status;
        loop {
            core::hint::spin_loop();
        }
    }
}

/// Waits for the child identified by `pid` (or any child when `pid <= 0`).
#[cfg(nexus_env = "os")]
pub fn wait(pid: i32) -> SysResult<(Pid, i32)> {
    wait_with_reason(pid).map(|(pid, code, _reason)| (pid, code))
}

/// ADR-0056: `wait` plus the kernel-attributed exit reason. Supervision and
/// crash reporting MUST use this variant — the bare exit code cannot tell a
/// fault kill from a voluntary `exit(-22)`.
#[cfg(nexus_env = "os")]
pub fn wait_with_reason(pid: i32) -> SysResult<(Pid, i32, ExitReason)> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_WAIT: usize = 12;
        let (raw_pid, raw_status) = unsafe { ecall1_pair(SYSCALL_WAIT, pid as usize) };
        let pid = decode_syscall(raw_pid)?;
        let (code, reason) = ExitReason::decode_wait_status(raw_status);
        Ok((pid as Pid, code, reason))
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = pid;
        Err(AbiError::Unsupported)
    }
}

/// RFC-0081: non-blocking reap of ONE ready zombie child. Returns
/// `Ok(Some((pid, status)))` when a child was reaped, or `Ok(None)` when no
/// child is ready — never blocks. A service reaper loop drains this until
/// `None` so its exited children's address spaces are reclaimed promptly.
#[cfg(nexus_env = "os")]
pub fn wait_nohang() -> SysResult<Option<(Pid, i32)>> {
    wait_nohang_with_reason().map(|opt| opt.map(|(pid, code, _reason)| (pid, code)))
}

/// ADR-0056: `wait_nohang` plus the kernel-attributed exit reason (see
/// [`wait_with_reason`]). The reaper-of-record uses this so crash handling
/// never has to guess from the exit code.
#[cfg(nexus_env = "os")]
pub fn wait_nohang_with_reason() -> SysResult<Option<(Pid, i32, ExitReason)>> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_WAIT_NOHANG: usize = 52;
        // Arg is ignored by the kernel (reaps any ready child); pass 0.
        let (raw_pid, raw_status) = unsafe { ecall1_pair(SYSCALL_WAIT_NOHANG, 0) };
        let pid = decode_syscall(raw_pid)?;
        if pid == 0 {
            // 0 = nothing ready to reap (a reaped child is always pid >= 1).
            Ok(None)
        } else {
            let (code, reason) = ExitReason::decode_wait_status(raw_status);
            Ok(Some((pid as Pid, code, reason)))
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// The op byte of the frame a child's death writes into the endpoint its parent bound with
/// [`child_exit_bind`](crate::syscall::caps::child_exit_bind) (TASK-0333 6a). Payload:
/// `op: u8, pid: u32le, code: i32le, reason: u32le` — the reason word is the kernel's
/// (ADR-0056), the same word `wait` packs into its status.
pub const OP_CHILD_EXITED: u8 = 0x31;

/// Decodes one child-death frame: the pid, the exit code, WHY (`Fault`/`Killed` are the
/// kernel's own). `None` for anything else on the endpoint — the frame is a wake, the zombie
/// table (`wait_nohang_with_reason`) stays the truth. Pure, host-tested.
pub fn decode_child_exited(frame: &[u8]) -> Option<(u32, i32, crate::ExitReason)> {
    if frame.len() != 13 || frame[0] != OP_CHILD_EXITED {
        return None;
    }
    let pid = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
    let code = u32::from_le_bytes([frame[5], frame[6], frame[7], frame[8]]);
    let word = u32::from_le_bytes([frame[9], frame[10], frame[11], frame[12]]);
    let (code, reason) =
        crate::ExitReason::decode_wait_status(((word as usize) << 32) | code as usize);
    Some((pid, code, reason))
}

#[cfg(test)]
mod child_exit_tests {
    use super::{decode_child_exited, OP_CHILD_EXITED};
    use crate::ExitReason;

    fn frame(pid: u32, code: i32, word: u32) -> [u8; 13] {
        let mut f = [0u8; 13];
        f[0] = OP_CHILD_EXITED;
        f[1..5].copy_from_slice(&pid.to_le_bytes());
        f[5..9].copy_from_slice(&code.to_le_bytes());
        f[9..13].copy_from_slice(&word.to_le_bytes());
        f
    }

    #[test]
    fn a_death_frame_names_the_child_the_code_and_the_reason() {
        assert_eq!(decode_child_exited(&frame(77, 0, 0)), Some((77, 0, ExitReason::Clean)));
        assert_eq!(decode_child_exited(&frame(77, -22, 0)), Some((77, -22, ExitReason::Error)));
        assert_eq!(
            decode_child_exited(&frame(9, -22, 2 | (0x0d << 8))),
            Some((9, -22, ExitReason::Fault { cause: 0x0d }))
        );
        assert_eq!(decode_child_exited(&frame(9, -22, 3)), Some((9, -22, ExitReason::Killed)));
    }

    #[test]
    fn test_reject_frames_of_another_shape() {
        assert_eq!(decode_child_exited(&frame(1, 0, 0)[..12]), None, "short");
        let mut other = frame(1, 0, 0);
        other[0] = 0x30; // a timer's fire
        assert_eq!(decode_child_exited(&other), None, "another op");
    }
}
