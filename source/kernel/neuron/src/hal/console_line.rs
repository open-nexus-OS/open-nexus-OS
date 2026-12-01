// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The console funnel's line discipline on the target (TASK-0327B P4 H0d): binds the
//! pure, host-tested `crate::console_line` to `platform::console_write_byte`. Each hart gathers
//! its line in its own buffer and sends it at `\n` as ONE unit — ring and UART bytes, in order —
//! through the gate (`LineOwner`), which is held only while pure console bytes go out. Nothing
//! ever waits for a hart that is doing anything else, so no kernel lock can couple with the
//! console: the first cut (a hart OWNING the line from its first byte) did exactly that on
//! QEMU — IPC round trips of 275 µs against a 64 µs budget, statefs writes past their budget —
//! because a waiter could be holding a lock the owner needed. A hart `tp` does not name yet
//! (the single-hart early boot) and a re-entered hart (a trap mid-push on the same hart) write
//! through byte by byte, as before. The panic path flushes its own hart's line first, so a
//! trapped death still ends at its last byte; a silent death costs at most one partial line
//! per hart in the ring (RFC-0107 note). Userspace's bytes (`debug_putc`, `debug_write`) pass a
//! stage before (TASK-0333 6f-3, `TaskLines`): gathered per TASK and pushed into this hart's
//! line only whole — a hart runs many tasks, and a task switched out mid-line had the next
//! task's line appended to its half (`abilitymgr: execd: exit pid=117 …` on the lowmem lane).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `crate::console_line` (host); the SMP lanes' ladder greps; the board lane

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::console_line::{LineBuf, LineOwner, TaskLines};
use crate::sync::hart_table::{HartTable, SizeError};
use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;

/// The gate a unit goes out through — one hart's whole line at a time.
static GATE: LineOwner = LineOwner::new();

/// Userspace's half lines, per task (TASK-0333 6f-3): a task's bytes enter its hart's line only
/// as a whole line, so a task switched out mid-line can no longer have another task's line
/// appended to its first half. The lock is held while bytes are copied, never while they go out.
static TASK_LINES: RankedLock<TaskLines> =
    RankedLock::with_key(Class::Console, 2, TaskLines::new());

/// A userspace task's console bytes (`debug_putc`, `debug_write`): gathered per task, sent at
/// its `\n` as one line through this hart's funnel (`\r\n` on the wire, as every console line).
pub fn task_write(task: u32, mut bytes: &[u8]) {
    let mut unit = [0u8; LineBuf::CAP];
    while !bytes.is_empty() {
        let (used, n) = TASK_LINES.lock().feed(task, bytes, &mut unit);
        send_task_unit(&unit[..n]);
        bytes = &bytes[used.max(1).min(bytes.len())..];
    }
}

/// A task died: its half line, if it left one, ended now.
pub fn task_exited(task: u32) {
    let mut unit = [0u8; LineBuf::CAP];
    let n = TASK_LINES.lock().exited(task, &mut unit);
    send_task_unit(&unit[..n]);
}

fn send_task_unit(unit: &[u8]) {
    for &b in unit {
        if b == b'\n' {
            super::platform::console_write_byte(b'\r');
        }
        super::platform::console_write_byte(b);
    }
}

/// How long a hart waits at the gate, and the age at which a held gate counts as abandoned
/// (a hart that died mid-unit): a full 256-byte unit at the slowest console rate is ~22 ms
/// while the console writes each byte to the transmitter itself (before the runtime, in a
/// panic); once the serial line reads the ring a unit is a copy into it (TASK-0330 S2b).
const WAIT_NS: u64 = 30_000_000;

/// A hart's line buffer plus its re-entry latch.
struct HartLine {
    line: UnsafeCell<LineBuf>,
    busy: AtomicBool,
}

// SAFETY: `line` is touched only by its own hart, and only while `busy` is held by that hart's
// outermost push (a trap that re-enters mid-push sees `busy` and writes through, never touching
// the buffer). `busy` itself is an atomic.
unsafe impl Sync for HartLine {}

const fn hart_line() -> HartLine {
    HartLine { line: UnsafeCell::new(LineBuf::new()), busy: AtomicBool::new(false) }
}

/// One line per CPU: the boot hart's is the static's own (the console speaks before any
/// allocator runs), the others come with the machine (`smp::size_for_machine`).
static LINES: HartTable<HartLine> = HartTable::new(hart_line());

/// Sizes the line buffers for a machine of `harts` CPUs.
pub fn size(harts: usize) -> Result<(), SizeError> {
    LINES.size(harts, hart_line)
}

/// Emits `byte` as part of this hart's line: gathered, then sent as one unit at `\n`. `emit` is
/// the ring-then-UART path for one byte.
pub fn with_line(byte: u8, emit: impl Fn(u8)) {
    let Some(hart) = crate::smp::cpu_from_hart_local_tp().map(|cpu| cpu.as_index()) else {
        emit(byte);
        return;
    };
    let Some(slot) = LINES.get(hart) else {
        emit(byte);
        return;
    };
    if slot.busy.swap(true, Ordering::Acquire) {
        // Re-entered on the same hart mid-push: write through, never touch the buffer.
        emit(byte);
        return;
    }
    // SAFETY: `busy` is ours until the store below; no other path touches this hart's buffer.
    let line = unsafe { &mut *slot.line.get() };
    if line.push(byte) {
        send_unit(hart, line.take(), &emit);
    }
    slot.busy.store(false, Ordering::Release);
}

/// Sends the current hart's gathered bytes now, whole — the panic path's first act, so the
/// trace ends at the dying hart's last byte.
pub fn flush_current_hart(emit: impl Fn(u8)) {
    let Some(hart) = crate::smp::cpu_from_hart_local_tp().map(|cpu| cpu.as_index()) else {
        return;
    };
    let Some(slot) = LINES.get(hart) else {
        return;
    };
    if slot.busy.swap(true, Ordering::Acquire) {
        // A panic mid-push on this hart: the buffer is in use above us; the bytes it holds
        // are the line being written, and the panic text follows them raw.
        return;
    }
    // SAFETY: as in `with_line`.
    let line = unsafe { &mut *slot.line.get() };
    if !line.is_empty() {
        send_unit(hart, line.take(), &emit);
    }
    slot.busy.store(false, Ordering::Release);
}

/// One unit through the gate: bounded wait, takeover of an abandoned gate, write-through past
/// the bound — never a wait without end, and nothing but console bytes under the gate.
fn send_unit(hart: usize, unit: &[u8], emit: &impl Fn(u8)) {
    let bound = super::platform::ns_to_ticks(WAIT_NS);
    let _ = GATE.begin(hart, bound, crate::arch::riscv::read_time);
    for &b in unit {
        emit(b);
    }
    GATE.end(hart);
}
