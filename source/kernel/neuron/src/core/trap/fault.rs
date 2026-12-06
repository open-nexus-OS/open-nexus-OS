// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Trap diagnostics split out of the former single-file trap.rs:
//! LAST_TRAP/TRAP_RING recording, cause decoding (is_interrupt/describe_cause/
//! fmt_trap), raw-UART exception printers, user-stack dumper, HPM/rdcycle CSR
//! emulation helpers and the trap_symbols nearest-symbol lookup.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;

// ——— diagnostics ———

#[cfg(any(debug_assertions, feature = "trap_ring"))]
const TRAP_RING_LEN: usize = 64;

/// The last traps of the machine, for a panic's text.
#[cfg(any(debug_assertions, feature = "trap_ring"))]
struct TrapLog {
    ring: [Option<TrapFrame>; TRAP_RING_LEN],
    /// Traps recorded: the next one's place.
    count: usize,
}

/// Only ever tried, never waited for: a trap whose record meets another hart's is not recorded,
/// and a hart that died inside a record still prints. So it has no lock class (RFC-0102).
#[cfg(any(debug_assertions, feature = "trap_ring"))]
static TRAP_LOG: spin::Mutex<TrapLog> =
    spin::Mutex::new(TrapLog { ring: [None; TRAP_RING_LEN], count: 0 });

#[cfg_attr(not(all(target_arch = "riscv64", target_os = "none")), allow(dead_code))]
#[inline]
pub(super) fn uart_print_exc(scause: usize, sepc: usize, stval: usize) {
    let mut u = crate::uart::raw_writer();
    let _ = u.write_str("EXC: scause=0x");
    uart_write_hex(&mut u, scause);
    let _ = u.write_str(" sepc=0x");
    uart_write_hex(&mut u, sepc);
    let _ = u.write_str(" stval=0x");
    uart_write_hex(&mut u, stval);
    let _ = u.write_str("\n");
}

#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(super) fn dump_user_stack_for_task(
    task: &crate::sched::record::Record,
    spaces: &AddressSpaceManager,
    sp: usize,
) {
    const STACK_WORDS: usize = 8;
    if sp == 0 {
        return;
    }
    let handle = match task.address_space() {
        Some(h) => h,
        None => return,
    };
    // The words are read with the space held — none of their pages goes meanwhile — and printed
    // with it free (TASK-0330 P10: the print was 400-600 us of the space on the board).
    let words: [Option<usize>; STACK_WORDS] = match spaces.get(handle) {
        Ok(space) => core::array::from_fn(|index| {
            let addr = sp.wrapping_add(index * core::mem::size_of::<usize>());
            let word = |pa| crate::phys::phys_to_virt(pa) as *const usize;
            // SAFETY: a frame the held space's page table maps, in the direct map; `sp` was
            // the task's, so its alignment is checked before the read.
            (addr % core::mem::size_of::<usize>() == 0)
                .then(|| space.page_table().translate(addr))
                .flatten()
                .map(|pa| unsafe { core::ptr::read_volatile(word(pa)) })
        }),
        Err(_) => return,
    };
    // The console the tree named (RFC-0098 C3), lock-free: this runs inside a fault.
    let write_byte = crate::hal::platform::console_write_byte;
    let write = |text: &[u8]| text.iter().for_each(|&b| write_byte(b));
    let write_hex = |value: usize, digits: usize| {
        write(b"0x");
        for shift in (0..digits).rev() {
            let nibble = ((value >> (shift * 4)) & 0xf) as u8;
            write_byte(if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) });
        }
    };
    for (index, word) in words.into_iter().enumerate() {
        write(b"[USER-PF] stack +");
        write_hex(index * core::mem::size_of::<usize>(), 4);
        write(b" = ");
        match word {
            Some(value) => write_hex(value, 16),
            None => write(b"<hole>"),
        }
        write_byte(b'\n');
    }
}

const INTERRUPT_FLAG: usize = usize::MAX - (usize::MAX >> 1);

// ——— HPM CSR emulation helpers ———

#[inline]
#[allow(dead_code)]
/// The saved-frame + user-stack snapshot of the faulting task (moved out of
/// the handler for the module-size ratchet; folded in interactive boots).
pub(super) fn dump_task_frame_snapshot(sp: usize) {
    if let Some((_, tables)) = super::ipc_entry::exit_objects() {
        let tasks = task::TaskTable::facade();
        if let Some(task) = tasks.task(tasks.current_pid()) {
            dump_user_stack_for_task(task, tables.address_spaces, sp);
            let tf = task.frame();
            let write_field = |label: &[u8], value: usize| {
                let write_byte = crate::hal::platform::console_write_byte;
                for &b in b"[USER-PF] task " {
                    write_byte(b);
                }
                for &b in label {
                    write_byte(b);
                }
                for &b in b"=0x" {
                    write_byte(b);
                }
                for shift in (0..16).rev() {
                    let nibble = ((value >> (shift * 4)) & 0xf) as u8;
                    let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                    write_byte(ch);
                }
                write_byte(b'\n');
            };
            write_field(b"sepc", tf.sepc);
            write_field(b"sp", tf.x[2]);
        }
    }
}

fn is_csr_op(inst: u32) -> bool {
    // SYSTEM opcode (0b1110011), funct3 in {001,010,011} => CSRRW/CSRRS/CSRRC
    (inst & 0x7f) == 0b111_0011 && matches!((inst >> 12) & 0x7, 0b001..=0b011)
}
#[inline]
pub(super) fn is_rdcycle_or_time(inst: u32) -> bool {
    // rdcycle/rdtime encodings are CSRRS with rs1=x0 and CSR=cycle/time
    if (inst & 0x7f) != 0b111_0011 {
        return false;
    }
    let funct3 = (inst >> 12) & 0x7;
    if funct3 != 0b010 {
        return false;
    }
    let csr = ((inst >> 20) & 0x0fff) as u16;
    csr == 0xC00 /*cycle*/ || csr == 0xC01 /*time*/
}
#[inline]
pub(super) fn is_rdinstret(inst: u32) -> bool {
    if (inst & 0x7f) != 0b111_0011 {
        return false;
    }
    let funct3 = (inst >> 12) & 0x7;
    if funct3 != 0b010 {
        return false;
    }
    let csr = ((inst >> 20) & 0x0fff) as u16;
    csr == 0xC02 /*instret*/
}
#[inline]
#[allow(dead_code)]
fn csr_num(inst: u32) -> u16 {
    ((inst >> 20) & 0x0fff) as u16
}
#[inline]
#[allow(dead_code)]
fn rd_index(inst: u32) -> usize {
    ((inst >> 7) & 0x1f) as usize
}

/// Emulate HPM (mhpmcounter{3..31}, mhpmcounterh{3..31}) reads/writes in S-mode by returning 0
/// and advancing sepc by 4. HPM CSRs are M-mode unless M enables access; on typical firmware they are illegal in S.
#[allow(dead_code)]
fn emulate_hpm_csr(frame: &mut TrapFrame, inst: u32) -> bool {
    if !is_csr_op(inst) {
        return false;
    }
    let csr = csr_num(inst);
    let is_hpm = (0x0B03..=0x0B1F).contains(&csr) || (0x0B83..=0x0B9F).contains(&csr);
    if !is_hpm {
        return false;
    }

    let rd = rd_index(inst);
    if rd != 0 {
        frame.set_x(rd, 0);
    } // read-as-zero
    frame.sepc = frame.sepc.wrapping_add(4);
    true
}

#[cfg(any(debug_assertions, feature = "trap_ring"))]
pub fn record(frame: &TrapFrame) {
    if let Some(mut log) = TRAP_LOG.try_lock() {
        let at = log.count % TRAP_RING_LEN;
        log.ring[at] = Some(*frame);
        log.count = log.count.wrapping_add(1);
    }
}

#[cfg(not(any(debug_assertions, feature = "trap_ring")))]
pub fn record(_frame: &TrapFrame) {}

#[cfg(any(debug_assertions, feature = "trap_ring"))]
pub fn last_trap() -> Option<TrapFrame> {
    let log = TRAP_LOG.try_lock()?;
    log.ring[log.count.wrapping_sub(1) % TRAP_RING_LEN]
}

#[cfg(not(any(debug_assertions, feature = "trap_ring")))]
pub fn last_trap() -> Option<TrapFrame> {
    None
}

#[cfg(any(debug_assertions, feature = "trap_ring"))]
pub fn visit_trap_ring(mut f: impl FnMut(usize, &TrapFrame)) {
    let Some(log) = TRAP_LOG.try_lock() else { return };
    for offset in 0..TRAP_RING_LEN {
        let slot = log.count.wrapping_add(offset) % TRAP_RING_LEN;
        if let Some(frame) = &log.ring[slot] {
            f(slot, frame);
        }
    }
}
#[inline]
pub fn is_interrupt(scause: usize) -> bool {
    scause & INTERRUPT_FLAG != 0
}

#[cfg_attr(not(all(target_arch = "riscv64", target_os = "none")), allow(dead_code))]
#[allow(dead_code)]
pub fn describe_cause(scause: usize) -> &'static str {
    let code = scause & (usize::MAX >> 1);
    if is_interrupt(scause) {
        match code {
            1 => "SupervisorSoftInt",
            5 => "SupervisorTimerInt",
            9 => "SupervisorExternalInt",
            _ => "Interrupt",
        }
    } else {
        match code {
            0 => "InstructionAddressMisaligned",
            1 => "InstructionAccessFault",
            2 => "IllegalInstruction",
            3 => "Breakpoint",
            4 => "LoadAddressMisaligned",
            5 => "LoadAccessFault",
            6 => "StoreAMOAddressMisaligned",
            7 => "StoreAMOAccessFault",
            8 => "EnvironmentCallFromUMode",
            9 => "EnvironmentCallFromSMode",
            12 => "InstructionPageFault",
            13 => "LoadPageFault",
            15 => "StoreAMOPageFault",
            _ => "Exception",
        }
    }
}

#[cfg(test)]
mod tests_guard_diag {
    use crate::task::UserGuardInfo;

    fn classify(stval: usize, info: UserGuardInfo) -> Option<&'static str> {
        if stval == info.stack_guard_va {
            Some("STACK")
        } else if info.info_guard_va == Some(stval) {
            Some("BOOTINFO")
        } else {
            None
        }
    }

    #[test]
    fn guard_classifier_recognizes_stack_and_bootinfo() {
        let info = UserGuardInfo { stack_guard_va: 0x2000_1000, info_guard_va: Some(0x2000_3000) };
        assert_eq!(classify(0x2000_1000, info), Some("STACK"));
        assert_eq!(classify(0x2000_3000, info), Some("BOOTINFO"));
        assert_eq!(classify(0x1234_5678, info), None);
    }
}

#[cfg_attr(not(all(target_arch = "riscv64", target_os = "none")), allow(dead_code))]
#[allow(dead_code)]
pub fn fmt_trap<W: Write>(frame: &TrapFrame, f: &mut W) -> fmt::Result {
    writeln!(f, " sepc=0x{:016x}", frame.sepc)?;
    writeln!(f, " scause=0x{:016x} ({})", frame.scause, describe_cause(frame.scause))?;
    writeln!(f, " stval=0x{:016x}", frame.stval)?;
    writeln!(f, " a0..a7 = {:016x?}", &frame.x[10..=17])
}

#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "trap_symbols"))]
#[allow(dead_code)]
mod trap_symbols {
    include!(concat!(env!("OUT_DIR"), "/trap_symbols.rs"));
}
#[cfg(not(all(target_arch = "riscv64", target_os = "none", feature = "trap_symbols")))]
mod trap_symbols {
    #[allow(dead_code)]
    pub static TRAP_SYMBOLS: &[(usize, &str)] = &[];
}

#[allow(dead_code)]
pub(super) fn nearest_symbol(_addr: usize) -> Option<(&'static str, usize)> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        // Binary search in sorted table if present
        let table = &trap_symbols::TRAP_SYMBOLS;
        if table.is_empty() {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = table.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if table[mid].0 <= _addr {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            return None;
        }
        let (base, name) = table[lo - 1];
        Some((name, base))
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        None
    }
}

// ——— how long a user fault's report holds its hart (TASK-0330 S2b) ———

static USER_FAULT_REPORTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static USER_FAULT_REPORT_MAX: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static USER_FAULT_REPORT_TOTAL: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// A user fault's report is out; it began at `t0` (timer ticks). The hart takes no interrupt
/// while it reports, so this is how long a crash held it — on the board 134 ms while a full
/// console queue made the report wait for the serial line.
pub(super) fn note_user_fault_report(t0: u64) {
    use core::sync::atomic::Ordering::Relaxed;
    let ticks = crate::arch::riscv::read_time().wrapping_sub(t0);
    USER_FAULT_REPORTS.fetch_add(1, Relaxed);
    USER_FAULT_REPORT_MAX.fetch_max(ticks, Relaxed);
    USER_FAULT_REPORT_TOTAL.fetch_add(ticks, Relaxed);
}

/// `(reports, longest, all together)` since boot — the times in timer ticks.
pub fn user_fault_report() -> (u32, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (
        USER_FAULT_REPORTS.load(Relaxed),
        USER_FAULT_REPORT_MAX.load(Relaxed),
        USER_FAULT_REPORT_TOTAL.load(Relaxed),
    )
}

/// A step of the fault path that ran for more than 10 ms names itself (the first few):
/// `KINIT: fault long step=<fill|pressure|exit> us= pid= va=` — which part of a fault held
/// its hart that long (a lock it held past its budget is `KINIT: lock long hold … by=83`).
pub(super) fn note_long_step(step: &str, t0: u64, pid: u32, va: usize) {
    let ticks = crate::arch::riscv::read_time().wrapping_sub(t0);
    if ticks <= crate::hal::platform::ns_to_ticks(10_000_000) {
        return;
    }
    static LOGGED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if LOGGED.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 12 {
        log_info!(
            target: "mm",
            "KINIT: fault long step={} us={} pid={} va=0x{:x}",
            step,
            ticks / crate::hal::platform::ticks_per_us().max(1),
            pid,
            va
        );
    }
}

/// A U-mode page fault (`exc` 12/13/15 at `stval`) on a lazy page is a missing page, not an
/// error (ADR-0077): commit and map it, with the thread's own space held and no kernel lock
/// (`fault_entry`), and resume the instruction. `true` = `frame` is what the trap returns to
/// (the same `sepc`, or the hart's loop when the thread parked on a swapped page); `false` = a
/// real fault, the caller reports and kills as before.
pub(super) fn fill_user_fault(frame: &mut TrapFrame, exc: usize, stval: usize) -> bool {
    use crate::lazy::Access;
    let access = match exc {
        12 => Access::Execute,
        13 => Access::Read,
        15 => Access::Write,
        _ => return false,
    };
    super::fault_entry::serve(frame, stval, access)
}

/// Fail-fast for a U-mode fault: kill the offending task (leaving it alive would be an
/// infinite fault storm that blocks boot markers) and send this hart into its scheduler loop.
pub(super) fn kill_faulting_user_task(frame: &mut TrapFrame) {
    // Fail-fast: kill the offending user task (leaving it alive = an
    // infinite fault storm that blocks boot markers) → back to sched.
    crate::smp::tlb::note_activity(
        crate::smp::cpu_current_id(),
        crate::smp::tlb::ACT_FAULT_KILL,
        0,
    );
    // TASK-0330 P10: a task its record carries dies with no kernel lock — the one exit funnel
    // (endpoints closed, peers and the parent woken, each object under its own lock), and
    // this hart, off the dead task's space, returns into its loop. Nothing of the task is
    // touched after the funnel: its exit is published, and its parent may have reaped it.
    let (Some(_), Some((router, tables))) =
        (super::leave::interrupted(), super::ipc_entry::exit_objects())
    else {
        // User mode is entered from a hart's scheduler loop alone, with its task current: a
        // user fault that finds neither would return into the same fault for ever.
        panic!("user fault on a hart that runs no task");
    };
    let (doomed, exit_t0) = (crate::sched::runs_here(), crate::arch::riscv::read_time());
    crate::syscall::api::exit_current_faulted(
        &mut crate::task::TaskTable::facade(),
        router,
        &mut Scheduler::unlocked(),
        tables,
        frame.scause as u8,
    );
    note_long_step("exit", exit_t0, doomed.as_raw(), frame.sepc);
    super::leave::leave(frame);
}
