// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The compute broker's (`pinched`) declared slots and the whole capability table of
//! its worker processes (RFC-0122 §5, ADR-0074) — split out of `slots/mod.rs` by the
//! structure gate when the worker's table joined it. A worker's table is declared here and
//! nowhere else: the broker grants exactly these, and the worker's reach proof counts on it.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace — the numbers are the contract between init,
//! pinched and its worker image

use super::SlotPair;

/// pinched's own server endpoint.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The sealed worker image (`bootfs::HAND_OFFS`): every worker process is made from it.
pub const WORKER_IMAGE: u32 = 5;

/// The capability table of a broker's WORKER PROCESS — the whole of it. pinched grants the
/// first three before the worker's first run and the job's two objects for the length of one
/// job; nothing else is ever put into a worker's table, and the worker gives up what the
/// kernel gave it at birth before it reads its first input.
pub mod worker {
    /// The wake fence (WAIT): its value is the sequence number of the job to run.
    pub const WAKE_FENCE: u32 = 5;
    /// SEND to the broker's done endpoint — the one endpoint a worker reaches.
    pub const DONE_SEND: u32 = 6;
    /// The control object (a read-only alias): the record of the job to run.
    pub const CONTROL: u32 = 7;
    /// The job's memory object, for the length of one job. Granted while the worker runs, so
    /// it lives in the late-grant band, above what the worker allocates itself (its pool's
    /// fences and stacks).
    pub const JOB: u32 = crate::LATE_GRANT_BASE;
    /// The job's input object (a client's sealed source), for the length of one job.
    pub const SOURCE: u32 = crate::LATE_GRANT_BASE + 1;
    /// Every slot the broker ever grants, in grant order: the first three once, the last two
    /// per job.
    pub const ALL: [u32; 5] = [WAKE_FENCE, DONE_SEND, CONTROL, JOB, SOURCE];
}
