// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `DataStore` — owns a virtio-blk device, mounts/formats an nxfs
//! container, and answers the `/data` provider protocol frames. Paths arrive
//! mount-relative (vfsd strips `/data`), so the store operates on absolute
//! nxfs paths. Never fakes success: an unmounted container answers EIO.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0293)
//! API_STABILITY: Unstable

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use nexus_vfs_types::fileops::{
    self, OP_COPY, OP_CREATE, OP_MKDIR, OP_READ, OP_READDIR, OP_REMOVE, OP_RENAME, OP_STAT,
    OP_WRITE_TEXT,
};
use nexus_vfs_types::{FileKind, VfsError};
use nxfs::{MkfsOptions, Nxfs};
use storage::remote_blk::RemoteBlockDevice;

/// Fixed container UUID for dev images (the engine takes no RNG).
const CONTAINER_UUID: [u8; 16] = *b"nexus-data-vol01";
/// The nxfs container IS the user's home: vfsd routes every non-`pkg:/` path
/// here, so paths already arrive home-absolute (`/`, `/Bilder`, …). Standard
/// OS-like top-level folders replace the old `/data` mount (no `/data` prefix).
const HOME_ROOT: &str = "/";

/// Normalises a home path to an absolute nxfs path (root = `/`). Paths arrive
/// home-absolute from vfsd; an empty path is the home root.
fn to_nxfs_path(path: &str) -> String {
    if path.is_empty() {
        String::from(HOME_ROOT)
    } else {
        String::from(path)
    }
}

fn mark(line: &str) {
    let _ = nexus_abi::debug_write(line.as_bytes());
    let _ = nexus_abi::debug_write(b"\n");
}

/// The mounted user-data store.
pub struct DataStore {
    fs: Nxfs<RemoteBlockDevice>,
}

impl DataStore {
    /// Acquires the device and mounts (or formats) the nxfs container. Returns
    /// `None` if the MMIO cap is not yet granted or the device is unusable —
    /// the caller retries (the grant may land after the server endpoint).
    pub fn acquire() -> Option<Self> {
        // TASK-0315: the device left this process — the DATA partition
        // arrives over the blockproto plane (blkd owns the queue).
        // A `None` keeps the caller's bounded retry (blkd may still
        // be attaching).
        let device = match crate::route_os::attach_data_partition() {
            Some(device) => device,
            None => {
                mark("nxfsd: data partition not attachable yet");
                return None;
            }
        };
        mark("nxfsd: data partition attached, mount/format");
        let opts = MkfsOptions { uuid: CONTAINER_UUID, journal_blocks: 64 };
        match Nxfs::open_or_format(device, opts) {
            Ok(fs) => {
                let fresh = fs.formatted_fresh;
                if fs.replay_discarded_tail {
                    mark("nxfsd: mounted home (rw, recovered)");
                } else {
                    mark("nxfsd: mounted home (rw, clean)");
                }
                let mut store = Self { fs };
                if fresh {
                    store.seed_first_run();
                }
                store.seed_pictures();
                Some(store)
            }
            Err(_) => {
                mark("nxfsd: open/format FAIL");
                None
            }
        }
    }

    /// Seeds a blank container with the standard OS-like home layout — the
    /// localized top-level folders every desktop ships (`/Bilder`, `/Videos`,
    /// …) plus example media in `/Bilder`, so a fresh home has real content and
    /// the file-type icon pipeline (TASK-0294) has varied entries to render.
    /// Best-effort: a failed entry is skipped, never fatal. Only on fresh mkfs.
    fn seed_first_run(&mut self) {
        // Top-level home folders (folder NAMES are stable identifiers; the UI
        // localizes their DISPLAY via the sidebar/breadcrumb, RFC-0073).
        let dirs = ["/Bilder", "/Videos", "/Audio", "/Dokumente", "/Downloads", "/Papierkorb"];
        // Example media in /Bilder beside the pictures (`seed_pictures`): stand-ins of other
        // types, a magic and padding — realistic KB-range sizes, a short write run.
        let files: &[(&str, &[u8], usize)] = &[
            ("/Bilder/VID_20260514.mp4", b"\x00\x00\x00\x18ftyp", 4000),
            ("/Bilder/Reisekosten.xlsx", b"PK\x03\x04", 284),
        ];
        let mut n = 0u32;
        for dir in dirs {
            if self.fs.mkdir(dir).is_ok() {
                n += 1;
            }
        }
        for (path, magic, size) in files {
            if self.fs.create(path).is_ok() {
                let content = padded_content(magic, *size);
                let _ = self.fs.write(path, 0, &content);
                n += 1;
            }
        }
        let mut line = String::from("nxfsd: seeded home layout (n=");
        push_u32(&mut line, n);
        line.push(')');
        mark(&line);
    }

    /// The home's example pictures (`crate::seed::lay_out`), and the line when it ran.
    fn seed_pictures(&mut self) {
        if let Some(written) = crate::seed::lay_out(&mut self.fs) {
            let mut line = String::from("nxfsd: home pictures (n=");
            push_u32(&mut line, written);
            line.push(')');
            mark(&line);
        }
    }

    /// Answers one `/data` provider frame (opcode + mount-relative payload).
    pub fn handle(&mut self, frame: &[u8]) -> Vec<u8> {
        let Some((&opcode, payload)) = frame.split_first() else {
            return status_reply(VfsError::Invalid);
        };
        match opcode {
            OP_STAT => self.handle_stat(payload),
            OP_READ => self.handle_read(payload),
            OP_READDIR => self.handle_readdir(payload),
            OP_MKDIR => run_write(self.fs.mkdir(&decode_path(payload))),
            OP_CREATE => run_write(self.fs.create(&decode_path(payload))),
            OP_REMOVE => run_write(self.fs.remove(&decode_path(payload))),
            OP_WRITE_TEXT => match fileops::decode_write_text(payload) {
                Some((path, text)) => self.write_content(path, text.as_bytes()),
                None => status_reply(VfsError::Invalid),
            },
            OP_RENAME => match fileops::decode_rename(payload) {
                Some((from, to)) => {
                    run_write(self.fs.rename(&to_nxfs_path(&from), &to_nxfs_path(&to)))
                }
                None => status_reply(VfsError::Invalid),
            },
            // Copy = read source + create dest + write (same (from, to) codec
            // as rename). Bounded by the engine's file cap; a directory source
            // fails honestly (IsDir), never a silent partial copy.
            OP_COPY => match fileops::decode_rename(payload) {
                Some((from, to)) => {
                    const COPY_MAX: usize = 4 * 1024 * 1024;
                    match self.fs.read(&to_nxfs_path(&from), 0, COPY_MAX) {
                        Ok(bytes) => {
                            let to_path = to_nxfs_path(&to);
                            run_write(
                                self.fs
                                    .create(&to_path)
                                    .and_then(|()| self.fs.write(&to_path, 0, &bytes)),
                            )
                        }
                        Err(err) => status_reply(err.to_vfs()),
                    }
                }
                None => status_reply(VfsError::Invalid),
            },
            _ => status_reply(VfsError::Unsupported),
        }
    }

    /// Writes `data` as `path`'s content at offset 0 — ONE nxfs transaction;
    /// the file must exist — and answers the RFC-0072 status reply (the
    /// inline `writeText` path).
    pub fn write_content(&mut self, path: &str, data: &[u8]) -> Vec<u8> {
        run_write(self.fs.write(&to_nxfs_path(path), 0, data))
    }

    /// [`Self::write_content`] for `len` bytes this process does not hold:
    /// `pull(at, out)` fills `out` with content bytes `[at, at + out.len())`,
    /// each piece straight into the engine's working buffer, and returns
    /// `false` when it cannot — the write then aborts before anything
    /// commits and answers `Io`. Still ONE nxfs transaction whatever `len`
    /// is: vfsd pulls an `OP_WRITE_VMO` out of the client's VMO this way
    /// (TASK-0068), and no allocation scales with `len`.
    pub fn write_content_from(
        &mut self,
        path: &str,
        len: u64,
        pull: &mut dyn FnMut(u64, &mut [u8]) -> bool,
    ) -> Vec<u8> {
        run_write(self.fs.write_from(&to_nxfs_path(path), 0, len, &mut |at, out| {
            if pull(at, out) {
                Ok(())
            } else {
                Err(nxfs::NxfsError::Io)
            }
        }))
    }

    fn handle_stat(&self, payload: &[u8]) -> Vec<u8> {
        let path = decode_path(payload);
        match self.fs.stat(&path) {
            Ok((kind, size)) => {
                let kind_u16: u16 = if kind == FileKind::Dir { 1 } else { 0 };
                let mut out = Vec::with_capacity(11);
                out.push(1);
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&kind_u16.to_le_bytes());
                out
            }
            Err(_) => alloc::vec![0u8],
        }
    }

    /// File size for the splice bounds check (TASK-0179 streaming plane).
    pub fn stat_size(&self, path: &str) -> core::result::Result<u64, VfsError> {
        let (kind, size) = self.fs.stat(&to_nxfs_path(path)).map_err(|err| err.to_vfs())?;
        if kind != nexus_vfs_types::FileKind::File {
            return Err(VfsError::IsDir);
        }
        Ok(size)
    }

    /// One bounded window of file bytes into a CALLER-OWNED buffer
    /// (TASK-0179). Allocation-free by contract: the nxfs engine walks only
    /// the touched extents and copies straight into `buf`. A per-window
    /// `Vec` here would be one large allocation per window (a 19 MB
    /// container = 290 windows) — when the heap never freed, that exact
    /// shape killed vfsd once; do not reintroduce it.
    pub fn read_window(
        &self,
        path: &str,
        offset: u64,
        buf: &mut [u8],
    ) -> core::result::Result<usize, VfsError> {
        self.fs.read_into(&to_nxfs_path(path), offset, buf).map_err(|err| err.to_vfs())
    }

    fn handle_read(&self, payload: &[u8]) -> Vec<u8> {
        let path = decode_path(payload);
        match self.fs.read(&path, 0, fileops::MAX_INLINE_TEXT) {
            Ok(bytes) => {
                let mut out = Vec::with_capacity(2 + bytes.len());
                out.extend_from_slice(&nexus_vfs_types::CODE_OK.to_le_bytes());
                out.extend_from_slice(&bytes);
                out
            }
            Err(err) => status_reply(err.to_vfs()),
        }
    }

    fn handle_readdir(&self, payload: &[u8]) -> Vec<u8> {
        let request = match nexus_vfs_types::decode_readdir_request(payload) {
            Ok(request) => request,
            Err(err) => return nexus_vfs_types::encode_readdir_error(err),
        };
        let path = to_nxfs_path(&request.path);
        match self.fs.read_dir(&path, request.cursor, request.limit) {
            Ok(page) => nexus_vfs_types::encode_readdir_page(&page)
                .unwrap_or_else(nexus_vfs_types::encode_readdir_error),
            Err(err) => nexus_vfs_types::encode_readdir_error(err.to_vfs()),
        }
    }
}

/// An error readdir page for the unmounted-container path.
pub fn readdir_unavailable() -> Vec<u8> {
    nexus_vfs_types::encode_readdir_error(VfsError::Io)
}

/// A stat "not found" reply for the unmounted-container path.
pub fn stat_unavailable() -> Vec<u8> {
    alloc::vec![0u8]
}

/// A status reply for a write op when the container is unmounted.
pub fn write_unavailable() -> Vec<u8> {
    status_reply(VfsError::Io)
}

fn run_write(result: nxfs::Result<()>) -> Vec<u8> {
    match result {
        Ok(()) => fileops::encode_status_reply(nexus_vfs_types::CODE_OK),
        Err(err) => status_reply(err.to_vfs()),
    }
}

fn status_reply(err: VfsError) -> Vec<u8> {
    fileops::encode_status_reply(err.code())
}

fn decode_path(payload: &[u8]) -> String {
    to_nxfs_path(core::str::from_utf8(payload).unwrap_or(""))
}

/// Builds `size`-byte demo content: a type magic prefix padded with a repeating
/// pattern, so a seeded file reports a realistic size without shipping real
/// media. Bounded by `size` (kept small — a short write run per file).
fn padded_content(magic: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(magic);
    out.resize(size.max(magic.len()), b'.');
    out
}

/// Appends a decimal `u32` to a string (no `format!` in the mount hot path).
fn push_u32(out: &mut String, mut value: u32) {
    if value == 0 {
        out.push('0');
        return;
    }
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    while value > 0 {
        i -= 1;
        digits[i] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    out.push_str(core::str::from_utf8(&digits[i..]).unwrap_or("?"));
}
