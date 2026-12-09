// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Waiting on a word of the caller's own memory and waking through it (RFC-0124
//! §2–§3): `futex_wait` (77), `futex_wake` (78). What locks and condition variables of one
//! process are built from — the uncontended path is an atomic operation in user memory and no
//! syscall. The kernel reads the word, never writes it, and names it by the caller's address
//! space and the address: no call reaches another process's waiters.
//!
//! The contract of a user: change the word, THEN wake. A waiter that finds the expected value
//! sleeps until a wake through the word; one that finds another value is told so. A wake may
//! be spurious — the caller looks at its condition again.
//!
//! An owner word ([`wait_for_owner`]): the word's low 30 bits are the id of the thread that
//! will wake the caller — a lock's holder. While the caller waits, that thread runs with the
//! caller's time right (if it holds one), so a lock held by a thread without one does not
//! hold up a thread with one. The bits above ([`OWNER_MASK`]) are the lock's own.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `SELFTEST: futex ok`, `KSELFTEST: futex pi ok` (QEMU, the board)
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use core::sync::atomic::AtomicU32;

use super::*;

/// The bits of an owner word that are its holder's thread id.
pub const OWNER_MASK: u32 = (1 << 30) - 1;

/// `futex_wait`'s flag: the word names the thread that will wake the caller.
const FLAG_OWNER: usize = 1;

fn wait_with(
    word: *const AtomicU32,
    expected: u32,
    deadline_ns: u64,
    flags: usize,
) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_FUTEX_WAIT: usize = 77;
        // SAFETY: plain register arguments; the kernel reads the word through the caller's own
        // tables — an address that is no readable word is refused — and writes nothing.
        let raw = unsafe {
            ecall4(
                SYSCALL_FUTEX_WAIT,
                word as usize,
                expected as usize,
                deadline_ns as usize,
                flags,
            )
        };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (word, expected, deadline_ns, flags);
        Err(AbiError::Unsupported)
    }
}

/// Waits while `word` holds `expected`, until a wake through `word` or `deadline_ns` (absolute,
/// the clock of [`super::nsec`]; 0: no deadline). `Ok`: woken — possibly for nothing, look
/// again. `WouldBlock`: the word holds another value. `TimedOut`.
pub fn wait(word: &AtomicU32, expected: u32, deadline_ns: u64) -> SysResult<()> {
    wait_with(word, expected, deadline_ns, 0)
}

/// [`wait`] on a word named by its address — one that lies in memory the caller manages
/// itself. Nothing is dereferenced here: the kernel reads it, and answers `BadAddress` for an
/// address that is no aligned, readable word of the caller's memory.
pub fn wait_at(word: *const AtomicU32, expected: u32, deadline_ns: u64) -> SysResult<()> {
    wait_with(word, expected, deadline_ns, 0)
}

/// [`wait`] on a word whose low 30 bits name the thread that will wake the caller: it runs
/// with the caller's time right meanwhile. `NoSuchPid`: the word names no other live thread of
/// this process — a lock nobody holds is not waited for.
pub fn wait_for_owner(word: &AtomicU32, expected: u32, deadline_ns: u64) -> SysResult<()> {
    wait_with(word, expected, deadline_ns, FLAG_OWNER)
}

/// Parks the calling thread for good: a wait on a word nobody wakes, without a deadline. The
/// halt of a thread that must stay alive with nothing left to do — its supervisor still sees
/// it, and it costs no CPU (TASK-0370 P0: the halt is never a yield loop). A spurious wake
/// waits again. Never returns.
pub fn park_forever() -> ! {
    static NEVER: AtomicU32 = AtomicU32::new(0);
    loop {
        let _ = wait(&NEVER, 0, 0);
    }
}

/// Wakes up to `n` threads that wait on `word` — those that wait with a time right first.
/// Returns how many it woke.
pub fn wake(word: &AtomicU32, n: usize) -> SysResult<usize> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_FUTEX_WAKE: usize = 78;
        // SAFETY: plain register arguments; the kernel touches no memory of the caller.
        let raw = unsafe { ecall2(SYSCALL_FUTEX_WAKE, word.as_ptr() as usize, n) };
        decode_syscall(raw)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (word, n);
        Err(AbiError::Unsupported)
    }
}
