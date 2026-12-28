// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none", feature = "os-lite"))]

//! CONTEXT: blkd — THE single block owner (ADR-0044 end state, TASK-0315;
//! ADR-0067/TASK-0246: one owner on every platform, its backend chosen by
//! the device init grants — today the virtio-blk one): opens the ONE GPT
//! disk, parses the table once (RO, CRC-validated by `storage::gpt`), and
//! serves partition-scoped blockproto requests over IPC. Access is
//! deny-by-default on the KERNEL-ATTRIBUTED sender id (`blkd::gate`):
//! statefsd → `state` (rw), the nxfs owner (vfsd) → `data` (rw); everyone
//! else is `STATUS_DENIED` — the cross-partition deny is a gated selftest.
//! Completion waits BLOCK on the device interrupt through a dedicated notify
//! endpoint init pins into the declared IRQ slot (`blk: irq completion on`)
//! instead of yield-polling. The service makes no outbound calls, so it
//! holds no reply inbox (TASK-0324 P4f-1b removed the unused one init used
//! to provision).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/gate.rs` + blockproto codec host tests + QEMU ladder
//!   (`blkd: gpt ok`, statefs/nxfs persistence over IPC, keep-blk
//!   double boot, cross-partition deny).
//! ADR: docs/adr/0044-single-blk-device-gpt-partitions-block-layer.md,
//!   docs/adr/0067-one-block-owner-backend-selected-by-fdt.md

extern crate alloc;

use blkd::gate::Gates;
use blkd::meter::{Meter, Op};
use blkd::parts::{self, Window as PartWindow};
use nexus_ipc::{Server as _, Wait};
use storage::blockproto::{self, BlockRequest, MAX_BLOCKS_PER_REQ, SECTOR_SIZE};
use storage::gpt;
use storage::BlockDevice;

use crate::disk_os::Disk;

fn emit(msg: &str) {
    let _ = nexus_abi::debug_println(msg);
}

struct Served {
    dev: Disk,
    parts: [Option<PartWindow>; blockproto::PART_COUNT as usize],
    /// The boot trace's partition (RFC-0107), by the layout's name and type — no selector names
    /// it: only this service's trace keeper writes it.
    trace: Option<gpt::Partition>,
    /// TASK-0321 P4b: one armed VMO per sender `(sid, slot)` — bounded
    /// table; a re-arm replaces (closes) the previous one.
    armed: [Option<(u64, u32)>; ARMED_MAX],
    /// One device run's bounce buffer (heap once, reused by every run).
    run: alloc::vec::Vec<u8>,
    /// What the disk took for each request (TASK-0318 P1).
    meter: Meter,
}

/// One request's time at the disk, counted when the disk answered it; the class's line when it is
/// due. A failed request has no speed.
fn timed<T, E>(
    meter: &mut Meter,
    op: Op,
    first: u64,
    bytes: usize,
    request: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let begin = nexus_abi::nsec().ok();
    let answer = request()?;
    let took = nexus_abi::nsec().ok().zip(begin).map(|(end, begin)| end.saturating_sub(begin));
    let figures = took.and_then(|ns| meter.count(op, first, bytes, SECTOR_SIZE, ns));
    if let Some(figures) = figures {
        emit(&alloc::format!("{figures}"));
    }
    Ok(answer)
}

const ARMED_MAX: usize = 4;
/// READ_VMO bounce buffer: the device driver splits it into MAX_RUN_BYTES
/// runs; 64 KiB keeps the vmo_write syscall count ≈ 112 for windowd.
const RUN_BUF: usize = 64 * 1024;

impl Served {
    fn armed_slot(&self, sender: u64) -> Option<u32> {
        self.armed.iter().flatten().find(|(sid, _)| *sid == sender).map(|(_, slot)| *slot)
    }

    /// Arms `slot` for `sender` (replacing an earlier one); `false` if the
    /// table is full — the cap is closed either way on failure.
    fn arm(&mut self, sender: u64, slot: u32) -> bool {
        if let Some(entry) = self.armed.iter_mut().flatten().find(|(sid, _)| *sid == sender) {
            let _ = nexus_abi::cap_close(entry.1);
            entry.1 = slot;
            return true;
        }
        if let Some(free) = self.armed.iter_mut().find(|e| e.is_none()) {
            *free = Some((sender, slot));
            return true;
        }
        let _ = nexus_abi::cap_close(slot);
        false
    }

    fn release(&mut self, sender: u64) -> bool {
        for entry in self.armed.iter_mut() {
            if let Some((sid, slot)) = *entry {
                if sid == sender {
                    let _ = nexus_abi::cap_close(slot);
                    *entry = None;
                    return true;
                }
            }
        }
        false
    }

    /// Streams `[byte_off, byte_off+len)` of `window` into the armed VMO at
    /// `vmo_off` in MAX_RUN_BYTES device runs (sector-aligned reads into
    /// the bounce buffer, byte-exact copies out).
    fn read_into_vmo(
        &mut self,
        window: PartWindow,
        vmo: u32,
        byte_off: u64,
        len: u64,
        vmo_off: u64,
    ) -> u8 {
        let part_bytes = window.sectors.saturating_mul(SECTOR_SIZE as u64);
        let Some(end) = byte_off.checked_add(len) else { return blockproto::STATUS_OUT_OF_RANGE };
        if end > part_bytes {
            return blockproto::STATUS_OUT_OF_RANGE;
        }
        let run_cap = self.run.len();
        let mut done: u64 = 0;
        while done < len {
            let abs = byte_off + done;
            let lba = window.first_lba + abs / SECTOR_SIZE as u64;
            let skew = (abs % SECTOR_SIZE as u64) as usize;
            let want = core::cmp::min((len - done) as usize, run_cap - skew);
            let sectors = (skew + want).div_ceil(SECTOR_SIZE);
            let read_len = sectors * SECTOR_SIZE;
            let (dev, run) = (&self.dev, &mut self.run[..read_len]);
            if timed(&mut self.meter, Op::Read, lba, read_len, || dev.read_blocks(lba, run))
                .is_err()
            {
                return blockproto::STATUS_IO;
            }
            let Ok(dst) = usize::try_from(vmo_off + done) else {
                return blockproto::STATUS_OUT_OF_RANGE;
            };
            if nexus_abi::vmo_write(vmo, dst, &self.run[skew..skew + want]).is_err() {
                return blockproto::STATUS_OUT_OF_RANGE;
            }
            done += want as u64;
        }
        blockproto::STATUS_OK
    }
}

impl Served {
    fn window(&self, part: u8) -> Option<PartWindow> {
        self.parts.get(part as usize).copied().flatten()
    }
}

/// Opens the disk init granted (`disk_os`: the backend its kind needs — init granted it before
/// this task ran, so nothing waits), parses the GPT and maps the RFC-0089 selectors.
fn attach() -> Option<Served> {
    let dev = crate::disk_os::open()?;

    let table = match gpt::parse_gpt(&dev) {
        Ok(table) => table,
        Err(_) => {
            emit("blkd: gpt parse FAIL");
            return None;
        }
    };
    // RFC-0089 §2: the selectors by layout name AND type; the boot-ROM head has none.
    let parts = parts::windows(&table);
    emit_gpt_ok(parts.iter().flatten().count());
    let trace = storage::trace::partition(&table);
    Some(Served {
        dev,
        parts,
        trace,
        armed: [None; ARMED_MAX],
        run: alloc::vec![0u8; RUN_BUF],
        meter: Meter::new(),
    })
}

/// `blkd: gpt ok (parts=N)` — bounded formatting (N ≤ 9).
fn emit_gpt_ok(count: usize) {
    let mut line = *b"blkd: gpt ok (parts=0)";
    let idx = line.len() - 2;
    line[idx] = b'0' + (count.min(9) as u8);
    if let Ok(msg) = core::str::from_utf8(&line) {
        emit(msg);
    }
}

/// Serves one decoded request into `out` (no allocation per request, only for
/// the meter's rare line; per-request `Vec`s killed this service in bring-up).
/// Returns the reply length.
fn serve(served: &mut Served, gates: &Gates, sender: u64, frame: &[u8], out: &mut [u8]) -> usize {
    let Some((nonce, req)) = blockproto::decode_request(frame) else {
        // No decodable op/nonce: answer with op 0 so the caller's decode
        // fails closed instead of hanging until its deadline.
        return blockproto::write_rsp_header(out, 0, 0, blockproto::STATUS_MALFORMED);
    };
    let (op, part) = match &req {
        BlockRequest::Info { part } => (blockproto::OP_INFO, *part),
        BlockRequest::Read { part, .. } => (blockproto::OP_READ, *part),
        BlockRequest::Write { part, .. } => (blockproto::OP_WRITE, *part),
        BlockRequest::Sync { part } => (blockproto::OP_SYNC, *part),
        BlockRequest::ArmVmo { part } => (blockproto::OP_ARM_VMO, *part),
        BlockRequest::ReadVmo { part, .. } => (blockproto::OP_READ_VMO, *part),
        BlockRequest::ReleaseVmo { part } => (blockproto::OP_RELEASE_VMO, *part),
    };
    let Some(window) = served.window(part) else {
        return blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_UNKNOWN_PART);
    };
    if !gates.allowed(sender, part, op) {
        emit("blkd: denied (partition gate)");
        return blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_DENIED);
    }
    match req {
        BlockRequest::Info { .. } => {
            blockproto::encode_info_reply_into(out, nonce, SECTOR_SIZE as u32, window.sectors)
        }
        BlockRequest::Read { lba, count, .. } => {
            if lba >= window.sectors || count as u64 > window.sectors - lba {
                return blockproto::write_rsp_header(
                    out,
                    op,
                    nonce,
                    blockproto::STATUS_OUT_OF_RANGE,
                );
            }
            let len = count as usize * SECTOR_SIZE;
            let base = blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_OK);
            let first = window.first_lba + lba;
            let (dev, into) = (&served.dev, &mut out[base..base + len]);
            match timed(&mut served.meter, Op::Read, first, len, || dev.read_blocks(first, into)) {
                Ok(()) => base + len,
                Err(_) => blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_IO),
            }
        }
        BlockRequest::Write { lba, data, .. } => {
            let sectors = (data.len() / SECTOR_SIZE) as u64;
            if lba >= window.sectors || sectors > window.sectors - lba {
                return blockproto::write_rsp_header(
                    out,
                    op,
                    nonce,
                    blockproto::STATUS_OUT_OF_RANGE,
                );
            }
            let first = window.first_lba + lba;
            let dev = &mut served.dev;
            let write = || dev.write_blocks(first, data);
            match timed(&mut served.meter, Op::Write, first, data.len(), write) {
                Ok(()) => blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_OK),
                Err(_) => blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_IO),
            }
        }
        BlockRequest::Sync { .. } => {
            let dev = &mut served.dev;
            match timed(&mut served.meter, Op::Sync, 0, 0, || dev.sync()) {
                Ok(()) => blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_OK),
                Err(_) => blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_IO),
            }
        }
        // ARM_VMO never reaches `serve` (its moved cap is the VMO, handled
        // in the loop); answering it here would mean the cap was missing.
        BlockRequest::ArmVmo { .. } => {
            blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_MALFORMED)
        }
        BlockRequest::ReadVmo { byte_off, len, vmo_off, .. } => {
            let Some(vmo) = served.armed_slot(sender) else {
                return blockproto::write_rsp_header(out, op, nonce, blockproto::STATUS_NO_VMO);
            };
            let status = served.read_into_vmo(window, vmo, byte_off, len, vmo_off);
            blockproto::write_rsp_header(out, op, nonce, status)
        }
        BlockRequest::ReleaseVmo { .. } => {
            let status = if served.release(sender) {
                blockproto::STATUS_OK
            } else {
                blockproto::STATUS_NO_VMO
            };
            blockproto::write_rsp_header(out, op, nonce, status)
        }
    }
}

/// TASK-0321 P4b: the ARM_VMO leg — the message's moved cap IS the VMO
/// (no reply frame). Gate first; a denied or unattached arm closes the cap.
fn arm_vmo(
    served: Option<&mut Served>,
    gates: &Gates,
    sender: u64,
    part: u8,
    reply: Option<nexus_ipc::ReplyCap>,
) {
    let Some(cap) = reply else { return };
    let slot = cap.slot();
    core::mem::forget(cap);
    let Some(served) = served else {
        let _ = nexus_abi::cap_close(slot);
        return;
    };
    if served.window(part).is_none() || !gates.allowed(sender, part, blockproto::OP_ARM_VMO) {
        emit("blkd: denied (partition gate)");
        let _ = nexus_abi::cap_close(slot);
        return;
    }
    if !served.arm(sender, slot) {
        emit("blkd: arm table full");
    }
}

pub fn os_entry() -> Result<(), nexus_abi::AbiError> {
    nexus_abi::service_verdict_arm();

    // Server endpoint: the declared pair, pinned before this task runs (no route ask, P7-b).
    let Some(server) = crate::route_os::declared_server() else {
        emit("blkd: server endpoint FAIL");
        return Err(nexus_abi::AbiError::Unsupported);
    };

    let mut served = attach();
    if served.is_none() {
        // Honest degrade: stay up and answer IO errors — a parked stub
        // would wedge every storage client behind their own deadlines.
        emit("blkd: serving without device (degraded)");
    }

    // IRQ completion (TASK-0314 machinery + TASK-0315 provisioning): init pins a DEDICATED
    // notify endpoint into the declared named slot during spawn-time distribution — no route
    // round-trip, no shared traffic (TASK-0324 P4f-1b moved it off the clients' reply slot).
    if let Some(s) = served.as_mut() {
        if s.dev.bind_irq() {
            emit("blkd: irq endpoint bound");
        }
    }

    let _ = nexus_service_entry::ready("blkd: ready");
    nexus_abi::service_verdict_flush("blkd");

    let gates = Gates::system();

    let mut breaker = nexus_ipc::resilience::CircuitBreaker::new(64, 3);
    let mut inbuf = [0u8; blockproto::HDR_LEN + 10 + MAX_BLOCKS_PER_REQ as usize * SECTOR_SIZE];
    let mut outbuf = [0u8; blockproto::HDR_LEN + 1 + MAX_BLOCKS_PER_REQ as usize * SECTOR_SIZE];
    // RFC-0107 Phase 2: this boot's console text, kept in the boot trace's OS region.
    let mut keeper =
        served.as_ref().and_then(|s| crate::trace_os::Keeper::open(&s.dev, s.trace.as_ref()));
    // RFC-0093 §7: ONE waitset over the server endpoint and the trace's pacing timer — a wake
    // drains the server in a bounded batch, then lets the keeper look at the ring. Without a
    // keeper, one blocking receive per request, as before.
    let waitset = keeper.as_ref().and_then(|k| {
        let members = [nexus_service_topology::slots::blkd::SERVER.recv, k.wake_slot()];
        nexus_ipc::timer::Waitset::over(&members).ok()
    });
    if keeper.is_some() && waitset.is_none() {
        emit("blkd: trace os none (no-waitset)");
        keeper = None;
    }
    const SERVER_BATCH: usize = 32;
    loop {
        let wait = if waitset.is_some() { Wait::NonBlocking } else { Wait::Blocking };
        for _ in 0..SERVER_BATCH {
            match server.recv_request_with_meta_into(wait, &mut inbuf) {
                Ok((n, sender, reply)) => {
                    breaker.on_success();
                    if let Some((_, BlockRequest::ArmVmo { part })) =
                        blockproto::decode_request(&inbuf[..n])
                    {
                        arm_vmo(served.as_mut(), &gates, sender, part, reply);
                        continue;
                    }
                    let rn = match served.as_mut() {
                        Some(s) => serve(s, &gates, sender, &inbuf[..n], &mut outbuf),
                        None => {
                            // Device never attached: every op is an IO error
                            // (correlated when decodable).
                            match blockproto::decode_request(&inbuf[..n]) {
                                Some((nonce, req)) => {
                                    let op = match req {
                                        BlockRequest::Info { .. } => blockproto::OP_INFO,
                                        BlockRequest::Read { .. } => blockproto::OP_READ,
                                        BlockRequest::Write { .. } => blockproto::OP_WRITE,
                                        BlockRequest::Sync { .. } => blockproto::OP_SYNC,
                                        BlockRequest::ArmVmo { .. } => blockproto::OP_ARM_VMO,
                                        BlockRequest::ReadVmo { .. } => blockproto::OP_READ_VMO,
                                        BlockRequest::ReleaseVmo { .. } => {
                                            blockproto::OP_RELEASE_VMO
                                        }
                                    };
                                    blockproto::write_rsp_header(
                                        &mut outbuf,
                                        op,
                                        nonce,
                                        blockproto::STATUS_IO,
                                    )
                                }
                                None => blockproto::write_rsp_header(
                                    &mut outbuf,
                                    0,
                                    0,
                                    blockproto::STATUS_MALFORMED,
                                ),
                            }
                        }
                    };
                    let rsp = &outbuf[..rn];
                    if let Some(reply) = reply {
                        if reply.reply_and_close(rsp).is_err() {
                            emit("blkd: reply send fail");
                        }
                    } else if server.send(rsp, Wait::NonBlocking).is_err() {
                        emit("blkd: rsp send fail (dropping)");
                    }
                    if waitset.is_none() {
                        break;
                    }
                }
                // The endpoint is drained (a waitset round) — or, blocking, cannot be.
                Err(nexus_ipc::IpcError::WouldBlock) => {
                    break;
                }
                Err(_) => {
                    let (should_log, verdict) = breaker.on_error();
                    if should_log {
                        emit("blkd: transient ipc error (continuing)");
                    }
                    // Never a yield or a clock here (the wait-not-poll gate): the round ends,
                    // and the waitset — or the next blocking receive — is the wait.
                    if matches!(verdict, nexus_ipc::resilience::BreakerVerdict::EndpointDefect) {
                        emit("blkd: endpoint defect (consecutive error limit)");
                        return Err(nexus_abi::AbiError::Unsupported);
                    }
                    break;
                }
            }
        }
        if let (Some(k), Some(s)) = (keeper.as_mut(), served.as_mut()) {
            k.tick(&mut s.dev);
        }
        // WAIT — no clock: a request or the trace's timer wakes this loop.
        if let Some(ws) = waitset.as_ref() {
            let _ = ws.wait();
        }
    }
}
