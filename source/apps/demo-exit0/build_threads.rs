// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The payloads of `build.rs` whose processes run THREADS (RFC-0124 §4): the exit
//! storm's two (TASK-0330 P10) and the two a thread ends (TASK-0364 P4) — hand-assembled,
//! registers only, so a process is a page of text.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! ADR: docs/adr/0007-executable-payloads-architecture.md

use exec_image::rv::*;

use super::push;

/// What a storm or probe process's leader exits with when it could not start its thread:
/// never 0, so a clean exit proves the threads were started.
const STORM_SETUP_FAILED: i32 = 9;

/// `thread_spawn` = 75 as `nexus_abi::thread` makes it: a0 = entry, a1/a2 = the two words the
/// thread starts with in a0/a1, a3 = the stack's bytes (the kernel makes it, a guard page
/// below), a4 = flags 0 → the thread's id; it runs at once. `thread_exit` = 76 ends one
/// thread, `exit` = 11 the process from any of them (RFC-0124 §4).
const SYSCALL_THREAD_SPAWN: i32 = 75;
const SYSCALL_THREAD_EXIT: i32 = 76;
/// The stack a payload's thread asks for, in pages of 4 KiB (`lui`'s unit).
const THREAD_STACK_PAGES: i32 = 4;

const ECALL: u32 = 0x0000_0073;
const ZERO: u8 = 0;
const SP: u8 = 2;
const T1: u8 = 6;
const S0: u8 = 8;
const S1: u8 = 9;
const A0: u8 = 10;
const A1: u8 = 11;
const A2: u8 = 12;
const A3: u8 = 13;
const A4: u8 = 14;
const A7: u8 = 17;

/// `a7 = nr; a0 = code; ecall`, then a loop the call never returns into.
fn end_with(ins: &mut Vec<u32>, nr: i32, code: i32) {
    ins.push(encode_addi(A0, ZERO, code));
    ins.push(encode_addi(A7, ZERO, nr));
    ins.push(ECALL);
    ins.push(0x0000_006f); // jal x0, 0
}

/// `a0 = thread_spawn(<entry>, 0, 0, THREAD_STACK_PAGES, 0)`, then `blt a0, x0, <fail>`.
/// Returns the slots of the entry's `auipc`/`addi` pair and of the branch, patched by
/// [`patch_thread_starts`].
fn start_thread(ins: &mut Vec<u32>) -> (usize, usize) {
    let entry = ins.len();
    ins.push(encode_auipc(A0, 0));
    ins.push(0);
    ins.push(encode_addi(A1, ZERO, 0));
    ins.push(encode_addi(A2, ZERO, 0));
    ins.push(encode_lui(A3, THREAD_STACK_PAGES));
    ins.push(encode_addi(A4, ZERO, 0));
    ins.push(encode_addi(A7, ZERO, SYSCALL_THREAD_SPAWN));
    ins.push(ECALL);
    let fail = ins.len();
    ins.push(0);
    (entry, fail)
}

/// Points each start (`start_thread`'s slots) at its thread's first instruction and at `fail`.
fn patch_thread_starts(ins: &mut [u32], starts: &[((usize, usize), usize)], fail: usize) {
    let at = |idx: usize| (idx * 4) as i32;
    for &((entry_slot, fail_slot), entry) in starts {
        ins[entry_slot + 1] = encode_addi(A0, A0, at(entry) - at(entry_slot));
        ins[fail_slot] = encode_blt(A0, ZERO, at(fail) - at(fail_slot));
    }
}

fn text_of(ins: Vec<u32>) -> Vec<u8> {
    let mut text = Vec::with_capacity(ins.len() * 4);
    for w in ins {
        push(&mut text, w);
    }
    text
}

/// A process of the exit storm (TASK-0330 P10): its leader starts two threads — one yields
/// for ever, one yields three times and ends itself — and then exits (`leader_exits`) or
/// yields for ever until it is killed. Either way the process dies with a thread running or a
/// thread's exit unreaped. It prints nothing: a storm is hundreds. The threads use no stack —
/// registers only.
pub fn build_storm_text(leader_exits: bool) -> Vec<u8> {
    const SYSCALL_YIELD: i32 = 0;
    const SYSCALL_EXIT: i32 = 11;
    const SHORT_YIELDS: i32 = 3;

    let mut ins: Vec<u32> = Vec::new();
    let starts = [start_thread(&mut ins), start_thread(&mut ins)];
    // The leader: exits now — the process's exit, under its threads — or falls into the
    // spinner's loop.
    if leader_exits {
        end_with(&mut ins, SYSCALL_EXIT, 0);
    }
    // spin: yield for ever.
    let spin = ins.len();
    ins.push(encode_addi(A7, ZERO, SYSCALL_YIELD));
    ins.push(ECALL);
    ins.push(encode_jal(0, -8));
    // short: yield SHORT_YIELDS times, then end this thread alone.
    let short = ins.len();
    ins.push(encode_addi(S1, ZERO, SHORT_YIELDS));
    ins.push(encode_addi(A7, ZERO, SYSCALL_YIELD));
    ins.push(ECALL);
    ins.push(encode_addi(S1, S1, -1));
    ins.push(encode_bne(S1, ZERO, -12));
    end_with(&mut ins, SYSCALL_THREAD_EXIT, 0);
    // fail: the leader could not start a thread.
    let fail = ins.len();
    end_with(&mut ins, SYSCALL_EXIT, STORM_SETUP_FAILED);

    patch_thread_starts(&mut ins, &[(starts[0], spin), (starts[1], short)], fail);
    text_of(ins)
}

/// What a thread of a probe process does to its process (RFC-0124 §4, ADR-0105).
#[derive(Clone, Copy)]
pub enum ThreadEnds {
    /// Writes the lowest byte of its stack, then the byte below it — the guard page.
    Overflow,
    /// Calls `exit(THREAD_EXIT_CODE)`: the process's exit, from a thread.
    Exit,
}

/// The status a probe's thread ends its process with (`ThreadEnds::Exit`).
const THREAD_EXIT_CODE: i32 = 42;
/// What a probe's leader exits with when its thread came back although it must have ended
/// the process: the guard page took a write, or the thread's fault left the process running.
const THREAD_CAME_BACK: i32 = 7;

/// What the overflowing thread prints once it wrote the LOWEST byte of its stack — the stack
/// has the length it asked for; the next store is the byte below it.
const THREAD_STACK_BOTTOM: &[u8] = b"child: thread stack bottom\n\0";

/// A process whose THREAD ends it (TASK-0364 P4). The leader starts one thread and —
/// `Overflow` — waits for it, blocked, or — `Exit` — yields for ever, so the two ends meet a
/// leader off every hart and one that runs. The parent reads how the process ended: a fault
/// with the store's cause, or the thread's own status. A leader that sees its thread end
/// exits [`THREAD_CAME_BACK`] — the proof fails loudly; one that outlives a thread's `exit`
/// spins, and its parent's wait is what times out.
pub fn build_thread_ends_text(ends: ThreadEnds) -> Vec<u8> {
    const SYSCALL_YIELD: i32 = 0;
    const SYSCALL_EXIT: i32 = 11;
    const SYSCALL_WAIT: i32 = 12;
    const SYSCALL_DEBUG_PUTC: i32 = 16;

    let mut ins: Vec<u32> = Vec::new();
    let mut msg_slot = None;
    let start = start_thread(&mut ins);
    match ends {
        ThreadEnds::Overflow => {
            // wait(a0 = the thread): it ends only if the guard page took the write.
            ins.push(encode_addi(A7, ZERO, SYSCALL_WAIT));
            ins.push(ECALL);
            end_with(&mut ins, SYSCALL_EXIT, THREAD_CAME_BACK);
        }
        ThreadEnds::Exit => {
            ins.push(encode_addi(A7, ZERO, SYSCALL_YIELD));
            ins.push(ECALL);
            ins.push(encode_jal(0, -8));
        }
    }
    let thread = ins.len();
    match ends {
        ThreadEnds::Overflow => {
            // t1 = sp − the stack's bytes: its lowest byte (sp is its top at the entry).
            ins.push(encode_addi(T1, SP, -2048));
            for _ in 1..THREAD_STACK_PAGES * 2 {
                ins.push(encode_addi(T1, T1, -2048));
            }
            // The stack's lowest byte is the thread's to write …
            ins.push(encode_sb(ZERO, T1, 0));
            // … it says so (s0 = the message, patched below; one byte a call) …
            msg_slot = Some(ins.len());
            ins.push(encode_auipc(S0, 0));
            ins.push(0);
            ins.push(encode_lbu(A0, S0, 0));
            ins.push(encode_beq(A0, ZERO, 20));
            ins.push(encode_addi(A7, ZERO, SYSCALL_DEBUG_PUTC));
            ins.push(ECALL);
            ins.push(encode_addi(S0, S0, 1));
            ins.push(encode_jal(0, -20));
            // … and the byte below it is the guard: the store that ends the process.
            ins.push(encode_sb(ZERO, T1, -1));
            end_with(&mut ins, SYSCALL_THREAD_EXIT, 0);
        }
        ThreadEnds::Exit => end_with(&mut ins, SYSCALL_EXIT, THREAD_EXIT_CODE),
    }
    let fail = ins.len();
    end_with(&mut ins, SYSCALL_EXIT, STORM_SETUP_FAILED);

    patch_thread_starts(&mut ins, &[(start, thread)], fail);
    if let Some(slot) = msg_slot {
        let code_size = (ins.len() * 4) as i32;
        ins[slot + 1] = encode_addi(S0, S0, code_size - (slot * 4) as i32);
    }
    let mut text = text_of(ins);
    if msg_slot.is_some() {
        text.extend_from_slice(THREAD_STACK_BOTTOM);
    }
    text
}
