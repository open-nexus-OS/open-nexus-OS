// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's source on the OS (ADR-0108 §2, arch decision 6.1): which device the window
//! in `DEVICE_MMIO_SLOT` is — from the tree alias (`device::choose`), never by probing — and
//! the source over it: virtio-rng's own bounded read (untouched, it verifies magic and device
//! id itself), or the SoC TRNG after socd brought its node up (clock, reset), its block mapped
//! at the in-page offset the tree's `reg` names. Nothing here formats a byte.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the choice is host-tested (tests/device.rs); the bind by the QEMU lane
//!   (virtio) and the board cycle (`rngd: trng up (startup ok)`)

use nexus_abi::{CapQuery, MmioWindow};
use nexus_driverkit::Mmio;
use nexus_service_topology::{slots, DEVICE_MMIO_SLOT};
use nexus_wire::soc;

use crate::device::{self, Choice};
use crate::secret::wipe;
use crate::source::{Pull, Source, SourceFailure, TrngSource, RAW_BLOCK};

/// `CapQuery::kind_tag` of a device window.
const KIND_DEVICE_MMIO: u32 = 2;
/// The TRNG's registers rngd touches: up to and including the seed word.
const TRNG_SPAN: usize = trng_mmio::SEED + 4;
/// The nonce of rngd's one socd request (its reply inbox names it).
const NONCE_TRNG: u32 = 0x0D01;
/// virtio-rng: a failed read is retried this often before the source fails.
const VIRTIO_READ_TRIES: u32 = 3;
/// virtio-rng: the device's own completion bound already ran inside the failed read; the next
/// attempt follows after one more of its polls.
const VIRTIO_RETRY_NS: u64 = 1_000_000;

/// Which kind of device the source is (it names rngd's lines).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Trng,
    Virtio,
}

/// Why no source was bound.
pub(super) enum BindStop {
    /// No window or no tree: init grants both before rngd runs, so this machine has no source.
    NotGranted,
    /// The tree or the device refused: the one line to print, then rngd stays not ready.
    Fail(&'static str),
}

/// virtio-rng behind the window, read through its own bounded path.
pub(super) struct VirtioSource {
    fails: u32,
}

impl Source for VirtioSource {
    fn claimed_bits_per_byte(&self) -> u32 {
        8
    }

    fn poll(&mut self, out: &mut [u8; RAW_BLOCK]) -> Pull {
        match rng_virtio::read_entropy_via_virtio_mmio(DEVICE_MMIO_SLOT, 1, RAW_BLOCK) {
            Ok(mut bytes) => {
                let n = bytes.len().min(RAW_BLOCK);
                out[..n].copy_from_slice(&bytes[..n]);
                wipe(&mut bytes);
                self.fails = 0;
                if n == 0 {
                    return Pull::Wait { ns: VIRTIO_RETRY_NS };
                }
                Pull::Raw(n)
            }
            Err(_) => {
                self.fails += 1;
                if self.fails >= VIRTIO_READ_TRIES {
                    return Pull::Failed(SourceFailure::Read);
                }
                Pull::Wait { ns: VIRTIO_RETRY_NS }
            }
        }
    }
}

/// The source rngd runs.
pub(super) enum OsSource {
    Trng(TrngSource<Mmio>),
    Virtio(VirtioSource),
}

impl Source for OsSource {
    fn claimed_bits_per_byte(&self) -> u32 {
        match self {
            OsSource::Trng(s) => s.claimed_bits_per_byte(),
            OsSource::Virtio(s) => s.claimed_bits_per_byte(),
        }
    }

    fn poll(&mut self, out: &mut [u8; RAW_BLOCK]) -> Pull {
        match self {
            OsSource::Trng(s) => s.poll(out),
            OsSource::Virtio(s) => s.poll(out),
        }
    }

    fn pause(&mut self) {
        match self {
            OsSource::Trng(s) => s.pause(),
            OsSource::Virtio(s) => s.pause(),
        }
    }
}

/// The source behind the window, once the window and the tree are granted. `tree` caches the
/// mapped tree across attempts (each map is a new mapping).
pub(super) fn bind(tree: &mut Option<&'static [u8]>) -> Result<(OsSource, Kind), BindStop> {
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(DEVICE_MMIO_SLOT, &mut info).is_err()
        || info.kind_tag != KIND_DEVICE_MMIO
    {
        return Err(BindStop::NotGranted);
    }
    if tree.is_none() {
        *tree = nexus_abi::device_tree::map_read_only(slots::rngd::DEVICE_TREE);
    }
    let Some(dtb) = *tree else {
        return Err(BindStop::NotGranted);
    };
    match device::choose(dtb, info.base, info.len, slots::rngd::TRNG_COMPATIBLES) {
        Ok(Choice::Virtio) => Ok((OsSource::Virtio(VirtioSource { fails: 0 }), Kind::Virtio)),
        Ok(Choice::Trng { offset, path }) => bind_trng(&info, offset, path.as_str()),
        Err(_) => Err(BindStop::Fail("rngd: FAIL (the tree names no source at the window)")),
    }
}

/// socd brings the TRNG's node up, then its block is mapped at `offset` in the window.
fn bind_trng(info: &CapQuery, offset: usize, path: &str) -> Result<(OsSource, Kind), BindStop> {
    let reply =
        nexus_ipc::socd::bring_up(slots::rngd::SOCD.send, slots::rngd::REPLY, path, NONCE_TRNG);
    if !matches!(reply, Ok(r) if matches!(r.status, soc::STATUS_OK | soc::STATUS_NOT_NEEDED)) {
        return Err(BindStop::Fail("rngd: trng FAIL (soc glue)"));
    }
    let len = usize::try_from(info.len).map_err(|_| BindStop::Fail("rngd: trng FAIL (window)"))?;
    let window = MmioWindow::map(DEVICE_MMIO_SLOT, 0, len)
        .map_err(|_| BindStop::Fail("rngd: trng FAIL (map)"))?;
    let block =
        window.window(offset, TRNG_SPAN).ok_or(BindStop::Fail("rngd: trng FAIL (window)"))?;
    // The seed the block is started with: a clock value — not entropy, counted as none.
    let seed = nexus_abi::nsec().unwrap_or(0) as u32;
    Ok((OsSource::Trng(TrngSource::new(Mmio::new(block), seed)), Kind::Trng))
}
