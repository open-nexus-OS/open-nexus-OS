// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: OS-lite backend for the vfsd (virtual filesystem daemon). Provides stat, open,
//! read, and close operations over kernel IPC, forwarding pkg:/ resolution to packagefsd
//! for real data and enforcing namespace view constraints. The VMO data plane lives beside
//! it: `splice_os.rs` (reads), `write_vmo_os.rs` (whole-file writes, TASK-0068). A small home
//! file is read whole in one answer (`OP_READ_TEXT`, RFC-0133: the trash's origin record). The
//! loop is `nexus_ipc::service_loop` (request endpoint only).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: No tests
//! ADR: docs/adr/0017-service-architecture.md

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use core::fmt;

use nexus_abi;
use nexus_ipc::service_loop::{Request, Responder, ServiceLoop};
use nexus_ipc::{KernelServer, Server, Wait};

use crate::namespace::Namespace;
use crate::SandboxError;

const OPCODE_STAT: u8 = 4;
const OPCODE_OPEN: u8 = 1;
const OPCODE_READ: u8 = 2;
const OPCODE_CLOSE: u8 = 3;
const OPCODE_READDIR: u8 = 6;

// packagefsd's op byte space (see its os_lite dispatch). Metadata, listing,
// the inline tier, and the VMO pass-through (TASK-0033 P2).
pub(crate) const PKGFS_OPCODE_RESOLVE: u8 = 2;
/// packagefsd's list opcode (see packagefsd os_lite dispatch).
pub(crate) const PKGFS_OPCODE_LIST: u8 = 4;
pub(crate) const PKGFS_OPCODE_ARM_VMO: u8 = 5;
pub(crate) const PKGFS_OPCODE_READ_VMO: u8 = 6;
pub(crate) const PKGFS_OPCODE_READ: u8 = 7;

/// Reply scratch for the packagefsd hop (metadata, listing pages, inline
/// reads). ONE buffer for the service lifetime — a hop allocates nothing.
/// It no longer has to hold file payloads: bulk moves through a VMO.
const PKGFS_REPLY_BUF: usize = nexus_abi::IPC_PAYLOAD_MAX;

/// Lazy attempts to acquire the user-data store (the MMIO grant may land after the server
/// endpoint, so it is retried on demand, bounded).
const MAX_DATA_ATTEMPTS: u8 = 8;

pub(crate) const KIND_FILE: u16 = 0;

/// Result type returned by the os-lite backend.
pub type Result<T> = core::result::Result<T, Error>;

/// Errors produced by the os-lite backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Mailbox transport failure.
    Transport,
    /// Path does not match `pkg:/bundle@version/path`.
    InvalidPath,
    /// Bundle or entry missing from the namespace.
    NotFound,
    /// File handle referenced after it was closed.
    BadHandle,
    /// The entry is above the inline tier: it has a VMO path and must use it.
    TooBig,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport => write!(f, "transport error"),
            Self::InvalidPath => write!(f, "invalid path"),
            Self::NotFound => write!(f, "entry not found"),
            Self::BadHandle => write!(f, "invalid file handle"),
            Self::TooBig => write!(f, "entry above the inline tier"),
        }
    }
}

/// Signals init-lite once the service is ready.
pub struct ReadyNotifier<F: FnOnce() + Send>(F);

impl<F: FnOnce() + Send> ReadyNotifier<F> {
    /// Creates a notifier from the provided closure.
    pub fn new(func: F) -> Self {
        Self(func)
    }

    /// Invokes the stored closure to emit readiness.
    pub fn notify(self) {
        (self.0)();
    }
}

/// One entry's METADATA. Not its bytes: those move through the inline read op
/// or, above `INLINE_IO_MAX`, through the caller's VMO (RFC-0097 §3).
#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) kind: u16,
    pub(crate) size: u64,
}

/// An open `pkg:/` file. It holds the PATH, not the content — vfsd used to keep
/// a `Vec` the size of the file per open handle, on a heap that never freed.
pub(crate) struct FileHandle {
    owner_service_id: u64,
    path: String,
    size: u64,
}

/// Runs the cooperative vfsd loop and emits a readiness marker once.
pub fn service_main_loop<F: FnOnce() + Send>(notifier: ReadyNotifier<F>) -> Result<()> {
    // Marker contract: emit only after the IPC endpoint exists.
    let _ = nexus_service_entry::ready("vfsd: ready");
    debug_print("vfsd: namespace ready\n");
    notifier.notify();
    // The declared server pair (TASK-0324 P4), pinned before this task runs. No route ask at
    // start-up (P7-b): an ask has no clock and init may be blocked in a synchronous exchange
    // with a service that, in turn, waits for THIS server — the ask made that a deadlock.
    let slots = nexus_service_topology::slots::vfsd::SERVER;
    let server =
        KernelServer::new_with_slots(slots.recv, slots.send).map_err(|_| Error::Transport)?;
    // VFS bring-up: proxy pkg:/ reads to packagefsd (real data). Non-pkg schemes are unsupported.
    let mut state = State {
        server,
        namespace: Namespace::new(),
        handles: BTreeMap::new(),
        next_handle: 1,
        data: None,
        data_attempts: 0,
        splice_bytes: 0,
        splice_fallbacks: 0,
        // TASK-0179: ONE reusable 64 KiB splice window for the lifetime of the
        // service: a splice allocates no window of its own (when the heap never
        // freed, a per-request window leaked the size of every file ever spliced).
        splice_window: alloc::vec![0u8; 64 * 1024],
        // ONE reply scratch for every packagefsd hop, for the same reason.
        pkg_scratch: alloc::vec![0u8; PKGFS_REPLY_BUF],
        armed: nexus_ipc::armed_vmo::ArmedVmos::new(),
    };
    ServiceLoop::new("vfsd", slots, on_request).run(&mut state)
}

/// True if the frame targets the writable user **home** (the nxfs container):
/// any write op (packagefs is read-only, so writes are always home), or a
/// STAT/READDIR whose path is not a read-only `pkg:/` path. The home IS the
/// root — `/`, `/Bilder`, … — so anything that is not `pkg:` is home.
fn targets_home(frame: &[u8]) -> bool {
    use nexus_vfs_types::fileops::{
        OP_COPY, OP_CREATE, OP_MKDIR, OP_REMOVE, OP_RENAME, OP_WRITE_TEXT, OP_WRITE_VMO,
    };
    match frame.first().copied() {
        Some(
            OP_MKDIR | OP_CREATE | OP_WRITE_TEXT | OP_REMOVE | OP_RENAME | OP_COPY | OP_WRITE_VMO,
        ) => true,
        Some(OPCODE_STAT) => is_home_path(core::str::from_utf8(&frame[1..]).unwrap_or("")),
        Some(OPCODE_READDIR) if frame.len() > 7 => {
            is_home_path(core::str::from_utf8(&frame[7..]).unwrap_or(""))
        }
        _ => false,
    }
}

/// A path belongs to the user home (nxfs) unless it is a read-only package path.
pub(crate) fn is_home_path(path: &str) -> bool {
    !path.starts_with("pkg:")
}

/// Reply for a home op when the store is not yet mounted (honest, never fake).
fn data_unavailable(opcode: u8) -> Vec<u8> {
    match opcode {
        OPCODE_READDIR => nxfsd::readdir_unavailable(),
        OPCODE_STAT => nxfsd::stat_unavailable(),
        _ => nxfsd::write_unavailable(),
    }
}

/// Queries a VMO capability's byte length (RFC-0040 `cap_query`, `kind_tag` 1 =
/// VMO). `None` when the slot is not a VMO the caller granted.
pub(crate) fn vmo_len(slot: u32) -> Option<usize> {
    let mut query = nexus_abi::CapQuery::default();
    if nexus_abi::cap_query(slot, &mut query).is_err() || query.kind_tag != 1 {
        return None;
    }
    Some(query.len as usize)
}

/// What the loop's request handler works on.
struct State {
    /// The answer to a direct client that moved no reply cap (the shared response endpoint).
    server: KernelServer,
    namespace: Namespace,
    handles: BTreeMap<u32, FileHandle>,
    next_handle: u32,
    /// Lazily-acquired user-data store (RFC-0071 nxfs on the data device).
    data: Option<nxfsd::DataStore>,
    data_attempts: u8,
    /// Zero-copy read accounting (RFC-0072 Phase 3): total bytes moved through a VMO and the
    /// number of reads that could NOT splice (honest fallback count).
    splice_bytes: u64,
    splice_fallbacks: u64,
    splice_window: Vec<u8>,
    pkg_scratch: Vec<u8>,
    /// The VMO each sender armed for its next OP_WRITE_VMO (TASK-0068), keyed by the kernel
    /// sender id — bounded, one per sender.
    armed: nexus_ipc::armed_vmo::ArmedVmos,
}

/// The cap a message moved, as a raw slot: for these ops it is a VMO, not a reply channel.
fn take_vmo(responder: &mut Responder<'_>) -> Option<u32> {
    responder.take_cap().map(|cap| {
        let slot = cap.slot();
        core::mem::forget(cap);
        slot
    })
}

/// One request. CAP_MOVE-aware: app-host children move a one-shot reply cap into the request
/// (their private inbox); direct clients (selftest) send plainly and read the shared response
/// endpoint. Replying on the wrong path silently strands the caller — route per message.
fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let frame = request.frame;
    let sender_service_id = request.sender_service_id;
    // An empty frame: nothing to answer; a moved cap is closed by the loop.
    let Some(&opcode) = frame.first() else {
        return;
    };
    // Zero-copy read (RFC-0072 Phase 3): the VMO is the one this sender ARMED; vfsd fills it
    // (payload first, header last) and THEN answers the moved reply cap with the header
    // (TASK-0370 P0: the client waits for the answer, it never polls the header).
    if opcode == nexus_vfs_types::OP_READ_VMO {
        let vmo_slot = state.armed.take(sender_service_id);
        let header = crate::splice_os::handle_read_vmo(
            frame,
            vmo_slot,
            &state.namespace,
            &mut state.data,
            &mut state.data_attempts,
            MAX_DATA_ATTEMPTS,
            &mut state.splice_bytes,
            &mut state.splice_fallbacks,
            &mut state.splice_window,
        );
        let _ = responder.reply(&header);
        return;
    }
    // VMO write, first half (TASK-0068): the moved cap IS the sender's source VMO, kept for
    // its next OP_WRITE_VMO — the ARM handoff bundlemgrd and packagefsd use. No answer.
    if opcode == nexus_vfs_types::fileops::OP_ARM_VMO {
        let vmo_slot = take_vmo(responder);
        crate::write_vmo_os::arm(&mut state.armed, frame, sender_service_id, vmo_slot);
        return;
    }
    // A whole file as a memory object, answered as an event (RFC-0123 §4): the moved cap is
    // the endpoint the caller waits on.
    if opcode == nexus_vfs_types::OP_LOAD {
        crate::load_os::handle_load(
            frame,
            responder.take_cap(),
            &mut state.data,
            &mut state.data_attempts,
            MAX_DATA_ATTEMPTS,
            &mut state.splice_window,
        );
        return;
    }
    // A small home file whole (RFC-0133): ALWAYS answered — a `pkg:` or malformed path gets
    // `Invalid`, never the silence of an unknown pkg op (the caller waits on this answer).
    if opcode == nexus_vfs_types::fileops::OP_READ_TEXT {
        let reply = read_text_reply(state, frame, sender_service_id);
        answer(state, responder, &reply);
        return;
    }
    // Writable `/data` mount: route to the in-process nxfs store (RFC-0072 Phase 2).
    // Everything else is the read-only pkg path.
    let reply = if targets_home(frame) {
        home_reply(state, opcode, frame, sender_service_id)
    } else {
        match pkg_reply(state, opcode, frame, sender_service_id) {
            Some(reply) => reply,
            // Malformed or unknown: no answer; a moved cap is closed by the loop.
            None => return,
        }
    };
    answer(state, responder, &reply);
}

/// The answer leaves at once, waiting for queue space on the caller's reply cap; a direct
/// client is answered on the shared response endpoint. A client that cannot be answered
/// loses its answer, never the service.
fn answer(state: &State, responder: &mut Responder<'_>, reply: &[u8]) {
    match responder.take_cap() {
        Some(reply_cap) => {
            let _ = reply_cap.reply_and_close_wait(reply, Wait::Blocking);
        }
        None => {
            let _ = state.server.send(reply, Wait::Blocking);
        }
    }
}

/// A home op: the nxfs store, acquired lazily (bounded attempts).
fn home_reply(state: &mut State, opcode: u8, frame: &[u8], sender_service_id: u64) -> Vec<u8> {
    if state.data.is_none() && state.data_attempts < MAX_DATA_ATTEMPTS {
        state.data_attempts += 1;
        state.data = nxfsd::DataStore::acquire();
    }
    if opcode == nexus_vfs_types::fileops::OP_WRITE_VMO {
        // VMO write, second half: the sender's armed VMO is taken (whatever the outcome)
        // and closed before this reply goes out.
        let vmo = state.armed.take(sender_service_id);
        return crate::write_vmo_os::write(state.data.as_mut(), &frame[1..], vmo);
    }
    match state.data.as_mut() {
        Some(store) => {
            let out = store.handle(frame);
            if opcode == OPCODE_READDIR {
                debug_print("vfsd: readdir ok (mount=home)\n");
            }
            out
        }
        None => data_unavailable(opcode),
    }
}

/// `OP_READ_TEXT` (RFC-0133): the path bounded first (`MAX_PATH_LEN`), the home only, then the
/// store's whole-file read — nxfs `OP_READ` with the path, at most `MAX_INLINE_TEXT` bytes from
/// offset 0, answered `[CODE_OK][bytes]` or a status. A store not mounted yet answers its status.
fn read_text_reply(state: &mut State, frame: &[u8], sender_service_id: u64) -> Vec<u8> {
    use nexus_vfs_types::fileops::{decode_path_request, encode_status_reply, OP_READ};
    let path = decode_path_request(frame.get(1..).unwrap_or(&[]));
    let Some(path) = path.filter(|path| is_home_path(path)) else {
        return encode_status_reply(nexus_vfs_types::VfsError::Invalid.code());
    };
    let mut inner = Vec::with_capacity(1 + path.len());
    inner.push(OP_READ);
    inner.extend_from_slice(path.as_bytes());
    home_reply(state, OP_READ, &inner, sender_service_id)
}

/// A read-only `pkg:/` op; `None` = malformed or unknown (no answer).
fn pkg_reply(
    state: &mut State,
    opcode: u8,
    frame: &[u8],
    sender_service_id: u64,
) -> Option<Vec<u8>> {
    let State { namespace, handles, next_handle, pkg_scratch, .. } = state;
    let reply: Vec<u8> = match opcode {
        OPCODE_STAT => {
            let path = core::str::from_utf8(&frame[1..]).unwrap_or("");
            let mut reply = Vec::new();
            match namespace.stat(path, pkg_scratch) {
                Ok(entry) => {
                    reply.push(1);
                    reply.extend_from_slice(&entry.size.to_le_bytes());
                    reply.extend_from_slice(&entry.kind.to_le_bytes());
                }
                Err(_) => {
                    debug_print("vfsd: access denied\n");
                    reply.push(0);
                }
            }
            reply
        }
        OPCODE_OPEN => {
            let path = core::str::from_utf8(&frame[1..]).unwrap_or("");
            let mut reply = Vec::new();
            match namespace.open(path, pkg_scratch) {
                Ok(entry) => {
                    let fh = *next_handle;
                    *next_handle = next_handle.wrapping_add(1).max(1);
                    handles.insert(
                        fh,
                        FileHandle {
                            owner_service_id: sender_service_id,
                            path: path.to_string(),
                            size: entry.size,
                        },
                    );
                    reply.push(1);
                    reply.extend_from_slice(&fh.to_le_bytes());
                    debug_print("vfsd: capfd grant ok\n");
                }
                Err(_) => {
                    debug_print("vfsd: access denied\n");
                    reply.push(0);
                }
            }
            reply
        }
        OPCODE_READ => {
            if frame.len() < 1 + 4 + 8 + 4 {
                return None;
            }
            let fh = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
            let off = u64::from_le_bytes([
                frame[5], frame[6], frame[7], frame[8], frame[9], frame[10], frame[11], frame[12],
            ]);
            let len = u32::from_le_bytes([frame[13], frame[14], frame[15], frame[16]]);
            let mut reply = Vec::new();
            if len as usize > nexus_vfs_types::INLINE_IO_MAX {
                // Inline reads are capped at INLINE_IO_MAX; a larger read must use
                // OP_READ_VMO (RFC-0072 Phase 3). Reply sentinel `2` = E2BIG — never a
                // silent truncation.
                reply.push(2);
            } else {
                match handles.get(&fh) {
                    Some(handle)
                        if handle.owner_service_id == sender_service_id
                            && handle.size as usize > nexus_vfs_types::INLINE_IO_MAX =>
                    {
                        // The entry is above the inline tier: E2BIG, and it belongs on
                        // OP_READ_VMO (RFC-0097 §3). `open` already told us the size, so
                        // this costs no round trip and never truncates.
                        reply.push(2);
                    }
                    Some(handle) if handle.owner_service_id == sender_service_id => {
                        // The handle names the entry; packagefsd serves the bytes.
                        match namespace.packagefs_read_inline(&handle.path, pkg_scratch) {
                            Ok(n) => {
                                let start = off.min(n as u64) as usize;
                                let end = start.saturating_add(len as usize).min(n);
                                reply.push(1);
                                reply.extend_from_slice(&pkg_scratch[start..end]);
                            }
                            Err(Error::TooBig) => reply.push(2),
                            Err(_) => reply.push(0),
                        }
                    }
                    Some(_) => {
                        debug_print("vfsd: access denied\n");
                        reply.push(0);
                    }
                    None => reply.push(0),
                }
            }
            reply
        }
        OPCODE_CLOSE => {
            if frame.len() < 5 {
                return None;
            }
            let fh = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
            let mut reply = Vec::new();
            match handles.get(&fh) {
                Some(handle) if handle.owner_service_id == sender_service_id => {
                    let _ = handles.remove(&fh);
                    reply.push(1);
                }
                Some(_) => {
                    debug_print("vfsd: access denied\n");
                    reply.push(0);
                }
                None => {
                    reply.push(0);
                }
            }
            reply
        }
        OPCODE_READDIR => {
            let (reply, entries) = namespace.read_dir(&frame[1..], pkg_scratch);
            if let Some(count) = entries {
                debug_print(&format!("vfsd: readdir ok (mount=/packages entries={count})\n"));
            }
            reply
        }
        _ => return None,
    };
    Some(reply)
}

pub(crate) fn debug_print(_s: &str) {
    #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
    let _ = nexus_abi::debug_write(_s.as_bytes());
}

// raw UART helper removed in favor of debug_write syscall

pub(crate) fn map_namespace_error(err: SandboxError) -> Error {
    #[cfg(all(nexus_env = "os", feature = "os-lite"))]
    {
        let _ = err;
        return Error::InvalidPath;
    }
    #[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
    match err {
        SandboxError::InvalidPath | SandboxError::Traversal | SandboxError::OutOfNamespace => {
            Error::InvalidPath
        }
        _ => Error::Transport,
    }
}
