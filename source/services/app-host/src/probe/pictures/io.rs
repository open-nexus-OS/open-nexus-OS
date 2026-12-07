// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the two services a picture from a file passes (RFC-0123 §4), as this app talks to
//! them — never waiting for either. vfsd reads the file into a memory object (`OP_LOAD`,
//! RFC-0072) and the compute broker decodes it in this app's own worker process (RFC-0122):
//! the file's object becomes a sealed source there, a job names the size and the window
//! wanted, and its pixels come back in a memory object THIS app made, mapped here and read
//! by the painter where they lie. Both answer on the app's jobs endpoint — a member of the
//! event loop's waitset, never the event channel (whose only sender stays the compositor,
//! RFC-0112).
//!
//! Nothing a worker says is believed beyond its status: a piece's size is the size asked
//! for, and the bytes read are the bytes this app mapped.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `SELFTEST: picture decode ok` / `picture reject ok` (the same wire);
//!   the order of asks in `picture_flow_tests.rs` (host); board `images: open`

use alloc::sync::Arc;
use alloc::vec::Vec;

use nexus_abi::{cap_clone, cap_close};
use nexus_ipc::{exchange, IpcError, KernelClient, Wait};
use picture_store::{Facts, Phase, Piece, Pixels};
use pinched::protocol as pn;

use super::super::slots::{JOBS, PINCHED_SEND_SLOT};
use super::super::{nsec_now, raw_marker};
use crate::effect_host::AppEffectHost;
use crate::picture_flow::{Act, Class, Flow, What};

/// A decoded piece where the worker wrote it: this app's mapping of the job's object.
struct Mapped {
    map: nexus_abi::SharedVmo,
    len: usize,
}

impl Pixels for Mapped {
    fn bytes(&self) -> &[u8] {
        self.map.bytes().get(pn::PIXELS_OFFSET..pn::PIXELS_OFFSET + self.len).unwrap_or(&[])
    }
}

/// A job's memory object while the job is out.
struct Object {
    job: u32,
    cap: u32,
    bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Session {
    Closed,
    /// `OPEN` is sent; what arrives before its answer is an older session's.
    Opening,
    Open,
    /// No broker for this app: pictures from files are refused.
    Gone,
}

/// A picture on its way, for its line: when it was asked for, and its jobs' times.
struct Opening {
    id: u32,
    asked_ns: u64,
    run_us: u32,
    queue_us: u32,
    /// The file was read for it: its time counts from that ask. A picture whose file the
    /// broker holds already counts from the newest ask for the whole picture.
    cold: bool,
}

/// The app's side of both services.
pub(in super::super) struct Io {
    pub(super) flow: Flow,
    session: Session,
    /// This process's number for its session: another instance of the app carries the same
    /// kernel identity, and the broker tells their sessions apart by it (0: none to give).
    number: u32,
    jobs: Option<KernelClient>,
    objects: Vec<Object>,
    opening: Vec<Opening>,
    /// Small pictures and tiles since the last line: (count, their jobs' µs, first asked ns).
    batch: (u32, u64, u64),
}

/// A shown picture below this many pixels is a thumbnail: counted, not named by a line.
const LINE_MIN_PIXELS: u64 = 256 * 256;

impl Io {
    pub(super) fn new() -> Self {
        Self {
            flow: Flow::new(),
            session: Session::Closed,
            number: nexus_abi::pid().unwrap_or(0),
            jobs: KernelClient::new_with_slots(PINCHED_SEND_SLOT, JOBS.recv).ok(),
            objects: Vec::new(),
            opening: Vec::new(),
            batch: (0, 0, 0),
        }
    }

    /// Does `acts`, and what their failures bring.
    pub(super) fn run(&mut self, mut acts: Vec<Act>) {
        while !acts.is_empty() {
            for act in core::mem::take(&mut acts) {
                match act {
                    Act::Load { id } => {
                        if !self.load(id) {
                            fail(id, 0);
                            picture_store::with(|t| self.flow.loaded(id, false, t, &mut acts));
                        }
                    }
                    Act::Submit { job, id, what, class } => {
                        // Not sent: the job is not out, and the picture is asked for again
                        // when something of it moves.
                        if !self.submit(job, id, what, class) {
                            let _ = self.flow.answered(job);
                        }
                    }
                    Act::Cancel { job } => {
                        self.tell(&pn::encode_numbered(self.number, pn::OP_CANCEL, job));
                    }
                    Act::DropSource { id } => {
                        self.tell(&pn::encode_numbered(self.number, pn::OP_SOURCE_DROP, id));
                    }
                }
            }
        }
    }

    /// A request that moves nothing and is not waited for. Without a session there is
    /// nobody to tell: what it names is gone with the session.
    fn tell(&self, frame: &[u8]) {
        if matches!(self.session, Session::Open | Session::Opening) {
            let _ = exchange::send_nonblocking(PINCHED_SEND_SLOT, frame);
        }
    }

    /// Sends `frame` to `slot` moving `cap`; closes `cap` when it did not go.
    fn hand(slot: u32, frame: &[u8], cap: u32) -> Result<(), IpcError> {
        exchange::send_with_cap_nonblocking(slot, frame, cap).inspect_err(|_| {
            let _ = cap_close(cap);
        })
    }

    /// The session with the broker, opened with the first thing asked of it: the broker
    /// answers on a clone of the jobs endpoint.
    fn open(&mut self) -> bool {
        match self.session {
            Session::Open | Session::Opening => return true,
            Session::Gone => return false,
            Session::Closed => {}
        }
        let open = pn::encode_plain(self.number, pn::OP_OPEN);
        let sent = cap_clone(JOBS.send)
            .map_err(|_| IpcError::Unsupported)
            .and_then(|clone| Self::hand(PINCHED_SEND_SLOT, &open, clone));
        self.session = match sent {
            Ok(()) => Session::Opening,
            // A full queue: the next ask tries again.
            Err(IpcError::WouldBlock) => Session::Closed,
            Err(_) => {
                raw_marker("apphost: FAIL pictures (no compute broker for this app)");
                Session::Gone
            }
        };
        sent.is_ok()
    }

    /// Asks vfsd for the file of picture `id`: its answer (the file's bytes as an object)
    /// arrives on the jobs endpoint, tagged with the picture's number.
    fn load(&mut self, id: u32) -> bool {
        let Some(files) = AppEffectHost::svc_send_slot("files") else { return false };
        let request = picture_store::with(|t| {
            t.path(id).and_then(|path| nexus_vfs_types::encode_load_request(id, path))
        });
        let Some(request) = request else { return false };
        if !self.open() {
            return false;
        }
        let Ok(reply) = cap_clone(JOBS.send) else { return false };
        if Self::hand(files, &request, reply).is_err() {
            return false;
        }
        if !self.opening.iter().any(|o| o.id == id) {
            let asked_ns = nsec_now();
            self.opening.push(Opening { id, asked_ns, run_us: 0, queue_us: 0, cold: true });
        }
        true
    }

    /// Submits `job` over an object of this app's making.
    fn submit(&mut self, job: u32, id: u32, what: What, class: Class) -> bool {
        if !self.open() {
            return false;
        }
        // A whole picture at a size worth a line: its time counts from this ask.
        let opens = matches!(what, What::Piece { scaled, window }
            if window == (0, 0, scaled.0, scaled.1)
                && u64::from(scaled.0) * u64::from(scaled.1) >= LINE_MIN_PIXELS);
        let mut params = [0u8; pn::PictureDecode::LEN];
        let (kind, params_len, bytes) = match what {
            What::Probe => {
                params[..4].copy_from_slice(&id.to_le_bytes());
                (pn::JOB_PICTURE_PROBE, 4, pn::HDR_LEN)
            }
            What::Piece { scaled, window } => {
                let whole = window == (0, 0, scaled.0, scaled.1);
                let ask = pn::PictureDecode {
                    source: id,
                    width: scaled.0,
                    height: scaled.1,
                    exact: true,
                    window: (!whole).then_some(window),
                };
                params = ask.encode();
                let Some(bytes) = pn::PictureDecode::object_len(window.2, window.3) else {
                    return false;
                };
                (pn::JOB_PICTURE_DECODE, params.len(), bytes)
            }
        };
        let class = match class {
            Class::Visible => pn::CLASS_VISIBLE,
            Class::Near => pn::CLASS_NEAR,
            Class::Background => pn::CLASS_BACKGROUND,
        };
        let bytes = bytes.div_ceil(4096) * 4096;
        let Ok(object) = nexus_abi::vmo_create(bytes) else { return false };
        let (frame, len) =
            pn::Submit::new(job, class, kind, &params[..params_len]).encode(self.number);
        let sent = cap_clone(object)
            .is_ok_and(|clone| Self::hand(PINCHED_SEND_SLOT, &frame[..len], clone).is_ok());
        if !sent {
            let _ = cap_close(object);
            return false;
        }
        self.objects.push(Object { job, cap: object, bytes });
        if opens {
            let warm = Opening { id, asked_ns: nsec_now(), run_us: 0, queue_us: 0, cold: false };
            match self.opening.iter_mut().find(|o| o.id == id) {
                Some(o) if !o.cold => *o = warm,
                Some(_) => {}
                None => self.opening.push(warm),
            }
        }
        true
    }

    /// Reads everything the jobs endpoint holds. `arrived`: the pictures a piece came for;
    /// `known`: set when a picture's own size (or its refusal) became known. Whether
    /// anything was read.
    pub(super) fn drain(&mut self, arrived: &mut Vec<u32>, known: &mut bool) -> bool {
        let mut frame = [0u8; 64];
        let (mut heard, mut acts) = (false, Vec::new());
        loop {
            let got = match self.jobs.as_ref() {
                Some(jobs) => jobs.recv_into_with_cap(Wait::NonBlocking, &mut frame, false),
                None => break,
            };
            let Ok((len, cap)) = got else { break };
            heard = true;
            let frame = &frame[..len.min(frame.len())];
            if let Some((id, status, bytes)) = nexus_vfs_types::decode_load_reply(frame) {
                // The file's object goes on to the broker as the picture's source.
                let ok = match cap {
                    // A file that arrives after the session gave way has no broker to go
                    // to: the picture asks again (its source is not held).
                    Some(object) if status == nexus_vfs_types::CODE_OK && self.open() => {
                        let source = pn::encode_source(self.number, id, bytes);
                        Self::hand(PINCHED_SEND_SLOT, &source, object).is_ok()
                    }
                    Some(object) => {
                        let _ = cap_close(object);
                        false
                    }
                    None => false,
                };
                if !ok {
                    fail(id, 0);
                    *known = true;
                }
                picture_store::with(|t| self.flow.loaded(id, ok, t, &mut acts));
                continue;
            }
            if let Some(cap) = cap {
                let _ = cap_close(cap);
            }
            if let Some(event) = pn::Event::decode(frame) {
                self.event(&event, &mut acts, arrived, known);
            }
        }
        if heard {
            picture_store::with(|t| self.flow.pump(t, &mut acts));
            self.run(acts);
            self.batch_line();
        }
        heard
    }

    fn event(
        &mut self,
        event: &pn::Event,
        acts: &mut Vec<Act>,
        arrived: &mut Vec<u32>,
        known: &mut bool,
    ) {
        match (event.op, self.session) {
            (pn::OP_OPEN, _) if event.status == pn::STATUS_OK => self.session = Session::Open,
            (pn::OP_OPEN, _) => {
                raw_marker("apphost: FAIL pictures (the compute broker refused the session)");
                self.session = Session::Gone;
                for object in self.objects.drain(..) {
                    let _ = cap_close(object.cap);
                }
                for id in self.flow.lost() {
                    fail(id, 0);
                }
                *known = true;
            }
            // The broker ended this session to make room (it was idle): nothing is out, the
            // files it held are released. What is on the screen stays; the next thing asked
            // opens a session again and hands its file again.
            (pn::OP_CLOSE, _) => {
                self.session = Session::Closed;
                for object in self.objects.drain(..) {
                    let _ = cap_close(object.cap);
                }
                self.flow.gave_way();
            }
            // Only a refused source is answered: the file is no input the broker takes.
            (pn::OP_SOURCE, Session::Open) => {
                fail(event.job, reason_of(event));
                self.flow.refused(event.job, acts);
                *known = true;
            }
            (pn::OP_SUBMIT, Session::Open) => self.done(event, acts, arrived, known),
            _ => {}
        }
    }

    /// A job's answer: its result into the store, or the picture's end.
    fn done(
        &mut self,
        event: &pn::Event,
        acts: &mut Vec<Act>,
        arrived: &mut Vec<u32>,
        known: &mut bool,
    ) {
        let Some((id, what, cancelled)) = self.flow.answered(event.job) else { return };
        let Some(at) = self.objects.iter().position(|o| o.job == event.job) else { return };
        let object = self.objects.swap_remove(at);
        let header = (event.status == pn::STATUS_OK && !cancelled)
            .then(|| {
                let mut raw = [0u8; 24];
                nexus_abi::vmo_read(object.cap, 0, &mut raw).ok()?;
                pn::Header::decode(&raw)
            })
            .flatten();
        if let Some(opening) = self.opening.iter_mut().find(|o| o.id == id) {
            opening.run_us = opening.run_us.saturating_add(event.run_us);
            opening.queue_us = opening.queue_us.saturating_add(event.queue_us);
        }
        match (what, header) {
            (What::Probe, Some(h)) if h.a != 0 && h.b != 0 => {
                let alpha = h.c & pn::picture_flags::ALPHA != 0;
                picture_store::with(|t| {
                    t.set_facts(id, Facts { width: h.a, height: h.b, alpha });
                });
                let _ = cap_close(object.cap);
                *known = true;
            }
            (What::Piece { scaled, window }, Some(h)) if (h.a, h.b) == (window.2, window.3) => {
                // The mapping takes the capability (and closes it if it is refused).
                let Ok(map) = nexus_abi::SharedVmo::map(object.cap, object.bytes) else { return };
                let len = window.2 as usize * window.3 as usize * 4;
                let pixels: Arc<dyn Pixels> = Arc::new(Mapped { map, len });
                let piece = Piece { scaled, window, stride: window.2 as usize * 4, pixels };
                let whole = piece.whole();
                picture_store::with(|t| t.put(id, piece));
                arrived.push(id);
                self.measured(id, whole, scaled, (event.run_us, h.d));
            }
            _ => {
                let _ = cap_close(object.cap);
                // A cancel and a full queue end a job, not a picture; anything else ends the
                // picture, unless it is on the screen already (a tile that failed).
                let quiet =
                    cancelled || matches!(event.status, pn::STATUS_CANCELLED | pn::STATUS_BUSY);
                let shown = picture_store::with(|t| t.phase(id)) == Some(Phase::Shown);
                if !quiet && (what == What::Probe || !shown) {
                    fail(id, reason_of(event));
                    self.flow.refused(id, acts);
                    self.opening.retain(|o| o.id != id);
                    *known = true;
                }
            }
        }
    }

    /// The line of a picture that reached the screen — times, sizes and counts, never a name.
    fn measured(
        &mut self,
        id: u32,
        whole: bool,
        scaled: (u32, u32),
        (run_us, peak_kb): (u32, u32),
    ) {
        let opening = self.opening.iter().position(|o| o.id == id).filter(|_| whole);
        let large = u64::from(scaled.0) * u64::from(scaled.1) >= LINE_MIN_PIXELS;
        match opening.map(|at| self.opening.swap_remove(at)) {
            Some(o) if large => {
                let ms = nsec_now().saturating_sub(o.asked_ns) / 1_000_000;
                let of = picture_store::with(|t| t.facts(id)).unwrap_or_default();
                raw_marker(&alloc::format!(
                    "images: open (ms={ms} decode_ms={} queue_ms={} tiles=0 peak_kb={peak_kb} \
                     shown={}x{} of={}x{} cold={})",
                    o.run_us / 1000,
                    o.queue_us / 1000,
                    scaled.0,
                    scaled.1,
                    of.width,
                    of.height,
                    u8::from(o.cold),
                ));
            }
            // A thumbnail, or a tile of a picture that is open.
            other => {
                let asked = other.map_or_else(nsec_now, |o| o.asked_ns);
                let first = if self.batch.0 == 0 { asked } else { self.batch.2.min(asked) };
                self.batch = (self.batch.0 + 1, self.batch.1 + u64::from(run_us), first);
            }
        }
    }

    /// One line for the small pieces of a burst, once nothing is out any more.
    fn batch_line(&mut self) {
        if self.batch.0 == 0 || self.flow.out() != 0 {
            return;
        }
        let (n, run_us, first) = core::mem::take(&mut self.batch);
        let ms = nsec_now().saturating_sub(first) / 1_000_000;
        let kb = picture_store::with(|t| t.bytes()) / 1024;
        raw_marker(&alloc::format!(
            "images: pieces (n={n} ms={ms} decode_ms={} store_kb={kb})",
            run_us / 1000
        ));
    }
}

/// The reason a refusal is kept under: the decoder's own for a refused input, else the
/// broker's status above the decoder's range.
fn reason_of(event: &pn::Event) -> u8 {
    match event.status {
        pn::STATUS_BAD_INPUT => event.a.min(99) as u8,
        status => 100 + status.min(100) as u8,
    }
}

/// The picture is refused: its box keeps its ground, its page hears `Error`.
fn fail(id: u32, reason: u8) {
    picture_store::with(|t| t.fail(id, reason));
}
