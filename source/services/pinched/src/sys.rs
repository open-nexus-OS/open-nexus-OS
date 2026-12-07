// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the broker's core asks of the system (RFC-0122) — every effect it has, as one
//! trait. The core decides (who waits, who runs, who is answered what); the system side holds
//! the capabilities and makes the calls. On the OS it is `os_lite::System`; on the host it is
//! the recorder of `tests/contract.rs`, which is how the queue's order, its bounds, a
//! cancel's reach and a worker's grant list are proven without a kernel.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/contract.rs
//! ADR: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md

use crate::protocol::{Event, Header, WorkerJob};

/// What became of an event sent to a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Delivered,
    /// The client's queue is full: the event stays owed.
    Full,
    /// Nobody can receive on the endpoint any more: the client is gone.
    Dead,
}

/// A worker process as the core knows it: its process id (a death names it) and the
/// kernel's id of the name the broker gave it (its answers carry it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerIds {
    pub pid: u32,
    pub sid: u64,
}

/// The system under the broker. Capabilities are opaque numbers to the core: it stores and
/// hands them back, it never interprets one.
pub trait Sys {
    fn now_ns(&mut self) -> u64;
    /// Releases a capability the core was given (a job's object, a source, an event endpoint).
    fn close(&mut self, cap: u32);
    /// Writes a job's finished header into its object.
    fn write_header(&mut self, object: u32, header: &Header);
    /// Whether the object's header is finished (a worker's answer is checked against it).
    fn header_done(&mut self, object: u32) -> bool;
    /// Seals an input object: it has no writer for the rest of its life, so a worker reads
    /// bytes that cannot change under its parser. `false`: somebody maps it writably (or it
    /// is no plain object) — it is refused as a source.
    fn seal(&mut self, object: u32) -> bool;
    /// Sets the `cancel` word of a running job's object.
    fn set_cancel(&mut self, object: u32);
    fn send_event(&mut self, events: u32, event: &Event) -> Sent;
    /// Asks to be told ([`crate::dispatch::Broker::flush`]) when `events` has room again.
    fn arm_writable(&mut self, events: u32);
    /// Runs a trusted job on the broker's own pool, to its end.
    fn run_trusted(&mut self, kind: u8, params: &[u8], object: u32) -> Header;
    /// Whether worker processes can be made at all (the sealed image is there).
    fn has_worker_image(&mut self) -> bool;
    /// Makes the worker process of table slot `index`, granted its three standing
    /// capabilities and running. `None`: it could not be made.
    fn spawn_worker(&mut self, index: usize) -> Option<WorkerIds>;
    /// Thaws worker `index`, grants it the job's object and source, writes the record and
    /// wakes it. `false`: the worker's table refused a grant — it is out of contract.
    fn start_job(
        &mut self,
        index: usize,
        job: &WorkerJob,
        object: u32,
        source: Option<u32>,
    ) -> bool;
    /// Freezes an idle worker: it costs its pages and no time.
    fn freeze(&mut self, index: usize);
    /// Ends worker `index` and releases what the broker held for it.
    fn kill(&mut self, index: usize);
    /// The next moment [`crate::dispatch::Broker::clock`] must run (`None`: no job has a deadline).
    fn arm_deadline(&mut self, at_ns: Option<u64>);
    /// Bytes of the broker's heap in use (the steady-heap proof reads it through `STATS`).
    fn heap_bytes(&mut self) -> u32;
    /// One line on the console.
    fn line(&mut self, text: core::fmt::Arguments<'_>);
}
