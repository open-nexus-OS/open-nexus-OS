#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]
// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: DSoftBus daemon entrypoint (os-lite)
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Proven via QEMU markers (TASK-0003..0005 / scripts/qemu-test.sh + tools/os2vm.sh)
//!
//! SECURITY INVARIANTS:
//! - No network capability transfer: remote proxy forwards bounded request/response bytes only.
//! - Remote proxy is deny-by-default (explicit allowlist).
//! - No secrets (keys/session material) are logged to UART.
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
extern crate alloc;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod os;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> core::result::Result<(), ()> {
    // Boot determinism (soft-real-time start): dsoftbusd is BACKGROUND — self-lower to Idle QoS so it
    // runs after the display/input critical path (Normal) and never starves the first frame.
    #[cfg(nexus_env = "os")]
    let _ = nexus_abi::task_qos_set_self(nexus_abi::QosClass::Idle);

    // dsoftbusd must NOT own MMIO; it is a client of netstackd (socket contract v2, RFC-0105
    // §2): ONE session on its declared `NET_EVENTS` pair, provisioned before the task is
    // resumed (TASK-0324 P4). Every wait below is a park on that session's socket events.
    let mut net = os::entry::open_netstack()?;
    // The logd sink on the declared leg (ask-free, TASK-0324 P7-b).
    nexus_log::configure_sink_logd(nexus_service_topology::slots::dsoftbusd::LOGD.send);

    // The interface's address: the `IF_INFO` level, then its `ADDR` edges (DHCP or the
    // declared static profile of the 2-VM harness).
    let local_ip = os::entry::resolve_local_ip(&mut net);
    let is_cross_vm = os::entry::is_cross_vm_ip(local_ip);
    if is_cross_vm {
        // Cross-VM mode (TASK-0005 / RFC-0010): real UDP datagrams + TCP sessions across two QEMU instances.
        // This path is opt-in via the 2-VM harness (socket/mcast backend) and MUST remain deterministic.
        cross_vm_main(&mut net, local_ip)?;
        return Ok(());
    }

    // Network family HOLD (tasks/milestones/hardware-network.md step N5): the single-VM
    // dual-node session is a dev-only exploration path (it talks to itself over loopback with
    // bring-up test keys, and its 62-line diagnostic vocabulary is not proof-manifest
    // contract). In a PROOF boot (the kernel's fw_cfg-derived boot mode, the same switch
    // every service folds its verdicts on) the daemon HOLDS here — declared, zero CPU, no
    // death — instead of racing the ladder's own netstackd probes. Until TASK-0324 P7 an
    // accidental 10 000-yield slot probe produced the same silence, undeclared.
    if !nexus_abi::boot_should_fold_verdicts() {
        os::entry::hold_forever(
            "dsoftbusd: single-vm session held (proof boot, network family HOLD)",
        );
    }

    // UDP discovery socket bind (Phase 1): bind to 0.0.0.0:<port>.
    let disc_port: u16 = 37_020;
    let udp = os::session::single_vm::bind_discovery_udp(&mut net, disc_port);

    let port: u16 = 34_567;
    // A bring-up failure is the network family's known red (HOLD): the daemon HOLDS instead
    // of dying — an unsupervised error exit would fail every proof boot's death accounting
    // for a lane that is on hold by decision (TASK-0324 P7).
    let Ok(transport_selection) =
        os::session::single_vm::run_single_vm_dual_node_bringup(&mut net, udp, disc_port, port)
    else {
        os::entry::hold_forever("dsoftbusd: single-vm bring-up rejected (held)");
    };
    os::session::selftest_server::run_selftest_server_loop(&mut net, port, transport_selection);
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn cross_vm_main(
    net: &mut os::netstack::Session,
    local_ip: [u8; 4],
) -> core::result::Result<(), ()> {
    os::session::cross_vm::run_cross_vm_main(net, local_ip)
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() -> ! {
    dsoftbus::run();
    loop {
        core::hint::spin_loop();
    }
}
