// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the worker's loop (RFC-0122 §5). Wait on the fence for the next sequence number;
//! read the job's record from the control object; map the job's object and its input;
//! compute, asking between two chunks whether the job was cancelled; write the header;
//! unmap and close both objects; say `DONE(seq)` on the done endpoint. The slots a job is
//! granted into are empty again before the answer leaves — the broker grants the next job
//! into them. A record out of sequence means the broker and this process disagree: it ends.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched isolation ok`, `SELFTEST: picture decode ok`

use nexus_abi::{ipc_send_v1, MsgHeader};
use nexus_service_topology::slots::pinched_worker as slots;
use picture_decode::Bands;
use pinched::protocol::{
    encode_worker_done, Header, WorkerJob, HDR_CANCEL_OFFSET, JOB_PICTURE_DECODE,
    JOB_PICTURE_PROBE, JOB_WORKER_PROBE, PIXELS_OFFSET, STATUS_BAD_KIND, STATUS_IO,
};

use crate::map::Mapping;

/// A decode's row bands on every thread of this process's pool.
struct Pool;

type Band<'a> = &'a (dyn Fn(usize, &mut [u8]) + Sync);

fn paint(band: &Band<'_>, first_row: usize, rows: &mut [u8]) {
    band(first_row, rows);
}

impl Bands for Pool {
    fn run(&self, rows: &mut [u8], stride: usize, band_rows: usize, band: Band<'_>) {
        // It cannot fail: a pool that does not take the job leaves this thread painting every
        // band. (A pool thread that overflows its stack faults on its guard page: the kernel
        // ends this process, and the broker hears its death.)
        let _painters = nexus_workpool::paint_bands(rows, stride, band_rows.max(1), &band, paint);
    }
}

/// Whether the job's cancel word is set (the broker writes it on its client's `CANCEL`).
fn cancelled() -> bool {
    let mut word = [0u8; 4];
    nexus_abi::vmo_read(slots::JOB, HDR_CANCEL_OFFSET, &mut word).is_ok() && word != [0; 4]
}

/// Runs one job to its header.
fn compute(job: &WorkerJob) -> Header {
    match job.kind {
        JOB_PICTURE_PROBE => {
            let Some(source) = Mapping::of(slots::SOURCE, false) else {
                return Header::of(STATUS_IO);
            };
            let Some(file) = source.bytes().get(..job.source_len as usize) else {
                return Header::of(STATUS_IO);
            };
            crate::jobs::probe(file)
        }
        JOB_PICTURE_DECODE => {
            let (Some(source), Some(mut object)) =
                (Mapping::of(slots::SOURCE, false), Mapping::of(slots::JOB, true))
            else {
                return Header::of(STATUS_IO);
            };
            let Some(file) = source.bytes().get(..job.source_len as usize) else {
                return Header::of(STATUS_IO);
            };
            let Some(pixels) = object.bytes_mut().get_mut(PIXELS_OFFSET..) else {
                return Header::of(STATUS_IO);
            };
            crate::jobs::decode(file, job.params(), pixels, &cancelled, &Pool)
        }
        JOB_WORKER_PROBE => crate::probe::run(job.params(), &cancelled),
        _ => Header::of(STATUS_BAD_KIND),
    }
}

/// The worker's life: one job after the other until the broker ends it.
pub fn run() -> Result<(), &'static str> {
    // The pool for row bands: as many threads as CPUs this process may run on. Without it
    // a decode runs on this thread alone — the same bytes.
    let _ = nexus_workpool::init();
    // What the kernel gives every process at birth — its parent's bootstrap endpoint, the
    // right to make processes and threads — is given up before the first byte of input is
    // read: from here on this process can make nothing and reach nobody but the done endpoint.
    let _ = nexus_abi::cap_close(nexus_abi::BOOTSTRAP_CAP_SLOT);
    // The control object is a read-only alias (the kernel's copy calls serve the writable kind
    // only): mapped once, read once per job after the fence that announces its record.
    let control = Mapping::of(slots::CONTROL, false).ok_or("control object")?;
    let mut seq: u32 = 1;
    let mut record = [0u8; WorkerJob::LEN];
    loop {
        nexus_abi::fence_wait(slots::WAKE_FENCE, u64::from(seq), 0).map_err(|_| "wake fence")?;
        record.copy_from_slice(control.bytes().get(..WorkerJob::LEN).ok_or("control object")?);
        let job = WorkerJob::decode(&record).filter(|job| job.seq == seq).ok_or("job record")?;
        let started = nexus_abi::nsec().unwrap_or(0);
        // Mappings end inside `compute`: nothing of the job is mapped when its objects close.
        let header = compute(&job);
        let run_us = nexus_abi::nsec().unwrap_or(started).saturating_sub(started) / 1000;
        nexus_abi::vmo_write(slots::JOB, 0, &header.encode()).map_err(|_| "job header")?;
        let _ = nexus_abi::cap_close(slots::JOB);
        let _ = nexus_abi::cap_close(slots::SOURCE);
        let done = encode_worker_done(
            seq,
            header.status,
            header.a,
            header.b,
            u32::try_from(run_us).unwrap_or(u32::MAX),
        );
        let hdr = MsgHeader::new(0, 0, 0, 0, done.len() as u32);
        ipc_send_v1(slots::DONE_SEND, &hdr, &done, 0, 0).map_err(|_| "done endpoint")?;
        seq = seq.wrapping_add(1);
    }
}
