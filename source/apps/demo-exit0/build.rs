// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

// Build scripts fail by panicking (unwrap/expect) — the correct failure mode
// for build-time codegen; the restriction lints target runtime code only.
#![allow(clippy::expect_used, clippy::unwrap_used)]

//! CONTEXT: Build script for demo-exit0 application ELF generation
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! ADR: docs/adr/0007-executable-payloads-architecture.md

use std::{cell::Cell, env, fs, path::PathBuf};

use exec_image::rv::*;
use exec_image::tiny::{build_elf, print_and_exit, DONE_OFFSET};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/lib.rs");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));

    let exit0 = build_elf(&print_and_exit(0, b"child: exit0 start\n\0"));
    let out_path = out_dir.join("demo-exit0.elf");
    fs::write(&out_path, exit0).expect("write demo-exit0");

    let exit42 = build_elf(&print_and_exit(42, b"child: exit42 start\n\0"));
    let out_path = out_dir.join("demo-exit42.elf");
    fs::write(&out_path, exit42).expect("write demo-exit42");

    let minidump = build_elf(&build_minidump_text());
    let out_path = out_dir.join("demo-minidump.elf");
    fs::write(&out_path, minidump).expect("write demo-minidump");

    // TASK-0049 / ADR-0056: deterministic fault payload — prints its marker,
    // then loads from VA 0 (unmapped ⇒ load page fault ⇒ the kernel kills it
    // with ExitReason::Fault). The unreachable fallthrough exits voluntarily,
    // so the selftest's reason==fault assert fails loudly, never hangs.
    let fault = build_elf(&build_fault_text(b"child: fault start\n\0"));
    let out_path = out_dir.join("demo-fault.elf");
    fs::write(&out_path, fault).expect("write demo-fault");

    // TASK-0333 6c-1a / ADR-0079: the cache-maintenance probe — prints its marker, then runs
    // `cbo.clean` on a mapped, readable line. It holds no device capability, so the kernel
    // refuses the instruction and kills it with ExitReason::Fault (IllegalInstruction); were
    // it ever allowed, the line exists, the child falls through to exit 7 and the selftest
    // fails loudly — a fault from an unmapped address can never pass for a refusal.
    let cache = build_elf(&build_cache_text(b"child: cache start\n\0"));
    let out_path = out_dir.join("demo-cache.elf");
    fs::write(&out_path, cache).expect("write demo-cache");

    // TASK-0333 6a: the VMO holder — prints its marker, creates a VMO, maps it, writes one
    // byte into it and exits WITHOUT destroying it: what a task leaves behind at exit is what
    // the kernel must take back (RFC-0100 §1). A failed syscall exits 5, never hangs.
    let holder = build_elf(&build_vmo_holder_text(b"child: vmo holder start\n\0"));
    let out_path = out_dir.join("demo-vmo-holder.elf");
    fs::write(&out_path, holder).expect("write demo-vmo-holder");

    // TASK-0330 P10: the exit storm's two processes — a leader that exits under its running
    // threads, and one that runs until it is killed with them.
    for (name, leader_exits) in [("demo-storm-exit.elf", true), ("demo-storm-spin.elf", false)] {
        let storm = build_elf(&build_storm_text(leader_exits));
        fs::write(out_dir.join(name), storm).expect("write demo-storm");
    }
}

/// The bytes the VMO holder keeps at exit (one holder a cycle in the selftest's loop).
const VMO_HOLDER_BYTES: i32 = 0x100000;

/// The VMO holder (TASK-0333 6a): print `msg`, `vmo_create(1 MiB)`, `vm_map` it read/write,
/// store a byte, `exit(0)`. Syscalls as `nexus_abi::syscall::memory` makes them: vmo_create = 5
/// (a0 = slot usize::MAX, a1 = len, a2 = kind 0, a3 = device usize::MAX) → the capability slot;
/// vm_map = 53 (a0 = slot, a1 = offset, a2 = len, a3 = flags READ|WRITE) → the address.
fn build_vmo_holder_text(msg: &[u8]) -> Vec<u8> {
    const SYSCALL_VMO_CREATE: i32 = 5;
    const SYSCALL_EXIT: i32 = 11;
    const SYSCALL_DEBUG_PUTC: i32 = 16;
    const SYSCALL_VM_MAP: i32 = 53;
    const PAGE_READ_WRITE: i32 = (1 << 1) | (1 << 2);
    /// `vmo_create` answered an error (the exit code names the syscall that failed).
    const EXIT_CREATE_FAILED: i32 = 5;
    /// `vm_map` answered an error.
    const EXIT_MAP_FAILED: i32 = 6;

    let mut ins: Vec<u32> = Vec::new();
    let count = Cell::new(0usize);
    let mut emit = |w: u32| {
        ins.push(w);
        count.set(count.get() + 1);
    };

    // s0 = &msg (patched below once the code size is known).
    emit(encode_auipc(8, 0));
    let patch_msg_idx = 1;
    emit(0);
    // loop: a0 = *s0; if a0 == 0 goto done; debug_putc; s0 += 1; goto loop
    let loop_idx = count.get();
    emit(encode_lbu(10, 8, 0));
    let beq_done_idx = count.get();
    emit(0);
    emit(encode_addi(17, 0, SYSCALL_DEBUG_PUTC));
    emit(0x00000073); // ecall
    emit(encode_addi(8, 8, 1));
    let jal_loop_idx = count.get();
    emit(0);
    let done_idx = count.get();

    // vmo_create(slot = -1, len, kind = 0, device = -1) → a0 = the slot, or an error below 0.
    emit(encode_addi(10, 0, -1));
    emit(encode_lui(11, VMO_HOLDER_BYTES >> 12));
    emit(encode_addi(12, 0, 0));
    emit(encode_addi(13, 0, -1));
    emit(encode_addi(17, 0, SYSCALL_VMO_CREATE));
    emit(0x00000073); // ecall
    let blt_create_fail_idx = count.get();
    emit(0);
    // vm_map(slot, 0, len, READ|WRITE) → a0 = the address, or an error below 0.
    emit(encode_addi(11, 0, 0));
    emit(encode_lui(12, VMO_HOLDER_BYTES >> 12));
    emit(encode_addi(13, 0, PAGE_READ_WRITE));
    emit(encode_addi(17, 0, SYSCALL_VM_MAP));
    emit(0x00000073); // ecall
    let blt_map_fail_idx = count.get();
    emit(0);
    // *(u8*)a0 = 1: the page is touched, then the task exits holding the object.
    emit(encode_addi(5, 0, 1));
    emit(encode_sb(5, 10, 0));
    emit(encode_addi(10, 0, 0));
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0
                      // create_failed: exit(5)
    let create_fail_idx = count.get();
    emit(encode_addi(10, 0, EXIT_CREATE_FAILED));
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0
                      // map_failed: exit(6)
    let map_fail_idx = count.get();
    emit(encode_addi(10, 0, EXIT_MAP_FAILED));
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0

    let code_size = (count.get() * 4) as i32;
    let at = |idx: usize| (idx * 4) as i32;
    ins[patch_msg_idx] = encode_addi(8, 8, code_size);
    ins[beq_done_idx] = encode_beq(10, 0, at(done_idx) - at(beq_done_idx));
    ins[jal_loop_idx] = encode_jal(0, at(loop_idx) - at(jal_loop_idx));
    ins[blt_create_fail_idx] = encode_blt(10, 0, at(create_fail_idx) - at(blt_create_fail_idx));
    ins[blt_map_fail_idx] = encode_blt(10, 0, at(map_fail_idx) - at(blt_map_fail_idx));

    let mut text = Vec::with_capacity(ins.len() * 4 + msg.len());
    for w in ins {
        push(&mut text, w);
    }
    text.extend_from_slice(msg);
    text
}

/// What a storm process's leader exits with when its own setup failed (`as_self`, a thread's
/// spawn or resume): never 0, so a clean exit proves both threads were started.
const STORM_SETUP_FAILED: i32 = 9;

/// A process of the exit storm (TASK-0330 P10): its leader starts two threads in its own
/// address space — one yields for ever, one yields three times and exits — and then exits
/// itself (`leader_exits`) or yields for ever until it is killed. Either way the process dies
/// with a thread running or a thread's exit unreaped. It prints nothing: a storm is hundreds.
///
/// Syscalls as `nexus_abi::syscall::task` makes them: as_self = 49 → the space's handle;
/// spawn = 7 (a0 = entry, a1 = stack, a2 = the handle, a3 = 0, a4 = gp) → the thread's pid,
/// suspended; task_resume = 32 (a0 = pid). The threads use no stack — registers only.
fn build_storm_text(leader_exits: bool) -> Vec<u8> {
    const SYSCALL_YIELD: i32 = 0;
    const SYSCALL_SPAWN: i32 = 7;
    const SYSCALL_EXIT: i32 = 11;
    const SYSCALL_TASK_RESUME: i32 = 32;
    const SYSCALL_AS_SELF: i32 = 49;
    const ECALL: u32 = 0x0000_0073;
    const SHORT_YIELDS: i32 = 3;
    // Registers: x0, sp, gp, s0 (the space's handle), s1 (the short thread's count), a0–a4, a7.
    const ZERO: u8 = 0;
    const SP: u8 = 2;
    const GP: u8 = 3;
    const S0: u8 = 8;
    const S1: u8 = 9;
    const A0: u8 = 10;
    const A1: u8 = 11;
    const A2: u8 = 12;
    const A3: u8 = 13;
    const A4: u8 = 14;
    const A7: u8 = 17;

    let mut ins: Vec<u32> = Vec::new();
    // `blt a0, x0, fail` slots and each thread's `auipc`/`addi` pair, patched below.
    let mut fails: Vec<usize> = Vec::new();
    let mut entries: Vec<usize> = Vec::new();
    let exit = |ins: &mut Vec<u32>, code: i32| {
        ins.push(encode_addi(A0, ZERO, code));
        ins.push(encode_addi(A7, ZERO, SYSCALL_EXIT));
        ins.push(ECALL);
        ins.push(0x0000_006f); // jal x0, 0
    };

    // s0 = as_self()
    ins.push(encode_addi(A7, ZERO, SYSCALL_AS_SELF));
    ins.push(ECALL);
    fails.push(ins.len());
    ins.push(0);
    ins.push(encode_addi(S0, A0, 0));
    // Two threads: spawn(entry, a stack address below the leader's, s0, 0, gp), then resume.
    for below_sp in [1024, 2032] {
        entries.push(ins.len());
        ins.push(encode_auipc(A0, 0));
        ins.push(0);
        ins.push(encode_addi(A1, SP, -below_sp));
        ins.push(encode_addi(A2, S0, 0));
        ins.push(encode_addi(A3, ZERO, 0));
        ins.push(encode_addi(A4, GP, 0));
        ins.push(encode_addi(A7, ZERO, SYSCALL_SPAWN));
        ins.push(ECALL);
        fails.push(ins.len());
        ins.push(0);
        ins.push(encode_addi(A7, ZERO, SYSCALL_TASK_RESUME));
        ins.push(ECALL);
        fails.push(ins.len());
        ins.push(0);
    }
    // The leader: exits now, or falls into the spinner's loop.
    if leader_exits {
        exit(&mut ins, 0);
    }
    // spin: yield for ever.
    let spin = ins.len();
    ins.push(encode_addi(A7, ZERO, SYSCALL_YIELD));
    ins.push(ECALL);
    ins.push(encode_jal(0, -8));
    // short: yield SHORT_YIELDS times, then exit(0).
    let short = ins.len();
    ins.push(encode_addi(S1, ZERO, SHORT_YIELDS));
    ins.push(encode_addi(A7, ZERO, SYSCALL_YIELD));
    ins.push(ECALL);
    ins.push(encode_addi(S1, S1, -1));
    ins.push(encode_bne(S1, ZERO, -12));
    exit(&mut ins, 0);
    // fail: the leader's setup failed.
    let fail = ins.len();
    exit(&mut ins, STORM_SETUP_FAILED);

    let at = |idx: usize| (idx * 4) as i32;
    for slot in fails {
        ins[slot] = encode_blt(A0, ZERO, at(fail) - at(slot));
    }
    for (slot, entry) in entries.into_iter().zip([spin, short]) {
        ins[slot + 1] = encode_addi(A0, A0, at(entry) - at(slot));
    }
    let mut text = Vec::with_capacity(ins.len() * 4);
    for w in ins {
        push(&mut text, w);
    }
    text
}

/// `print_and_exit`, with the "done:" tail's first slot (`DONE_OFFSET`, `addi a0, x0,
/// <code>`) replaced by `lbu a0, 0(x0)` — a load from the never-mapped null page, so the kernel
/// kills the child with `ExitReason::Fault` right after it printed its marker (TASK-0049 /
/// ADR-0056). If the load ever stops faulting, the child falls through to the original exit
/// with reason=voluntary and the selftest's tag assert fails loudly instead of hanging.
fn build_fault_text(msg: &[u8]) -> Vec<u8> {
    let mut text = print_and_exit(7, msg);
    text[DONE_OFFSET..DONE_OFFSET + 4].copy_from_slice(&encode_lbu(10, 0, 0).to_le_bytes());
    text
}

/// `print_and_exit`, with the "done:" tail's first slot replaced by `cbo.clean 0(s0)` — s0
/// points at the message's NUL there, a mapped readable line of this text (ADR-0079).
fn build_cache_text(msg: &[u8]) -> Vec<u8> {
    let mut text = print_and_exit(7, msg);
    text[DONE_OFFSET..DONE_OFFSET + 4].copy_from_slice(&encode_cbo_clean(8).to_le_bytes());
    text
}

/// SEND half of the payload's private reply endpoint, granted by execd
/// (`slots::app_child::MINIDUMP_REPLY_SEND`). Moved with the PUT.
const MINIDUMP_REPLY_SEND_SLOT: i32 = 9;

fn build_minidump_text() -> Vec<u8> {
    const SYSCALL_YIELD: i32 = 0;
    const SYSCALL_EXIT: i32 = 11;
    const SYSCALL_IPC_SEND_V1: i32 = 14;
    const SYSCALL_DEBUG_PUTC: i32 = 16;
    const SYSCALL_IPC_RECV_V1: i32 = 18;
    const STACK_SCRATCH_SIZE: i32 = 64;
    const HDR_RSP_OFF: i32 = 0;
    const STATEFS_RSP_OFF: i32 = 16;
    const RSP_MAX: i32 = 32;
    const STATEFS_SEND_SLOT: i32 = 7;
    const STATEFS_RECV_SLOT: i32 = 8;
    // The moved reply cap lives in the header (see `build_msg_header`), not in the code.
    let _ = MINIDUMP_REPLY_SEND_SLOT;

    const MSG: &[u8] = b"child: minidump start\n\0";
    const DUMP_NAME: &[u8] = b"demo.minidump";
    const DUMP_PATH: &str = "/state/crash/child.demo.minidump.nmd";
    let build_id = deterministic_build_id_bytes(DUMP_NAME);
    let dump_value = build_minidump_value(DUMP_NAME, &build_id);
    let put_req = build_statefs_put_request(DUMP_PATH.as_bytes(), &dump_value);

    let mut data = Vec::new();
    let msg_off = 0usize;
    data.extend_from_slice(MSG);
    while (data.len() & 0x3) != 0 {
        data.push(0);
    }
    let put_hdr_off = data.len();
    data.extend_from_slice(&build_msg_header(put_req.len() as u32));
    let put_req_off = data.len();
    data.extend_from_slice(&put_req);

    let mut ins = Vec::<u32>::new();
    let ins_count = Cell::new(0usize);
    let mut emit = |op: u32| {
        ins.push(op);
        ins_count.set(ins_count.get() + 1);
    };

    emit(encode_auipc(8, 0)); // s0 = code pc
    let patch_data_base_idx = ins_count.get();
    emit(0); // addi s0, s0, data_off
    let patch_msg_ptr_idx = ins_count.get();
    emit(0); // addi s4, s0, msg_off

    let loop_idx = ins_count.get();
    emit(encode_lbu(10, 20, 0)); // a0 = *s4
    let beq_done_print_idx = ins_count.get();
    emit(0); // beq a0, x0, done_print
    emit(encode_addi(17, 0, SYSCALL_DEBUG_PUTC));
    emit(0x00000073); // ecall
    emit(encode_addi(20, 20, 1)); // s4++
    let jal_loop_idx = ins_count.get();
    emit(0); // jal x0, loop
    let done_print_idx = ins_count.get();

    emit(encode_addi(2, 2, -STACK_SCRATCH_SIZE)); // sp -= scratch

    // Give execd a bounded window to transfer statefs slots into 7/8.
    emit(encode_addi(19, 0, 64)); // s3 retries
    let yield_loop_idx = ins_count.get();
    emit(encode_addi(17, 0, SYSCALL_YIELD));
    emit(0x00000073); // ecall
    emit(encode_addi(19, 19, -1));
    let beq_yield_done_idx = ins_count.get();
    emit(0); // beq s3, x0, after_yield
    let jal_yield_loop_idx = ins_count.get();
    emit(0); // jal x0, yield_loop
    let after_yield_idx = ins_count.get();

    // statefs PUT via transferred slots 7/8
    emit(encode_addi(10, 0, STATEFS_SEND_SLOT));
    let put_send_hdr_ptr_idx = ins_count.get();
    emit(0); // a1 = &put hdr
    let put_send_req_ptr_idx = ins_count.get();
    emit(0); // a2 = &put req
    emit(encode_addi(13, 0, put_req.len() as i32));
    emit(encode_addi(14, 0, 0));
    emit(encode_addi(15, 0, 0));
    emit(encode_addi(17, 0, SYSCALL_IPC_SEND_V1));
    emit(0x00000073); // ecall
    let blt_put_send_fail_idx = ins_count.get();
    emit(0); // blt a0, x0, fail

    emit(encode_addi(10, 0, STATEFS_RECV_SLOT));
    emit(encode_addi(11, 2, HDR_RSP_OFF));
    emit(encode_addi(12, 2, STATEFS_RSP_OFF));
    emit(encode_addi(13, 0, RSP_MAX));
    emit(encode_addi(14, 0, 0));
    emit(encode_addi(15, 0, 0));
    emit(encode_addi(17, 0, SYSCALL_IPC_RECV_V1));
    emit(0x00000073); // ecall
    let blt_put_recv_fail_idx = ins_count.get();
    emit(0); // blt a0, x0, fail
    emit(encode_lbu(6, 2, STATEFS_RSP_OFF));
    emit(encode_addi(7, 0, b'S' as i32));
    let bne_put_magic0_fail_idx = ins_count.get();
    emit(0);
    emit(encode_lbu(6, 2, STATEFS_RSP_OFF + 1));
    emit(encode_addi(7, 0, b'F' as i32));
    let bne_put_magic1_fail_idx = ins_count.get();
    emit(0);
    emit(encode_lbu(6, 2, STATEFS_RSP_OFF + 2));
    emit(encode_addi(7, 0, 1));
    let bne_put_version_fail_idx = ins_count.get();
    emit(0);
    emit(encode_lbu(6, 2, STATEFS_RSP_OFF + 3));
    emit(encode_addi(7, 0, 0x81));
    let bne_put_op_fail_idx = ins_count.get();
    emit(0);
    emit(encode_lbu(6, 2, STATEFS_RSP_OFF + 4));
    emit(encode_addi(7, 0, 0));
    let bne_put_status_fail_idx = ins_count.get();
    emit(0);

    emit(encode_addi(10, 0, 42)); // success exit
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0

    let fail_put_send_idx = ins_count.get();
    emit(encode_addi(10, 0, 33));
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0

    let fail_put_recv_idx = ins_count.get();
    emit(encode_addi(10, 0, 34));
    emit(encode_addi(17, 0, SYSCALL_EXIT));
    emit(0x00000073); // ecall
    emit(0x0000006f); // jal x0, 0

    let code_size = ins_count.get() * 4;
    assert!(code_size < 2048, "minidump payload code too large");

    ins[patch_data_base_idx] = encode_addi(8, 8, code_size as i32);
    ins[patch_msg_ptr_idx] = encode_addi(20, 8, msg_off as i32);

    let beq_done_off = (done_print_idx as i32 - beq_done_print_idx as i32) * 4;
    ins[beq_done_print_idx] = encode_beq(10, 0, beq_done_off);
    let jal_loop_off = (loop_idx as i32 - jal_loop_idx as i32) * 4;
    ins[jal_loop_idx] = encode_jal(0, jal_loop_off);
    let beq_yield_done_off = (after_yield_idx as i32 - beq_yield_done_idx as i32) * 4;
    ins[beq_yield_done_idx] = encode_beq(19, 0, beq_yield_done_off);
    let jal_yield_loop_off = (yield_loop_idx as i32 - jal_yield_loop_idx as i32) * 4;
    ins[jal_yield_loop_idx] = encode_jal(0, jal_yield_loop_off);

    ins[put_send_hdr_ptr_idx] = encode_addi(11, 8, put_hdr_off as i32);
    ins[put_send_req_ptr_idx] = encode_addi(12, 8, put_req_off as i32);

    let patch_fail_branch = |ins: &mut [u32], idx: usize, target: usize| {
        let off = (target as i32 - idx as i32) * 4;
        ins[idx] = encode_blt(10, 0, off);
    };
    patch_fail_branch(&mut ins, blt_put_send_fail_idx, fail_put_send_idx);
    patch_fail_branch(&mut ins, blt_put_recv_fail_idx, fail_put_recv_idx);
    let patch_bne_fail = |ins: &mut [u32], idx: usize, target: usize| {
        let off = (target as i32 - idx as i32) * 4;
        ins[idx] = encode_bne(6, 7, off);
    };
    patch_bne_fail(&mut ins, bne_put_magic0_fail_idx, fail_put_recv_idx);
    patch_bne_fail(&mut ins, bne_put_magic1_fail_idx, fail_put_recv_idx);
    patch_bne_fail(&mut ins, bne_put_version_fail_idx, fail_put_recv_idx);
    patch_bne_fail(&mut ins, bne_put_op_fail_idx, fail_put_recv_idx);
    patch_bne_fail(&mut ins, bne_put_status_fail_idx, fail_put_recv_idx);

    let mut text = Vec::with_capacity(code_size + data.len());
    for op in ins {
        text.extend_from_slice(&op.to_le_bytes());
    }
    text.extend_from_slice(&data);
    text
}

/// `nexus_abi::MsgHeader`: src u32 | dst u32 | ty u16 | flags u16 | len u32.
///
/// TASK-0054C P2-f: the PUT moves a reply capability, so statefsd answers on the payload's
/// PRIVATE endpoint instead of its own shared response queue. The generated child runs NO new
/// instruction for it — `src` is the granted slot number and `flags` is `CAP_MOVE`, both
/// constants baked into the image here. CAP_MOVE consumes the slot, which is exactly right for
/// a payload that sends once and exits.
fn build_msg_header(len: u32) -> [u8; 16] {
    const CAP_MOVE: u16 = 1 << 0;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&(MINIDUMP_REPLY_SEND_SLOT as u32).to_le_bytes());
    out[10..12].copy_from_slice(&CAP_MOVE.to_le_bytes());
    out[12..16].copy_from_slice(&len.to_le_bytes());
    out
}

fn deterministic_build_id_bytes(name: &[u8]) -> Vec<u8> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in name {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    let mut out = Vec::with_capacity(17);
    out.push(b'b');
    for shift in (0..16).rev() {
        let nibble = ((h >> (shift * 4)) & 0xf) as u8;
        out.push(if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) });
    }
    out
}

fn build_minidump_value(name: &[u8], build_id: &[u8]) -> Vec<u8> {
    let header_len = 32usize;
    let total_len = header_len + build_id.len() + name.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"NMD1");
    out.push(1); // version
    out.push(build_id.len() as u8);
    out.push(name.len() as u8);
    out.push(0); // pc_count
    out.extend_from_slice(&0u16.to_le_bytes()); // stack_len
    out.extend_from_slice(&0u16.to_le_bytes()); // code_len
    out.extend_from_slice(&0u32.to_le_bytes()); // pid (v1 demo payload keeps fixed pid=0)
    out.extend_from_slice(&42i32.to_le_bytes()); // exit code
    out.extend_from_slice(&0u64.to_le_bytes()); // timestamp
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&(total_len as u16).to_le_bytes());
    out.extend_from_slice(build_id);
    out.extend_from_slice(name);
    out
}

fn build_statefs_put_request(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + key.len() + value.len());
    out.push(b'S');
    out.push(b'F');
    out.push(1); // protocol version
    out.push(1); // OP_PUT
    out.extend_from_slice(&(key.len() as u16).to_le_bytes());
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(key);
    out.extend_from_slice(value);
    out
}
