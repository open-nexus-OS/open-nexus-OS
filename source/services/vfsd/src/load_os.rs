// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

//! CONTEXT: vfsd's `OP_LOAD` (RFC-0123 §4) — a whole home file as a memory object, its
//! arrival an event. The request moves the SEND half of an endpoint the caller waits on
//! anyway; vfsd makes an object of the file's size, streams the file into it from offset 0
//! through the service's one window (no buffer per request) and answers on that endpoint,
//! moving the object with the answer. The caller polls nothing and waits in no call — an
//! app's UI thread asks for a picture's bytes and goes on with its frame. The answer never
//! waits either: a caller whose queue is full or gone loses it, and the object with it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: wire codec (vfs-types `load.rs`, `test_reject_*`); this glue by the QEMU
//!   marker `SELFTEST: picture decode ok`
//! RFC: docs/rfcs/RFC-0123-pictures-own-decoders-decoded-to-the-size-shown-beside-the-ui-thread.md

extern crate alloc;

use alloc::format;

use nexus_ipc::ReplyCap;
use nexus_vfs_types::{VfsError, CODE_OK, LOAD_MAX_BYTES};

use crate::os_lite::{debug_print, is_home_path};

const PAGE: usize = 4096;

/// The object holding the file at `path`, and the file's length.
fn fill(
    path: &str,
    store: &nxfsd::DataStore,
    window: &mut [u8],
) -> core::result::Result<(u32, u32), VfsError> {
    let size = store.stat_size(path)?;
    if size > LOAD_MAX_BYTES {
        return Err(VfsError::TooBig);
    }
    // An empty file is nothing to hand over as an object.
    let size = usize::try_from(size).ok().filter(|size| *size != 0).ok_or(VfsError::Invalid)?;
    let object =
        nexus_abi::vmo_create(size.div_ceil(PAGE) * PAGE).map_err(|_| VfsError::NoSpace)?;
    let mut off = 0usize;
    while off < size {
        let take = window.len().min(size - off);
        let filled = store.read_window(path, off as u64, &mut window[..take]);
        if filled != Ok(take) || nexus_abi::vmo_write(object, off, &window[..take]).is_err() {
            let _ = nexus_abi::cap_close(object);
            return Err(filled.err().unwrap_or(VfsError::Io));
        }
        off += take;
    }
    Ok((object, size as u32))
}

/// Serves one `OP_LOAD`. Without a moved endpoint there is nobody to answer.
pub(crate) fn handle_load(
    frame: &[u8],
    reply: Option<ReplyCap>,
    data: &mut Option<nxfsd::DataStore>,
    data_attempts: &mut u8,
    max_data_attempts: u8,
    window: &mut [u8],
) {
    let Some(reply) = reply else {
        debug_print("vfsd: FAIL load (no reply cap)\n");
        return;
    };
    let Some((tag, path)) = nexus_vfs_types::decode_load_request(frame) else {
        // No tag to answer under: the caller sent another protocol.
        reply.close();
        return;
    };
    if data.is_none() && *data_attempts < max_data_attempts {
        *data_attempts += 1;
        *data = nxfsd::DataStore::acquire();
    }
    let loaded = match data.as_ref() {
        _ if !is_home_path(path) => Err(VfsError::NotFound),
        Some(store) => fill(path, store, window),
        None => Err(VfsError::Io),
    };
    match loaded {
        Ok((object, len)) => {
            let answer = nexus_vfs_types::encode_load_reply(tag, CODE_OK, len);
            let sent =
                nexus_ipc::exchange::send_with_cap_nonblocking(reply.slot(), &answer, object);
            if sent.is_err() {
                // Still ours: the caller's queue was full or its endpoint is gone.
                let _ = nexus_abi::cap_close(object);
            }
            debug_print(&format!("vfsd: load (bytes={len} sent={})\n", u8::from(sent.is_ok())));
            reply.close();
        }
        Err(err) => {
            let _ = reply.reply_and_close(&nexus_vfs_types::encode_load_reply(tag, err.code(), 0));
        }
    }
}
