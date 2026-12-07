// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which job starts next and where it runs (RFC-0122 §3, §5). Classes are served
//! strictly in their order; within a class the clients take turns and each client's jobs run
//! in the order they came. A trusted job runs on the broker's own pool; an untrusted one in
//! the worker process of its client — made at the client's first such job, one job at a time,
//! frozen whenever it has none, ended with its client, at its job's deadline, when it answers
//! out of contract, or when it is the longest idle one and another client needs the place.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/contract.rs
//! ADR: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md

use super::{Broker, Job, Running, Worker, MAX_CLIENTS, MAX_WORKER_PROCESSES};
use crate::protocol::{self as pn, Header, Trust, WorkerJob};
use crate::sys::Sys;

impl Broker {
    /// Whether `job` can start now.
    fn startable(&self, job: &Job, trusted_too: bool) -> bool {
        if pn::trust_of(job.submit.kind) == Some(Trust::Trusted) {
            return trusted_too;
        }
        let idle = |w: &Option<Worker>| w.as_ref().is_some_and(|w| w.running.is_none());
        match self.clients[usize::from(job.client)].as_ref().and_then(|c| c.worker) {
            Some(worker) => idle(&self.workers[usize::from(worker)]),
            // A place is free, or an idle worker of another client gives its own up.
            None => self.workers.iter().any(|w| w.is_none() || idle(w)),
        }
    }

    /// The queue index of the job to start: the best class that has a startable job; in it
    /// the client whose turn is next; of that client the oldest.
    fn pick(&self, trusted_too: bool) -> Option<usize> {
        (0..pn::CLASSES as u8).find_map(|class| {
            let turn = |client: u8| {
                (usize::from(client) + MAX_CLIENTS
                    - usize::from(self.served[usize::from(class)])
                    - 1)
                    % MAX_CLIENTS
            };
            self.queue
                .iter()
                .enumerate()
                .filter(|(_, job)| job.submit.class == class && self.startable(job, trusted_too))
                // `min_by_key` keeps the first of equals: the oldest job of the client.
                .min_by_key(|(_, job)| turn(job.client))
                .map(|(at, _)| at)
        })
    }

    /// Starts every job that can start. At most one trusted job runs per call — it runs to
    /// its end on this thread, and requests wait behind it; `true` says more trusted work
    /// waits, so the caller reads its endpoints and calls again.
    pub fn dispatch<S: Sys>(&mut self, sys: &mut S) -> bool {
        let mut trusted_ran = false;
        while let Some(at) = self.pick(!trusted_ran) {
            let job = self.queue.remove(at);
            self.served[usize::from(job.submit.class)] = job.client;
            if pn::trust_of(job.submit.kind) == Some(Trust::Trusted) {
                let started = sys.now_ns();
                let header = sys.run_trusted(job.submit.kind, job.submit.params(), job.object);
                let run_us = super::micros(sys.now_ns().saturating_sub(started));
                self.answer(sys, job, header, Some(started), run_us, true);
                trusted_ran = true;
            } else {
                self.start(sys, job);
            }
        }
        self.rearm(sys);
        trusted_ran
            && self.queue.iter().any(|j| pn::trust_of(j.submit.kind) == Some(Trust::Trusted))
    }

    /// The table slot of the client's worker, made if it has none.
    fn worker_for<S: Sys>(&mut self, sys: &mut S, client: u8) -> Option<usize> {
        if let Some(worker) = self.clients[usize::from(client)].as_ref()?.worker {
            return Some(usize::from(worker));
        }
        let slot = match self.workers.iter().position(Option::is_none) {
            Some(free) => free,
            None => {
                let idle = (0..MAX_WORKER_PROCESSES)
                    .filter(|&w| self.workers[w].as_ref().is_some_and(|w| w.running.is_none()))
                    .min_by_key(|&w| self.workers[w].as_ref().map_or(0, |w| w.last_ns))?;
                self.end_worker(sys, idle, None);
                idle
            }
        };
        let made_ns = sys.now_ns();
        let ids = sys.spawn_worker(slot)?;
        self.workers[slot] =
            Some(Worker { client, ids, running: None, last_ns: made_ns, seq: 0, made_ns });
        self.clients[usize::from(client)].as_mut()?.worker = Some(slot as u8);
        Some(slot)
    }

    /// Hands an untrusted job to its client's worker.
    fn start<S: Sys>(&mut self, sys: &mut S, job: Job) {
        let number = pn::source_of(job.submit.kind, job.submit.params());
        let source = self.clients[usize::from(job.client)]
            .as_ref()
            .and_then(|c| c.sources.iter().flatten().find(|s| s.number == number).copied());
        if number != 0 && source.is_none() {
            // The job names input the client never registered (or dropped since).
            return self.answer(sys, job, Header::of(pn::STATUS_MALFORMED), None, 0, true);
        }
        let Some(slot) = self.worker_for(sys, job.client) else {
            return self.answer(sys, job, Header::of(pn::STATUS_UNAVAILABLE), None, 0, true);
        };
        let Some(worker) = self.workers[slot].as_mut() else { return };
        worker.seq = worker.seq.wrapping_add(1);
        let record = WorkerJob {
            seq: worker.seq,
            kind: job.submit.kind,
            source: number,
            source_len: source.map_or(0, |s| s.len),
            source_serial: source.map_or(0, |s| s.serial),
            params: job.submit.params,
            params_len: job.submit.params_len,
        };
        let started_ns = sys.now_ns();
        if sys.start_job(slot, &record, job.object, source.map(|s| s.object)) {
            worker.running = Some(Running { job, seq: record.seq, started_ns });
        } else {
            // Its table held something in a job's slot: the worker kept what it had to
            // release. The next job gets a new one.
            self.end_worker(sys, slot, None);
            self.lost(sys, job, pn::LOST_CONTRACT, Some(started_ns));
        }
    }

    fn lost<S: Sys>(&mut self, sys: &mut S, job: Job, cause: u32, started_ns: Option<u64>) {
        self.stats.lost();
        let header = Header { status: pn::STATUS_WORKER_LOST, a: cause, ..Header::default() };
        self.answer(sys, job, header, started_ns, 0, true);
    }

    /// Ends the worker of `slot`. With a `cause` the job it ran is answered
    /// `STATUS_WORKER_LOST`; without one (its client is gone) the job is dropped.
    pub(super) fn end_worker<S: Sys>(&mut self, sys: &mut S, slot: usize, cause: Option<u32>) {
        let Some(worker) = self.workers[slot].take() else { return };
        sys.kill(slot);
        if let Some(client) = self.clients[usize::from(worker.client)].as_mut() {
            client.worker = None;
        }
        match (worker.running, cause) {
            (Some(running), Some(cause)) => {
                self.lost(sys, running.job, cause, Some(running.started_ns));
            }
            (Some(running), None) => sys.close(running.job.object),
            (None, _) => {}
        }
    }

    /// A frame on the done endpoint, from the kernel id `sender`. Only the worker whose name
    /// carries that id can answer, and only the job it runs.
    pub fn worker_done<S: Sys>(&mut self, sys: &mut S, sender: u64, frame: &[u8]) {
        let slot =
            self.workers.iter().position(|w| w.as_ref().is_some_and(|w| w.ids.sid == sender));
        let answer = pn::decode_worker_done(frame);
        let (Some(slot), Some((seq, status, a, b, run_us))) = (slot, answer) else {
            self.stats.dropped += 1;
            return;
        };
        let Some(worker) = self.workers[slot].as_mut() else { return };
        let Some(running) = worker.running.filter(|r| r.seq == seq) else {
            self.stats.dropped += 1;
            return;
        };
        let in_contract = matches!(
            status,
            pn::STATUS_OK
                | pn::STATUS_MALFORMED
                | pn::STATUS_OVERSIZED
                | pn::STATUS_BAD_KIND
                | pn::STATUS_IO
                | pn::STATUS_BAD_INPUT
                | pn::STATUS_CANCELLED
        );
        if !in_contract || !sys.header_done(running.job.object) {
            return self.end_worker(sys, slot, Some(pn::LOST_CONTRACT));
        }
        worker.running = None;
        worker.last_ns = sys.now_ns();
        if seq == 1 {
            // What a worker's start costs its client: from the decision to make the process
            // to its first answer, less the job itself.
            let start_us = (worker.last_ns.saturating_sub(worker.made_ns) / 1000)
                .saturating_sub(u64::from(run_us));
            sys.line(format_args!("pinched: worker start (slot={slot} us={start_us})"));
        }
        sys.freeze(slot);
        if status == pn::STATUS_CANCELLED {
            self.stats.cancelled();
        }
        let header = Header { status, a, b, ..Header::default() };
        self.answer(sys, running.job, header, Some(running.started_ns), run_us, false);
    }

    /// A child process of the broker ended.
    pub fn child_exited<S: Sys>(&mut self, sys: &mut S, pid: u32) {
        // A worker the broker ended itself left its slot at once: its death names nobody.
        if let Some(slot) =
            self.workers.iter().position(|w| w.as_ref().is_some_and(|w| w.ids.pid == pid))
        {
            self.end_worker(sys, slot, Some(pn::LOST_EXITED));
        }
    }

    /// The deadline clock fired: a job past its deadline loses its worker.
    pub fn clock<S: Sys>(&mut self, sys: &mut S) {
        let now = sys.now_ns();
        for slot in 0..MAX_WORKER_PROCESSES {
            let late = self.workers[slot]
                .as_ref()
                .and_then(|w| w.running)
                .is_some_and(|r| now >= r.deadline());
            if late {
                self.end_worker(sys, slot, Some(pn::LOST_DEADLINE));
            }
        }
        self.rearm(sys);
    }

    /// Tells the system when the earliest running job's deadline is.
    pub(super) fn rearm<S: Sys>(&mut self, sys: &mut S) {
        let next =
            self.workers.iter().flatten().filter_map(|w| w.running.map(|r| r.deadline())).min();
        sys.arm_deadline(next);
    }

    /// Ends every worker without a job (the memory authority asked): each is made again at
    /// its client's next job.
    pub fn release_idle_workers<S: Sys>(&mut self, sys: &mut S) -> usize {
        let mut released = 0;
        for slot in 0..MAX_WORKER_PROCESSES {
            if self.workers[slot].as_ref().is_some_and(|w| w.running.is_none()) {
                self.end_worker(sys, slot, None);
                released += 1;
            }
        }
        released
    }
}
