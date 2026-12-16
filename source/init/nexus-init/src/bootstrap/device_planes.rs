// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The device planes' grants (RFC-0098 C3): every window and interrupt line init read
//! from the device tree — or from a PCI function the ECAM plan placed — goes to the one service
//! that owns it, policy-checked; a plane the machine lacks is named absent and its owner runs
//! without a window (the board has no virtio-net, virtio-rng or virtio-gpu; TASK-0260B P3:
//! `init` died on the first of them). The ONE disk (ADR-0044: blk[0]) went in the core plane; a
//! second blk device is nobody's — `/data` is a partition on the one disk. Split out of the
//! orchestrator under the module-size ratchet when the USB plane joined (TASK-0328 U1).
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Internal
//! TEST_COVERAGE: every QEMU lane (`init: <plane> none`, the owners' markers) and the board lanes

use crate::bootstrap::core_plane::{
    grant_display_plane, grant_mmio_with_wait, GrantStats, UsbPlane,
};
use crate::bootstrap::device_tree::VirtioDevices;
use crate::bootstrap::diag::iw;
use crate::bootstrap::route_provision::grant_rtc_mmio_to_timed;
use crate::os_payload::*;
use crate::service_topology::ServiceId;

/// The services the device planes go to.
pub(crate) struct PlaneOwners {
    /// The net plane's owner (RFC-0105 §1): the NIC's driver process — the stack holds no device.
    pub virtionetd: u32,
    /// The board MAC's driver (TASK-0138), when the image carries it.
    pub emacd: Option<u32>,
    /// The I2C controller's owner (RFC-0130), when the image carries it.
    pub i2cd: Option<u32>,
    pub rngd: u32,
    pub timed: u32,
    pub gpud: u32,
    pub hidrawd: u32,
    pub xhcid: u32,
    pub selftest: u32,
}

impl PlaneOwners {
    /// The owners among the spawned services: the fleet's must be there; the board drivers may be
    /// missing from an image (their devices are then nobody's, and one line says so).
    pub(crate) fn find(ctrls: &[crate::bootstrap::types::CtrlChannel]) -> Result<Self> {
        use crate::bootstrap::spawn::find_pid;
        let pid = |name| find_pid(ctrls, name).ok_or(InitError::MissingElf);
        Ok(Self {
            virtionetd: pid("virtionetd")?,
            emacd: find_pid(ctrls, "emacd"),
            i2cd: find_pid(ctrls, "i2cd"),
            rngd: pid("rngd")?,
            timed: pid("timed")?,
            gpud: pid("gpud")?,
            hidrawd: pid("hidrawd")?,
            xhcid: pid("xhcid")?,
            selftest: pid("selftest-client")?,
        })
    }
}

/// Every device plane to its owner, in the order the orchestrator granted them.
pub(crate) fn grant_device_planes(
    stats: &GrantStats,
    pol_route: (u32, u32),
    o: &PlaneOwners,
    devices: &VirtioDevices,
    usb: Option<UsbPlane>,
    (init_wire, init_fold): (&mut nexus_event::SpanTally, bool),
) -> Result<()> {
    match devices.net {
        Some(net) => grant_mmio_with_wait(
            stats,
            pol_route,
            o.virtionetd,
            "virtionetd",
            "device.mmio.net",
            net,
            DEVICE_MMIO_CAP_SLOT,
        )?,
        None => debug_write_bytes(b"init: net plane none (no device in the tree)\n"),
    }
    // TASK-0138: the board's MAC to emacd (the same class: the tree binds one net driver per
    // device), its I2C controller to i2cd (RFC-0130). A device whose driver the image lacks is
    // nobody's.
    for (window, owner, name, class) in [
        (devices.emac, o.emacd, "emacd", "device.mmio.net"),
        (devices.i2c, o.i2cd, "i2cd", "device.mmio.i2c"),
    ] {
        match (window, owner) {
            (Some(window), Some(pid)) => grant_mmio_with_wait(
                stats,
                pol_route,
                pid,
                name,
                class,
                window,
                DEVICE_MMIO_CAP_SLOT,
            )?,
            (Some(_), None) => crate::bootstrap::diag::emit_marker_atomic(
                &[b"init: ", name.as_bytes(), b" not in the image (its device stays unused)"],
                None,
            ),
            (None, _) => {}
        }
    }
    match devices.rng {
        Some(rng) => grant_mmio_with_wait(
            stats,
            pol_route,
            o.rngd,
            "rngd",
            "device.mmio.rng",
            rng,
            DEVICE_MMIO_CAP_SLOT,
        )?,
        None => debug_write_bytes(b"init: rng plane none (no device in the tree)\n"),
    }
    grant_rtc_mmio_to_timed(o.timed, pol_route.0, pol_route.1)?;
    match devices.gpu {
        Some(gpu) => grant_mmio_with_wait(
            stats,
            pol_route,
            o.gpud,
            "gpud",
            "device.mmio.gpu",
            gpu,
            DEVICE_MMIO_CAP_SLOT,
        )?,
        None => debug_write_bytes(b"init: gpu plane none (no device in the tree)\n"),
    }
    grant_display_plane(stats, pol_route, o.gpud)?;
    // RFC-0105 §3 rule 2: `device.mmio.net` belongs to the NIC's driver and to nothing else —
    // the harness's second grant of the same window is gone.

    // The tree, read-only: the harness reads its boot mode and profile there; gpud, the display-
    // mode authority, the lane's display-mode request (RFC-0098 C7).
    let board = |pid: Option<u32>, svc, subject| pid.map(|pid| (pid, svc, subject));
    for (pid, svc, subject) in [
        Some((o.selftest, ServiceId::SelftestClient, "init:selftest-client")),
        Some((o.gpud, ServiceId::Gpud, "init:gpud")),
        // TASK-0328 U3: the USB host reads its node and the on-board hub's for socd.
        Some((o.xhcid, ServiceId::Xhcid, "init:xhcid")),
        // TASK-0194 P1: rngd finds which node its window is (virtio-rng or the SoC TRNG).
        Some((o.rngd, ServiceId::Rngd, "init:rngd")),
        // TASK-0138: the MAC's node, its PHY and MAC cell; the I2C controller and its devices.
        board(o.emacd, ServiceId::Emacd, "init:emacd"),
        board(o.i2cd, ServiceId::I2cd, "init:i2cd"),
    ]
    .into_iter()
    .flatten()
    {
        let (tree, slot) =
            (crate::service_topology::NamedSlot::DeviceTree, nexus_abi::INIT_DEVICE_TREE_SLOT);
        let pinned = crate::bootstrap::declared_slots::pin_named(pid, svc, tree, slot, Rights::MAP);
        if pinned.is_some() && iw(init_wire, init_fold, subject) {
            let svc_name = subject.trim_start_matches("init:").as_bytes();
            let line: [&[u8]; 2] = [b"init: device tree grant ok svc=", svc_name];
            crate::bootstrap::diag::emit_marker_atomic(&line, None);
        }
    }

    for (idx, input) in devices.input.iter().copied().enumerate() {
        if let Some(input) = input {
            grant_mmio_with_wait(
                stats,
                pol_route,
                o.hidrawd,
                "hidrawd",
                "device.mmio.input",
                input,
                INPUT_MMIO_CAP_SLOT_BASE + u32::try_from(idx).unwrap_or(0),
            )?;
        }
    }

    // TASK-0328 U1 (RFC-0099): the USB plane — the one host controller to its one owner, then
    // bus mastering for a PCI function (the grant turns it on, for that function only).
    match usb {
        Some(usb) => {
            grant_mmio_with_wait(
                stats,
                pol_route,
                o.xhcid,
                "xhcid",
                "device.mmio.usb",
                usb.window,
                DEVICE_MMIO_CAP_SLOT,
            )?;
            if let Some(function) = usb.pci {
                if let Err(reason) = crate::bootstrap::pci::enable_bus_master(function) {
                    crate::bootstrap::diag::emit_marker_atomic(
                        &[b"init: usb bus master FAIL (", reason.as_bytes(), b")"],
                        None,
                    );
                }
            }
            // TASK-0328 U3: the board's USB 2.0 PHY window, read by xhcid (the stock words
            // compared on the first cycle), under the same class.
            for (phy, slot) in [
                (usb.phy, crate::service_topology::slots::xhcid::PHY),
                (usb.ss_phy, crate::service_topology::slots::xhcid::SS_PHY),
            ] {
                if let Some(phy) = phy {
                    grant_mmio_with_wait(
                        stats,
                        pol_route,
                        o.xhcid,
                        "xhcid",
                        "device.mmio.usb",
                        phy,
                        slot,
                    )?;
                }
            }
        }
        None => debug_write_bytes(b"init: usb plane none (no host controller)\n"),
    }
    Ok(())
}
