// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Device bring-up: the OS-side virtio-gpu probe (feature negotiation, queue +
//! cursor-queue setup, scanout discovery) and the GPU ring-buffer IRQ binding.

#![cfg(all(feature = "os-lite", target_os = "none"))]

use super::transport::{read_reg, write_reg, Registers};
use super::virtqueue::{CtrlQueue, CTRL_QUEUE_INDEX, CURSOR_QUEUE_INDEX, RING_SLOTS};
use super::VirtioGpuBackend;
use crate::error::GpuDriverError;
use crate::protocol;

impl VirtioGpuBackend {
    pub(crate) fn probe_os(&mut self) -> Result<(), GpuDriverError> {
        if read_reg(self.mmio_base, protocol::VIRTIO_MMIO_MAGIC_VALUE)
            != protocol::VIRTIO_MMIO_MAGIC
        {
            return Err(GpuDriverError::DeviceNotFound);
        }
        if read_reg(self.mmio_base, protocol::VIRTIO_MMIO_DEVICE_ID)
            != protocol::VIRTIO_GPU_DEVICE_ID
        {
            return Err(GpuDriverError::DeviceNotFound);
        }
        // The device forgets the driver before this one, then it is claimed, then it is told
        // memory (RFC-0134).
        let quiet = nexus_virtio::reset(&Registers(self.mmio_base)).map_err(|_| {
            let _ = nexus_abi::debug_println("gpud: FAIL gpu reset (status not read back 0)");
            GpuDriverError::MmioFault
        })?;
        let tenure = nexus_abi::Tenure::claim(self.device, &quiet).map_err(|_| {
            let _ = nexus_abi::debug_println("gpud: FAIL gpu claim (another process drives it)");
            GpuDriverError::MmioFault
        })?;
        write_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS, 1 | 2);

        // Feature negotiation. The non-virgl build acknowledges no features
        // (the long-proven 2D path); the virgl build reads the device feature
        // bits and acks VIRGL + CONTEXT_INIT + VERSION_1 when the device (a
        // `virtio-gpu-gl` model) offers them, enabling the 3D command path.
        // Record whether this is a GL device in BOTH builds, independent of
        // what gets acked: `scanout_policy` refuses to drive one 2D.
        write_reg(self.mmio_base, protocol::VIRTIO_MMIO_DEVICE_FEATURES_SEL, 0);
        let dev_lo = read_reg(self.mmio_base, protocol::VIRTIO_MMIO_DEVICE_FEATURES);
        self.gl_device = (dev_lo & protocol::VIRTIO_GPU_F_VIRGL) != 0;
        #[cfg(feature = "virgl")]
        {
            self.negotiate_features_virgl();
        }
        #[cfg(not(feature = "virgl"))]
        {
            write_reg(self.mmio_base, protocol::VIRTIO_MMIO_DRIVER_FEATURES_SEL, 0);
            write_reg(self.mmio_base, protocol::VIRTIO_MMIO_DRIVER_FEATURES, 0);
            write_reg(self.mmio_base, protocol::VIRTIO_MMIO_DRIVER_FEATURES_SEL, 1);
            write_reg(self.mmio_base, protocol::VIRTIO_MMIO_DRIVER_FEATURES, 0);
        }

        let status = read_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS);
        write_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS, status | 8);
        if read_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS) & 8 == 0 {
            // FEATURES_OK refused: the device rejected our negotiated set.
            #[cfg(feature = "virgl")]
            {
                self.virgl_capable = false;
            }
            return Err(GpuDriverError::CommandRejected);
        }
        // Control queue: multi-slot ring (batches a whole present, completes once).
        // TASK-0054C P2-b: ONE device watchdog for both queues, from the first command on
        // (device bring-up waits are bounded too); `bind_gpu_irq` attaches the IRQ line later.
        let watchdog = super::virtqueue::GpuWatchdog::bind().map(alloc::rc::Rc::new);
        if watchdog.is_none() {
            let _ = nexus_abi::debug_println("gpud: FAIL device watchdog (ring waits unbounded)");
        }
        let mut ctrlq = CtrlQueue::new(&tenure, self.mmio_base, CTRL_QUEUE_INDEX, RING_SLOTS)?;
        ctrlq.set_watchdog(watchdog.clone());
        self.ctrlq = Some(ctrlq);
        // Cursor virtqueue (index 1) — hardware-cursor overlay path. Best-effort:
        // if it can't be set up, cursor falls back and 2D still works. Single-slot
        // (cursor commands are submitted one at a time, no batching).
        if let Ok(mut cursorq) = CtrlQueue::new(&tenure, self.mmio_base, CURSOR_QUEUE_INDEX, 1) {
            cursorq.set_watchdog(watchdog);
            self.cursorq = Some(cursorq);
        }
        self.tenure = Some(tenure);
        let status = read_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS);
        write_reg(self.mmio_base, protocol::VIRTIO_MMIO_STATUS, status | 4);
        Ok(())
    }

    /// Binds the device's completion IRQ to gpud's declared notify endpoint BEFORE the first
    /// command: every ring wait is the interrupt plus the watchdog from the start, and a device
    /// without its line is refused — the driver ends with a line and its supervisor decides,
    /// never a spin over the used ring (TASK-0370 P0).
    pub(crate) fn bind_completion_irq(&mut self) -> Result<(), GpuDriverError> {
        let irq = nexus_abi::device_irq(self.device);
        if irq == 0 || !self.bind_gpu_irq(irq, nexus_service_topology::CTRL_SLOTS.recv) {
            let _ = nexus_abi::debug_println("gpud: FAIL gpu irq not bound, exiting");
            return Err(GpuDriverError::Unsupported);
        }
        let _ = nexus_abi::debug_println("gpud: gpu irq bound");
        Ok(())
    }

    /// Bind this GPU's virtio-mmio completion IRQ (PLIC source) to `irq_ep` so the
    /// command-completion wait can BLOCK on the interrupt instead of busy-polling
    /// the used-ring. Wires both the control and cursor queues — they share the one
    /// device IRQ. Returns true when bound; gpud does not run without it (TASK-0370 P0).
    fn bind_gpu_irq(&mut self, irq_num: u32, irq_ep: u32) -> bool {
        if nexus_abi::irq_bind(irq_num, irq_ep).is_err() {
            return false;
        }
        // The shared watchdog (TASK-0054C P2-b) attaches the IRQ line once; both queues wait
        // on `[irq_ep, watchdog]` from here on.
        if let Some(q) = self.ctrlq.as_mut() {
            q.set_gpu_irq(irq_num, irq_ep);
        }
        if let Some(q) = self.cursorq.as_mut() {
            q.set_gpu_irq(irq_num, irq_ep);
        }
        true
    }
}
