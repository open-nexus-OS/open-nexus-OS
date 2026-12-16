// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which device rngd's window is (ADR-0108 §2, arch decision 6.1). init grants ONE
//! window as the rng plane — the virtio-rng transport, else the SoC TRNG's node — and pins the
//! read-only tree; rngd learns which from the tree, never by probing: the enabled node whose
//! `reg` lies in the window's page names the kind, and for the TRNG the data block's in-page
//! offset (0x800 on the board) and the node's path (socd brings it up by path). Pure over
//! `nexus-fdt`: host-tested against the board and QEMU goldens.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/device.rs

use nexus_fdt::Fdt;

/// The compatible of a virtio transport (QEMU's virtio-rng sits behind one).
pub const VIRTIO_MMIO: &str = "virtio,mmio";
/// The page the window is granted in.
pub const PAGE: u64 = 0x1000;
/// The longest node path rngd hands to socd.
pub const PATH_MAX: usize = 96;

/// A node's path, copied out of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodePath {
    bytes: [u8; PATH_MAX],
    len: usize,
}

impl NodePath {
    /// The path as text.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// What the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// A virtio-mmio transport (virtio-rng reads it itself, verifying magic and device id).
    Virtio,
    /// The SoC TRNG: its registers start `offset` bytes into the window; socd brings `path` up.
    Trng { offset: usize, path: NodePath },
}

/// Why the tree named no device for the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceError {
    /// The bytes are not a tree.
    Tree,
    /// No enabled TRNG or virtio node lies in the window's page.
    NoNode,
    /// The node's registers do not lie inside the window, or its path does not fit.
    Window,
}

/// The device behind the window at physical `base`, `len` bytes long, from the tree in `dtb`;
/// `trng` lists the TRNG compatibles rngd drives.
pub fn choose(dtb: &[u8], base: u64, len: u64, trng: &[&str]) -> Result<Choice, ChoiceError> {
    let fdt = Fdt::new(dtb).map_err(|_| ChoiceError::Tree)?;
    let page = base & !(PAGE - 1);
    for node in fdt.all_nodes() {
        let is_trng = trng.iter().any(|c| node.is_compatible(c));
        if !(is_trng || node.is_compatible(VIRTIO_MMIO)) || !node.is_enabled() {
            continue;
        }
        let Ok(Some(reg)) = node.reg(0) else {
            continue;
        };
        if reg.addr & !(PAGE - 1) != page {
            continue;
        }
        if !is_trng {
            return Ok(Choice::Virtio);
        }
        let offset = reg.addr.checked_sub(base).ok_or(ChoiceError::Window)?;
        let end = offset.checked_add(reg.size).ok_or(ChoiceError::Window)?;
        if reg.size == 0 || end > len {
            return Err(ChoiceError::Window);
        }
        let offset = usize::try_from(offset).map_err(|_| ChoiceError::Window)?;
        let mut bytes = [0u8; PATH_MAX];
        let len = node.path_into(&mut bytes).map(str::len).ok_or(ChoiceError::Window)?;
        return Ok(Choice::Trng { offset, path: NodePath { bytes, len } });
    }
    Err(ChoiceError::NoNode)
}
