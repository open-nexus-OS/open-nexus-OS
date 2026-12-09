// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the OS-side VFS client — request frames over kernel IPC, and the
//! zero-copy read (`OP_READ_VMO`, RFC-0072 Phase 3 / RFC-0097).
//!
//! The splice is the reason this is its own file: a bulk read is not "a call
//! that returns bytes". The caller creates the VMO, moves it to vfsd, and waits
//! for the header that the authority who verified the bytes writes LAST. The
//! payload never passes through a reply frame, and — with `read_vmo_sample` —
//! need never pass through the caller's heap either.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU (`SELFTEST: vfs splice roundtrip ok`, `SELFTEST: pkgimg vmo ok`)

use alloc::{format, vec::Vec};

use super::{Error, Result};
use nexus_ipc::{Client as _, KernelClient, Wait};

/// OS backend forwarding requests to the kernel IPC channel.
pub struct Client {
    ipc: KernelClient,
    /// The splice read's reply channel, minted on first use.
    reply: core::cell::Cell<Option<nexus_ipc::SlotPair>>,
}

impl Client {
    pub fn new() -> Result<Self> {
        // Route to the vfsd service (init-lite responder).
        let ipc = KernelClient::new_for("vfsd").map_err(map_ipc_error)?;
        Ok(Self { ipc, reply: core::cell::Cell::new(None) })
    }

    pub fn call(&self, frame: Vec<u8>) -> Result<Vec<u8>> {
        if let Err(err) = self.ipc.send(&frame, Wait::Blocking) {
            return Err(map_ipc_error(err));
        }
        self.ipc.recv(Wait::Blocking).map_err(map_ipc_error)
    }

    /// Zero-copy read: create a `cap`-byte VMO, CAP_MOVE a clone to vfsd
    /// with the `OP_READ_VMO` request, then wait for the header the writing
    /// authority releases into it (payload-first, header-last) and copy the
    /// bytes back. The copy is the convenience, not the mechanism — see
    /// [`read_vmo_sample`](Self::read_vmo_sample) for an entry too big to
    /// land in the caller's heap.
    pub fn read_vmo(&self, path: &str, cap: usize) -> Result<Vec<u8>> {
        let (vmo, len) = self.splice_into_vmo(path, cap)?;
        let mut out = alloc::vec![0u8; len];
        let ok = out.is_empty()
            || nexus_abi::vmo_read(vmo, nexus_vfs_types::SPLICE_DATA_OFFSET, &mut out).is_ok();
        let _ = nexus_abi::cap_close(vmo);
        if ok {
            Ok(out)
        } else {
            Err(Error::Ipc("splice payload read".into()))
        }
    }

    /// Splices and reports the length, copying out only `sample`.
    pub fn read_vmo_sample(&self, path: &str, cap: usize, sample: &mut [u8]) -> Result<usize> {
        let (vmo, len) = self.splice_into_vmo(path, cap)?;
        let take = core::cmp::min(sample.len(), len);
        let ok = take == 0
            || nexus_abi::vmo_read(vmo, nexus_vfs_types::SPLICE_DATA_OFFSET, &mut sample[..take])
                .is_ok();
        let _ = nexus_abi::cap_close(vmo);
        if ok {
            Ok(len)
        } else {
            Err(Error::Ipc("splice payload read".into()))
        }
    }

    /// The splice itself: ARM a fresh VMO at vfsd, then ask with a call that moves our reply
    /// cap; vfsd fills the VMO (payload first, header last) and answers with the header — the
    /// answer or vfsd's death ends the wait, nothing polls (TASK-0370 P0). Returns the VMO
    /// (still open) and the payload length.
    fn splice_into_vmo(&self, path: &str, cap: usize) -> Result<(u32, usize)> {
        use nexus_vfs_types::{
            decode_splice_header, encode_read_vmo_request, fileops::OP_ARM_VMO, VfsError,
            OP_READ_VMO, SPLICE_HEADER_LEN,
        };
        let payload = encode_read_vmo_request(path).ok_or(Error::InvalidPath)?;
        let mut frame = Vec::with_capacity(1 + payload.len());
        frame.push(OP_READ_VMO);
        frame.extend_from_slice(&payload);
        let reply = self.reply_channel()?;
        let vmo = nexus_abi::vmo_create(cap).map_err(|_| Error::Unsupported)?;
        let Ok(clone) = nexus_abi::cap_clone(vmo) else {
            let _ = nexus_abi::cap_close(vmo);
            return Err(Error::Unsupported);
        };
        // The arm's moved cap is the VMO (data); CAP_MOVE consumes `clone` on success.
        let send_slot = self.ipc.slots().0;
        if let Err(err) = nexus_ipc::exchange::send_with_cap(send_slot, &[OP_ARM_VMO], clone) {
            let _ = nexus_abi::cap_close(clone);
            let _ = nexus_abi::cap_close(vmo);
            return Err(map_ipc_error(err));
        }
        let mut hdr = [0u8; SPLICE_HEADER_LEN];
        let answered = nexus_ipc::exchange::call_into(send_slot, reply, &frame, &mut hdr);
        let decoded = match answered {
            Ok(n) if n == SPLICE_HEADER_LEN => decode_splice_header(&hdr),
            Ok(_) => None,
            Err(err) => {
                let _ = nexus_abi::cap_close(vmo);
                return Err(map_ipc_error(err));
            }
        };
        let Some((status, len)) = decoded else {
            let _ = nexus_abi::cap_close(vmo);
            return Err(Error::Ipc("splice answer malformed".into()));
        };
        if status != nexus_vfs_types::CODE_OK {
            let _ = nexus_abi::cap_close(vmo);
            return Err(Error::Vfs(VfsError::from_code(status).unwrap_or(VfsError::Io)));
        }
        Ok((vmo, len as usize))
    }

    /// The reply channel a splice is answered on: minted at the first splice (init's
    /// `@mint-pair`, identity-gated) and kept for the client's lifetime.
    fn reply_channel(&self) -> Result<nexus_ipc::SlotPair> {
        if let Some(reply) = self.reply.get() {
            return Ok(reply);
        }
        let minted =
            nexus_ipc::exchange::mint_reply_channel(nexus_ipc::route::NonceMismatchBudget::new(64))
                .ok_or(Error::Unsupported)?;
        self.reply.set(Some(minted));
        Ok(minted)
    }
}

fn map_ipc_error(err: nexus_ipc::IpcError) -> Error {
    match err {
        nexus_ipc::IpcError::Unsupported => Error::Unsupported,
        other => Error::Ipc(format!("{other:?}")),
    }
}
