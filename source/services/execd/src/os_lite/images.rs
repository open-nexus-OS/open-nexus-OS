// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: execd's images (ADR-0080): the ONE sealed object behind each image id, kept for
//! every spawn — every process of an image maps the same frames (execd's page cache of its
//! images). The tiny probe ELFs are embedded and sealed at their first spawn; the app-host, the
//! recv-wake probe and the heap probe are files of the bootfs (ADR-0081) whose sealed objects init handed into
//! execd's declared slots at its spawn — never embedded, never copied. Split out of
//! `os_lite.rs` (structure gate).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: every exec'd child of the QEMU ladder; `KINIT: exec image (… mappers=2)` for
//!   the second app-host on the visible lane
//! ADR: docs/adr/0081-the-boot-image-is-one-verified-container-kernel-plus-bootfs-every-core-program-runs-from-it-no-program-embeds-another.md

use super::{emit_line, topo, State};
use demo_exit0::{
    DEMO_CACHE_ELF, DEMO_EXIT0_ELF, DEMO_FAULT_ELF, DEMO_MINIDUMP_ELF, DEMO_THREAD_EXIT_ELF,
    DEMO_THREAD_OVERFLOW_ELF, DEMO_VMO_HOLDER_ELF,
};
use exec_payloads::HELLO_ELF;

pub(crate) const IMG_HELLO: u8 = 1;
pub(super) const IMG_EXIT0: u8 = 2;
pub(super) const IMG_EXIT42: u8 = 3;
/// ADR-0056 fault-truth proof child: prints its marker, then dereferences
/// VA 0 — the kernel kills it with `ExitReason::Fault` (TASK-0049).
pub(super) const IMG_FAULT: u8 = 5;
/// TASK-0333 6a: the VMO holder — creates, maps and touches a VMO and exits holding it; the
/// selftest's loop spawns it ten times and reads what the kernel took back.
pub(super) const IMG_VMO_HOLDER: u8 = 6;
/// TASK-0333 6c-1a (ADR-0079): runs `cbo.clean` without a device capability — the kernel
/// refuses it and kills the child with `ExitReason::Fault` (IllegalInstruction).
pub(super) const IMG_CACHE: u8 = 7;
/// TASK-0080D R1: the app-host runtime (ADR-0042 transport probe). Its image is a bootfs
/// file whose sealed object init hands into `topo::APPHOST_IMAGE` at execd's spawn
/// (ADR-0081); an empty slot ⇒ UNSUPPORTED (fail-closed, never a fake payload).
pub(crate) const IMG_APPHOST: u8 = 4;
/// TASK-0330 P10: not an image — the order to run the exit storm (`exit_storm`), answered
/// with its verdict and no pid.
pub(super) const IMG_STORM: u8 = 8;
/// TASK-0111 P0: not an image either — the order to run the memory limit's proofs
/// (`heap_limit`) on the bootfs file `heap-probe`, answered the same way.
pub(super) const IMG_HEAP: u8 = 11;
/// TASK-0364 P4 (RFC-0124 §4): a THREAD of the child writes the byte below its stack — the
/// guard page the kernel put there; the process ends with a store fault.
pub(super) const IMG_THREAD_OVERFLOW: u8 = 9;
/// TASK-0364 P4 (ADR-0105): a THREAD of the child calls `exit(42)` under a leader that yields
/// for ever; the process ends with the thread's status.
pub(super) const IMG_THREAD_EXIT: u8 = 10;

/// Image ids are 1..=10 (8 is an order, not an image, and so is 11): one sealed-image slot per id.
pub(super) const IMAGE_IDS: usize = 11;

/// An app-host's stack (TASK-0346): 8 MiB of address space, LAZY (ADR-0077) — a page costs a
/// frame only when the stack first reaches it. The page an app renders decides how deep it goes
/// and the memory authority decides its RAM (squeeze, swap, kill under pressure): no small fixed
/// budget an app can outgrow (16 pages overflowed on the settings app's shortcuts page).
pub(super) const APPHOST_STACK_PAGES: usize = 2048;

/// The stack pages a spawn of `image_id` reserves: an app-host's own reserve, a probe image what
/// its requester named (`requested`, at least one).
pub(super) fn stack_pages(image_id: u8, requested: u8) -> usize {
    if image_id == IMG_APPHOST {
        APPHOST_STACK_PAGES
    } else {
        usize::from(requested.max(1))
    }
}

/// The name a child of `image_id` is reported under (exit lines, crash records).
pub(super) fn child_name(image_id: u8) -> &'static str {
    match image_id {
        IMG_HELLO => "demo.hello",
        IMG_EXIT0 => "demo.exit0",
        IMG_APPHOST => "app.probe",
        IMG_EXIT42 => "demo.minidump",
        IMG_FAULT => "demo.fault",
        IMG_VMO_HOLDER => "demo.vmo-holder",
        IMG_CACHE => "demo.cache",
        IMG_THREAD_OVERFLOW => "demo.thread-overflow",
        IMG_THREAD_EXIT => "demo.thread-exit",
        _ => "unknown",
    }
}

/// The proof an order names, for the ids that are no image: it runs in execd's hands and says
/// whether it held.
pub(super) fn ordered_proof(image_id: u8) -> Option<fn() -> bool> {
    match image_id {
        IMG_STORM => Some(super::exit_storm::run),
        IMG_HEAP => Some(super::heap_limit::run),
        _ => None,
    }
}

/// The embedded bytes behind a probe image id (`None`: not an embedded image).
fn image_bytes(image_id: u8) -> Option<&'static [u8]> {
    match image_id {
        IMG_HELLO => Some(HELLO_ELF),
        IMG_EXIT0 => Some(DEMO_EXIT0_ELF),
        IMG_EXIT42 => Some(DEMO_MINIDUMP_ELF),
        IMG_FAULT => Some(DEMO_FAULT_ELF),
        IMG_VMO_HOLDER => Some(DEMO_VMO_HOLDER_ELF),
        IMG_CACHE => Some(DEMO_CACHE_ELF),
        IMG_THREAD_OVERFLOW => Some(DEMO_THREAD_OVERFLOW_ELF),
        IMG_THREAD_EXIT => Some(DEMO_THREAD_EXIT_ELF),
        _ => None,
    }
}

/// A sealed image init transferred into `slot` at execd's spawn (ADR-0081). `None` = the slot is
/// empty — the image answers UNSUPPORTED then, never a fake payload.
pub(super) fn handed_over(slot: u32) -> Option<u32> {
    let mut info = nexus_abi::CapQuery::default();
    (nexus_abi::cap_query(slot, &mut info).is_ok() && info.kind_tag == 3).then_some(slot)
}

impl State {
    /// The sealed image of `image_id`: the handed-over object for the app-host, the embedded
    /// probe sealed once (ADR-0080) for the rest.
    pub(super) fn sealed_image(&mut self, image_id: u8) -> Option<u32> {
        let slot = self.images.get_mut(image_id as usize)?;
        if slot.is_none() {
            *slot = if image_id == IMG_APPHOST {
                handed_over(topo::APPHOST_IMAGE)
            } else {
                match nexus_abi::sealed_image(image_bytes(image_id)?) {
                    Ok(image) => Some(image),
                    Err(_) => {
                        emit_line("execd: FAIL image seal");
                        return None;
                    }
                }
            };
        }
        *slot
    }
}
