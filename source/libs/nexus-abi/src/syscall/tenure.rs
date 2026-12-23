// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a driver's claim on its device (RFC-0134, ADR-0109, TASK-0377). Without an IOMMU a
//! dead driver's device may still write the memory it was told, so the kernel keeps that memory
//! until the device's next driver claims it — and tells a bus address only to the process that
//! claimed. [`Tenure::claim`] is that driver's statement: "this device holds no address of pool
//! memory except what is named to it from now on". It takes a proof ([`Quiesced`]): a value the
//! driver can only make at the read that showed its device quiet. The naming calls (`vmo_runs`,
//! `vmo_dma_base`, `DmaVmo`) take the [`Tenure`]. So neither a claim before the reset nor a
//! naming before the claim compiles, and the implementations of [`Quiesced`] are the whole list
//! of what the fleet's claims rest on.
//!
//! A tenure is made by the claim and by nothing else:
//! ```compile_fail,E0451
//! let _ = nexus_abi::Tenure { device: 0, freed: 0 };
//! ```
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! PUBLIC API: Quiesced, Tenure
//! TEST_COVERAGE: the doctest above; the rule in the kernel's `device_tenure` host tests;
//!   `KSELFTEST: device tenure ok (`; every driver's start on every boot

#[cfg(nexus_env = "os")]
use super::*;

/// Proof that a device holds no address it was told before: its reset was read back complete, or
/// it was observed stopped. Implement it for a type whose only constructor stands at that read —
/// never for a write alone, for a bus-master bit, or for "this is a cold start".
pub trait Quiesced {}

/// This process drives the device: it claimed it after the device was quiet. The kernel ends the
/// tenure with the process, never earlier.
#[derive(Debug)]
pub struct Tenure {
    device: u32,
    freed: usize,
}

impl Tenure {
    /// Claims the device behind the capability in `device` (syscall 79) on the proof `quiet`.
    /// What the device's last driver left named to it goes back to the pool here. A second claim
    /// by the same process changes nothing.
    ///
    /// Refused with `CapabilityDenied` (no device in the slot) and `Busy` (another living
    /// process drives the device: a wiring fault, the start has failed).
    #[cfg(nexus_env = "os")]
    pub fn claim<Q: Quiesced>(device: u32, quiet: &Q) -> SysResult<Self> {
        let _ = quiet;
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            const SYSCALL_DEVICE_CLAIM: usize = 79;
            // No flag is defined (RFC-0134).
            const FLAGS: usize = 0;
            // SAFETY: two register arguments, no memory of this process is named.
            let raw = unsafe { ecall2(SYSCALL_DEVICE_CLAIM, device as usize, FLAGS) };
            decode_syscall(raw).map(|freed| Self { device, freed })
        }
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        {
            let _ = device;
            Err(AbiError::Unsupported)
        }
    }

    /// The device's capability slot.
    #[must_use]
    pub fn device(&self) -> u32 {
        self.device
    }

    /// The bytes the last driver had left named to the device and this claim freed.
    #[must_use]
    pub fn freed(&self) -> usize {
        self.freed
    }
}
