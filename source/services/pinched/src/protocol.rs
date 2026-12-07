// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the compute broker's wire, version 2 (RFC-0122 §2) — what a client sends, what it
//! hears, and what a job's memory object carries. A client is the kernel's
//! `sender_service_id`; no frame carries an identity. A SESSION is one process's: two processes
//! of one app carry one identity, so every request names its session by the number its
//! process chose at `OPEN` (its process id serves). The number selects among the sender's
//! own sessions and authorizes nothing — a number of another identity's session finds none.
//! Requests are one-way: every answer is an
//! EVENT on the endpoint the client named at `OPEN`, sent after the job's header was written,
//! so a client reads the event and then the object — never the object in a loop. Pure
//! encoders and decoders: the broker, its worker, the runtime and the proof harness share
//! these and nothing else.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; tests/contract.rs
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

pub const MAGIC0: u8 = b'P';
pub const MAGIC1: u8 = b'N';
pub const VERSION: u8 = 2;

/// Opens a session of the client's under the number the frame names (never 0; the answer's
/// `job` repeats it); the moved capability is SEND to the endpoint its events arrive on. An
/// `OPEN` of a number that is open replaces that session (its jobs are dropped) — another
/// process of the same app opens beside it under its own number, never over it.
pub const OP_OPEN: u8 = 1;
/// Submits a job; the moved capability is the job's memory object.
pub const OP_SUBMIT: u8 = 2;
/// Cancels one of the client's own jobs.
pub const OP_CANCEL: u8 = 3;
/// Ends the session: queued jobs are dropped, sources released, the worker ended.
pub const OP_CLOSE: u8 = 4;
/// The proof harness asks the broker to exit non-zero (the supervised-restart proof);
/// anyone else is denied.
pub const OP_SELFTEST_CRASH: u8 = 5;
/// Registers an input object under the client's number; the moved capability is the object.
/// Jobs name it instead of carrying their input, so a file read once serves every decode.
pub const OP_SOURCE: u8 = 6;
/// Releases a source.
pub const OP_SOURCE_DROP: u8 = 7;
/// Asks for the broker's counters (event `a` = heap bytes in use, `b` = worker processes
/// alive, `job` = jobs answered since start).
pub const OP_STATS: u8 = 8;
/// Set on the op of an event.
pub const EVENT: u8 = 0x80;

pub const STATUS_OK: u32 = 0;
pub const STATUS_MALFORMED: u32 = 1;
pub const STATUS_OVERSIZED: u32 = 2;
pub const STATUS_BAD_KIND: u32 = 3;
pub const STATUS_IO: u32 = 4;
/// The job refused its input (a malformed picture); `a` carries the kind's reason.
pub const STATUS_BAD_INPUT: u32 = 5;
pub const STATUS_DENIED: u32 = 6;
/// The queue or the client's share of it is full; nothing was queued.
pub const STATUS_BUSY: u32 = 7;
pub const STATUS_CANCELLED: u32 = 8;
/// The worker process faulted, overran the job's deadline or answered out of contract; `a`
/// carries which ([`LOST_EXITED`], [`LOST_DEADLINE`], [`LOST_CONTRACT`]).
pub const STATUS_WORKER_LOST: u32 = 9;
/// The job asked for a backend that is named and not built (RFC-0122 §6).
pub const STATUS_BACKEND_UNBUILT: u32 = 10;
/// No worker can be made: the broker holds no worker image.
pub const STATUS_UNAVAILABLE: u32 = 11;

/// A job of this number is waiting or running already; this event ends neither.
pub const STATUS_DUPLICATE: u32 = 12;

pub const LOST_EXITED: u32 = 1;
pub const LOST_DEADLINE: u32 = 2;
pub const LOST_CONTRACT: u32 = 3;

/// What the screen shows now.
pub const CLASS_VISIBLE: u8 = 0;
/// What the next interaction shows.
pub const CLASS_NEAR: u8 = 1;
/// Thumbnails, bakes.
pub const CLASS_BACKGROUND: u8 = 2;
pub const CLASSES: usize = 3;

/// The proof transform over `total` u32 elements (`params`: `total:u32`).
pub const JOB_MAP_MIX_U32: u8 = 1;
/// An SVG rasterized in row bands (`params`: `w:u16, h:u16, svg_len:u32`). Input: the SVG's
/// bytes at [`DATA_OFFSET`]; output: `w*h` premultiplied BGRA pixels there, over the input.
pub const JOB_SVG_RASTER: u8 = 2;
/// The interaction-net tree sum (`params`: `depth:u32`). Output at [`DATA_OFFSET`]:
/// `[result:i64, interactions of the first chunk's worker:u32, of the others:u32]`.
pub const JOB_INET_TREE_SUM: u8 = 3;
/// A picture's headers (`params`: `source:u32`). Header: `a, b` = width, height; `c` =
/// [`picture_flags`].
pub const JOB_PICTURE_PROBE: u8 = 16;
/// A picture decoded to a size ([`PictureDecode`]). Output: premultiplied BGRA rows at
/// [`PIXELS_OFFSET`], `stride = 4 * a`. Header: `a, b` = the output's width and height; `c` =
/// the picture's own `width | height << 16`; `d` = the decoder's peak working set in KiB.
pub const JOB_PICTURE_DECODE: u8 = 17;
/// The worker's own proof (`params`: `what:u32`, [`WORKER_PROBE_REACH`] and the rest): the
/// proof harness alone may submit it.
pub const JOB_WORKER_PROBE: u8 = 31;

/// The probe sends on every slot of its table but the done endpoint's and counts what the
/// kernel let through (`a`), and what its table holds beyond the grant list (`b`).
pub const WORKER_PROBE_REACH: u32 = 1;
/// The probe exits non-zero in the middle of its job.
pub const WORKER_PROBE_DIE: u32 = 2;
/// The probe never answers (the deadline's proof).
pub const WORKER_PROBE_HANG: u32 = 3;
/// The probe runs chunks until its `cancel` word is set (the cancel's proof); `a` = chunks.
pub const WORKER_PROBE_CHUNKS: u32 = 4;
/// The probe writes a pattern derived from `params[4..8]` and answers the process id it runs
/// in (`a`) — two clients' probes answer two ids (the isolation's proof).
pub const WORKER_PROBE_WHO: u32 = 5;

/// The backend a submit asks for (RFC-0122 §6).
pub const BACKEND_LOCAL: u8 = 0;
pub const BACKEND_REMOTE: u8 = 1;

/// A request's fixed head: `[MAGIC0, MAGIC1, VERSION, op]` — the whole of the harness's
/// `SELFTEST_CRASH`, which concerns no session.
pub const HEAD_LEN: usize = 4;
/// Where a request's body begins: after the head and the session's number
/// (`[head, session:u32, …]`), for every request of a session.
pub const BODY_AT: usize = HEAD_LEN + 4;
/// The longest parameter block a submit carries.
pub const PARAMS_MAX: usize = 40;
/// `[head, session:u32, job:u32, class:u8, kind:u8, backend:u8, 0, params…]`.
pub const SUBMIT_MIN_LEN: usize = BODY_AT + 8;
pub const SUBMIT_MAX_LEN: usize = SUBMIT_MIN_LEN + PARAMS_MAX;
/// `[head | EVENT, job:u32, status:u32, a:u32, b:u32, queue_us:u32, run_us:u32]`.
pub const EVENT_LEN: usize = 28;

/// The job header at byte 0 of a job's memory object: eight u32
/// `[magic, status, a, b, c, d, progress, cancel]`. The client writes zeroes; whoever
/// answers writes the result first and this header last.
pub const HDR_LEN: usize = 32;
/// Where a job's data begins for the kinds that compute in place.
pub const DATA_OFFSET: usize = HDR_LEN;
/// Where a picture's pixels begin: the page after the header's.
pub const PIXELS_OFFSET: usize = 4096;
/// Byte offset of the header's `cancel` word.
pub const HDR_CANCEL_OFFSET: usize = 28;
pub const PENDING_MAGIC: u32 = 0;
/// "PNC2".
pub const DONE_MAGIC: u32 = 0x504E_4332;

/// The largest input object a source may be (a file's bytes).
pub const MAX_SOURCE_BYTES: usize = 64 << 20;

/// Whose input a kind computes on (RFC-0122 §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// The system's own input: runs on the broker's pool.
    Trusted,
    /// A file's, the network's or another app's bytes: runs in a worker process of the
    /// client's own.
    Untrusted,
}

/// The trust of `kind`; `None` for a kind that does not exist.
#[must_use]
pub const fn trust_of(kind: u8) -> Option<Trust> {
    match kind {
        JOB_MAP_MIX_U32 | JOB_SVG_RASTER | JOB_INET_TREE_SUM => Some(Trust::Trusted),
        JOB_PICTURE_PROBE | JOB_PICTURE_DECODE | JOB_WORKER_PROBE => Some(Trust::Untrusted),
        _ => None,
    }
}

/// A request's op, if `frame` is a version 2 frame.
#[must_use]
pub fn op_of(frame: &[u8]) -> Option<u8> {
    match frame {
        [MAGIC0, MAGIC1, VERSION, op, ..] => Some(*op),
        _ => None,
    }
}

fn head(op: u8) -> [u8; HEAD_LEN] {
    [MAGIC0, MAGIC1, VERSION, op]
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A request outside any session (the harness's `SELFTEST_CRASH`).
#[must_use]
pub fn encode_bare(op: u8) -> [u8; HEAD_LEN] {
    head(op)
}

fn in_session<const N: usize>(op: u8, session: u32) -> [u8; N] {
    let mut out = [0u8; N];
    out[..HEAD_LEN].copy_from_slice(&head(op));
    out[HEAD_LEN..BODY_AT].copy_from_slice(&session.to_le_bytes());
    out
}

/// The session a request names; `None` for a frame too short to name one, and for 0 (no
/// session has that number).
#[must_use]
pub fn session_of(frame: &[u8]) -> Option<u32> {
    u32_at(frame, HEAD_LEN).filter(|&session| session != 0)
}

/// A request of `session` without a body (`OPEN`, `CLOSE`, `STATS`).
#[must_use]
pub fn encode_plain(session: u32, op: u8) -> [u8; BODY_AT] {
    in_session(op, session)
}

/// A request of `session` naming one number (`CANCEL job`, `SOURCE_DROP source`).
#[must_use]
pub fn encode_numbered(session: u32, op: u8, number: u32) -> [u8; BODY_AT + 4] {
    let mut out: [u8; BODY_AT + 4] = in_session(op, session);
    out[BODY_AT..].copy_from_slice(&number.to_le_bytes());
    out
}

/// The number of a `CANCEL` or `SOURCE_DROP`.
#[must_use]
pub fn decode_numbered(frame: &[u8]) -> Option<u32> {
    (frame.len() == BODY_AT + 4).then(|| u32_at(frame, BODY_AT)).flatten()
}

/// `SOURCE source len` of `session` (the object travels as the moved capability).
#[must_use]
pub fn encode_source(session: u32, source: u32, len: u32) -> [u8; BODY_AT + 8] {
    let mut out: [u8; BODY_AT + 8] = in_session(OP_SOURCE, session);
    out[BODY_AT..BODY_AT + 4].copy_from_slice(&source.to_le_bytes());
    out[BODY_AT + 4..].copy_from_slice(&len.to_le_bytes());
    out
}

/// `(source, len)` of a `SOURCE`.
#[must_use]
pub fn decode_source(frame: &[u8]) -> Option<(u32, u32)> {
    if frame.len() != BODY_AT + 8 {
        return None;
    }
    Some((u32_at(frame, BODY_AT)?, u32_at(frame, BODY_AT + 4)?))
}

/// A submit as the broker reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submit {
    /// The client's own number for the job.
    pub job: u32,
    pub class: u8,
    pub kind: u8,
    pub backend: u8,
    pub params: [u8; PARAMS_MAX],
    pub params_len: u8,
}

impl Submit {
    /// A local job of `kind` with `params` (at most [`PARAMS_MAX`] bytes; more is cut, and
    /// no kind of this wire has more).
    #[must_use]
    pub fn new(job: u32, class: u8, kind: u8, params: &[u8]) -> Self {
        let len = params.len().min(PARAMS_MAX);
        let mut block = [0u8; PARAMS_MAX];
        block[..len].copy_from_slice(&params[..len]);
        Self { job, class, kind, backend: BACKEND_LOCAL, params: block, params_len: len as u8 }
    }

    /// The parameter block.
    #[must_use]
    pub fn params(&self) -> &[u8] {
        &self.params[..usize::from(self.params_len)]
    }

    /// The frame of `session` and its length.
    #[must_use]
    pub fn encode(&self, session: u32) -> ([u8; SUBMIT_MAX_LEN], usize) {
        let mut out: [u8; SUBMIT_MAX_LEN] = in_session(OP_SUBMIT, session);
        out[BODY_AT..BODY_AT + 4].copy_from_slice(&self.job.to_le_bytes());
        out[BODY_AT + 4] = self.class;
        out[BODY_AT + 5] = self.kind;
        out[BODY_AT + 6] = self.backend;
        let len = usize::from(self.params_len);
        out[SUBMIT_MIN_LEN..SUBMIT_MIN_LEN + len].copy_from_slice(self.params());
        (out, SUBMIT_MIN_LEN + len)
    }

    /// Reads a submit; `None` for a frame of the wrong shape (its class and kind are judged
    /// by the queue, which answers them by name).
    #[must_use]
    pub fn decode(frame: &[u8]) -> Option<Self> {
        if op_of(frame) != Some(OP_SUBMIT)
            || !(SUBMIT_MIN_LEN..=SUBMIT_MAX_LEN).contains(&frame.len())
        {
            return None;
        }
        let (class, kind) = (frame[BODY_AT + 4], frame[BODY_AT + 5]);
        let mut this = Self::new(u32_at(frame, BODY_AT)?, class, kind, &frame[SUBMIT_MIN_LEN..]);
        this.backend = frame[BODY_AT + 6];
        Some(this)
    }
}

/// An event as a client reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    /// The request's op the event answers (without [`EVENT`]).
    pub op: u8,
    /// The client's job (or source) number; for `STATS` the jobs answered since start.
    pub job: u32,
    pub status: u32,
    pub a: u32,
    pub b: u32,
    /// Microseconds the job waited behind other jobs.
    pub queue_us: u32,
    /// Microseconds inside the job function.
    pub run_us: u32,
}

impl Event {
    #[must_use]
    pub fn encode(&self) -> [u8; EVENT_LEN] {
        let mut out = [0u8; EVENT_LEN];
        out[..4].copy_from_slice(&head(self.op | EVENT));
        for (i, value) in
            [self.job, self.status, self.a, self.b, self.queue_us, self.run_us].iter().enumerate()
        {
            out[4 + i * 4..8 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// Reads an event; `None` for anything else that arrives on the same endpoint.
    #[must_use]
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let op = op_of(frame)?;
        if op & EVENT == 0 || frame.len() != EVENT_LEN {
            return None;
        }
        Some(Self {
            op: op & !EVENT,
            job: u32_at(frame, 4)?,
            status: u32_at(frame, 8)?,
            a: u32_at(frame, 12)?,
            b: u32_at(frame, 16)?,
            queue_us: u32_at(frame, 20)?,
            run_us: u32_at(frame, 24)?,
        })
    }
}

/// A job header as its eight words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub status: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
}

impl Header {
    /// A header that answers `status` and nothing else.
    #[must_use]
    pub const fn of(status: u32) -> Self {
        Self { status, a: 0, b: 0, c: 0, d: 0 }
    }

    /// The finished header: [`DONE_MAGIC`] first, `progress` and `cancel` as they were asked
    /// to be (the writer leaves the last two words alone: it writes [`HDR_CANCEL_OFFSET`]
    /// bytes less four).
    #[must_use]
    pub fn encode(&self) -> [u8; 24] {
        let mut out = [0u8; 24];
        for (i, value) in
            [DONE_MAGIC, self.status, self.a, self.b, self.c, self.d].iter().enumerate()
        {
            out[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// Reads a finished header; `None` while the job is pending.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if u32_at(bytes, 0)? != DONE_MAGIC {
            return None;
        }
        Some(Self {
            status: u32_at(bytes, 4)?,
            a: u32_at(bytes, 8)?,
            b: u32_at(bytes, 12)?,
            c: u32_at(bytes, 16)?,
            d: u32_at(bytes, 20)?,
        })
    }
}

pub mod picture;
pub mod worker;

pub use picture::{picture_flags, picture_reason, PictureDecode};
pub use worker::{decode_worker_done, encode_worker_done, WorkerJob, WORKER_DONE_LEN};

/// The source a kind's parameters name (0: the kind has none).
#[must_use]
pub fn source_of(kind: u8, params: &[u8]) -> u32 {
    match kind {
        JOB_PICTURE_PROBE | JOB_PICTURE_DECODE => u32_at(params, 0).unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_submit_survives_the_wire() {
        let decode = PictureDecode {
            source: 3,
            width: 870,
            height: 580,
            exact: true,
            window: Some((512, 0, 358, 512)),
        };
        let submit = Submit::new(41, CLASS_NEAR, JOB_PICTURE_DECODE, &decode.encode());
        let (frame, len) = submit.encode(0x0001_0375);
        assert_eq!(session_of(&frame[..len]), Some(0x0001_0375));
        let back = Submit::decode(&frame[..len]).unwrap();
        assert_eq!(back, submit);
        assert_eq!(PictureDecode::decode(back.params()), Some(decode));
        assert_eq!(source_of(back.kind, back.params()), 3);
    }

    #[test]
    fn an_event_survives_the_wire() {
        let event = Event {
            op: OP_SUBMIT,
            job: 9,
            status: STATUS_CANCELLED,
            a: 1,
            b: 2,
            queue_us: 3,
            run_us: 4,
        };
        assert_eq!(Event::decode(&event.encode()), Some(event));
    }

    #[test]
    fn test_reject_frames_of_another_shape() {
        // Version 1 is answered as malformed: it has no op the reader knows.
        assert_eq!(op_of(&[MAGIC0, MAGIC1, 1, 1, 0, 0, 0, 0, 0]), None);
        assert_eq!(Submit::decode(&[MAGIC0, MAGIC1, VERSION, OP_SUBMIT, 0, 0]), None);
        assert_eq!(Submit::decode(&[0u8; SUBMIT_MAX_LEN + 1]), None);
        // A request is no event, and an event of another length is none either.
        assert_eq!(Event::decode(&encode_numbered(7, OP_CANCEL, 1)), None);
        // No session has the number 0, and a bare head names none.
        assert_eq!(session_of(&encode_plain(0, OP_STATS)), None);
        assert_eq!(session_of(&encode_bare(OP_SELFTEST_CRASH)), None);
        assert_eq!(session_of(&encode_source(7, 3, 4096)), Some(7));
        assert_eq!(decode_source(&encode_source(7, 3, 4096)), Some((3, 4096)));
        assert_eq!(decode_numbered(&encode_numbered(7, OP_SOURCE_DROP, 3)), Some(3));
        assert_eq!(decode_numbered(&encode_plain(7, OP_CLOSE)), None);
        assert_eq!(Event::decode(&[MAGIC0, MAGIC1, VERSION, OP_SUBMIT | EVENT, 0]), None);
        assert_eq!(PictureDecode::decode(&[0u8; 31]), None);
        let mut flags = PictureDecode::default().encode();
        flags[12] = 4;
        assert_eq!(PictureDecode::decode(&flags), None);
        assert_eq!(decode_worker_done(&[0u8; WORKER_DONE_LEN]), None);
        assert_eq!(Header::decode(&[0u8; HDR_LEN]), None);
    }

    #[test]
    fn a_worker_job_and_its_answer_survive_the_wire() {
        let job = WorkerJob {
            seq: 7,
            kind: JOB_PICTURE_PROBE,
            source: 2,
            source_len: 4096,
            source_serial: 11,
            params: [5; PARAMS_MAX],
            params_len: 4,
        };
        assert_eq!(WorkerJob::decode(&job.encode()), Some(job));
        assert_eq!(decode_worker_done(&encode_worker_done(7, 0, 1, 2, 3)), Some((7, 0, 1, 2, 3)));
        let header = Header { status: STATUS_OK, a: 1, b: 2, c: 3, d: 4 };
        let mut bytes = [0u8; HDR_LEN];
        bytes[..24].copy_from_slice(&header.encode());
        assert_eq!(Header::decode(&bytes), Some(header));
    }

    #[test]
    fn every_kind_has_its_trust() {
        assert_eq!(trust_of(JOB_MAP_MIX_U32), Some(Trust::Trusted));
        assert_eq!(trust_of(JOB_PICTURE_DECODE), Some(Trust::Untrusted));
        assert_eq!(trust_of(JOB_WORKER_PROBE), Some(Trust::Untrusted));
        assert_eq!(trust_of(0), None);
        assert_eq!(trust_of(200), None);
    }
}
