// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Low-level MMIO transport: the volatile register accessors, the virtio-gpu
//! control-header constructor, and small alignment helpers. Shared by the
//! virtqueue ring and the GfxBackend command methods. Every VA in this driver
//! is KERNEL-CHOSEN since RFC-0085 (`vm_map`/`mmio_map_auto`) — the fixed
//! queue/resource/virgl-backing address map that used to live here is gone.

#![cfg(all(feature = "os-lite", target_os = "none"))]

#[cfg(feature = "virgl")]
use super::virtqueue::PIPELINE_HARVEST_LOGGED;
use super::ResourceRecord;
use super::VirtioGpuBackend;
#[allow(unused_imports)]
use crate::markers::{
    GPUD_CHAIN_BATCH_OK, GPUD_RESOURCE_ATTACH_CMD_FAIL, GPUD_RESOURCE_CREATED,
    GPUD_RESOURCE_CREATE_CMD_FAIL, GPUD_RESOURCE_VMO_CREATE_FAIL, GPUD_RESOURCE_VMO_MAP_FAIL,
};
use crate::protocol;
use nexus_gfx::backend::error::GfxError;
use nexus_gfx::backend::types::{Rect, ResourceId};
use nexus_gfx::core::types::PixelFormat;

/// Fixed display-plane location within the framebuffer resource: the 4-plane layout is
/// wallpaper / retained / DISPLAY / blur-cache, each one display high, with the surface atlas
/// after them — `nexus_display_proto::layout`'s rows, the same constants windowd addresses.
pub(crate) const DISPLAY_PLANE_ROW: u32 = nexus_display_proto::layout::DISPLAY_ROW;
pub(crate) const DISPLAY_PLANE_HEIGHT: u32 = nexus_display_proto::layout::PLANE_ROWS;
pub(crate) fn ctrl_hdr(type_: u32) -> protocol::VirtioGpuCtrlHdr {
    protocol::VirtioGpuCtrlHdr { type_, flags: 0, fence_id: 0, ctx_id: 0, _padding: 0 }
}

pub(crate) fn read_reg(base: usize, offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

pub(crate) fn write_reg(base: usize, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, value) }
}

/// The device's registers behind the mapped window at a base, as the family's shared code
/// (`nexus_virtio`) reads and writes them.
pub(crate) struct Registers(pub(crate) usize);

impl nexus_hal::Bus for Registers {
    fn read(&self, addr: usize) -> u32 {
        read_reg(self.0, addr)
    }
    fn write(&self, addr: usize, value: u32) {
        write_reg(self.0, addr, value);
    }
}

pub(crate) fn write_u64_pair(base: usize, low_reg: usize, value: u64) {
    write_reg(base, low_reg, value as u32);
    write_reg(base, low_reg + 4, (value >> 32) as u32);
}

pub(crate) const fn align4(value: usize) -> usize {
    (value + 3) & !3
}

pub(crate) const fn align_page(value: usize) -> usize {
    (value + 4095) & !4095
}

/// SUBMIT_3D coalescing cap: the ring writes hdr+tail into one 4 KiB slot
/// page, so the pending stream must leave room for the rebuilt submit header.
#[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
const SUBMIT3D_COALESCE_CAP: usize = 4096 - core::mem::size_of::<protocol::VirtioGpuSubmit3d>();

impl VirtioGpuBackend {
    /// Submit a `VirtioGpuSubmit3d` header followed by a hand-encoded virgl
    /// command stream on the control queue (one descriptor chain). The response
    /// is validated by `wait_complete` (RESP_OK_NODATA → Ok).
    ///
    /// Present-cost fix: in BATCH mode, consecutive SUBMIT_3D streams (same
    /// virgl ctx) are COALESCED into one pending buffer and shipped as a
    /// single ring entry — each entry costs a QEMU main-loop round trip, and
    /// a buildup present used to pay it ~15× (measured `enq_us` ≈ 20ms of the
    /// 21ms present). Any non-3D command and `ctrl_batch_end` flush first, so
    /// device-visible command order is unchanged.
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn ctrl_submit_header_tail<T>(
        &mut self,
        hdr: &T,
        tail: &[u8],
    ) -> Result<(), GfxError> {
        let hdr_bytes = unsafe {
            core::slice::from_raw_parts((hdr as *const T).cast::<u8>(), core::mem::size_of::<T>())
        };
        if self.ctrl_batch
            && hdr_bytes.len() == core::mem::size_of::<protocol::VirtioGpuSubmit3d>()
            && u32::from_le_bytes([hdr_bytes[0], hdr_bytes[1], hdr_bytes[2], hdr_bytes[3]])
                == protocol::VIRTIO_GPU_CMD_SUBMIT_3D
            && tail.len() <= SUBMIT3D_COALESCE_CAP
        {
            // `ctx_id` sits at byte 16: type_(4) + flags(4) + fence_id(8) precede it.
            let ctx =
                u32::from_le_bytes([hdr_bytes[16], hdr_bytes[17], hdr_bytes[18], hdr_bytes[19]]);
            if !self.submit3d_pend.is_empty()
                && (self.submit3d_pend_ctx != ctx
                    || self.submit3d_pend.len() + tail.len() > SUBMIT3D_COALESCE_CAP)
            {
                self.flush_pending_3d()?;
            }
            self.submit3d_pend_ctx = ctx;
            self.submit3d_pend.extend_from_slice(tail);
            return Ok(());
        }
        self.flush_pending_3d()?;
        let mmio = self.mmio_base;
        let batch = self.ctrl_batch;
        let queue = self.ctrlq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        if batch {
            queue.enqueue_pair(mmio, hdr_bytes, tail).map(|_| ())
        } else {
            queue.submit_two(mmio, hdr_bytes, tail)
        }
    }

    /// Ship the pending coalesced SUBMIT_3D stream as one ring entry (no-op
    /// when empty). Called before any non-3D command and at batch end so the
    /// device sees commands in exactly the order they were issued.
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn flush_pending_3d(&mut self) -> Result<(), GfxError> {
        if self.submit3d_pend.is_empty() {
            return Ok(());
        }
        let hdr = protocol::VirtioGpuSubmit3d {
            hdr: protocol::VirtioGpuCtrlHdr {
                type_: protocol::VIRTIO_GPU_CMD_SUBMIT_3D,
                flags: 0,
                fence_id: 0,
                ctx_id: self.submit3d_pend_ctx,
                _padding: 0,
            },
            size: self.submit3d_pend.len() as u32,
            _padding: 0,
        };
        let hdr_bytes = unsafe {
            core::slice::from_raw_parts(
                (&hdr as *const protocol::VirtioGpuSubmit3d).cast::<u8>(),
                core::mem::size_of::<protocol::VirtioGpuSubmit3d>(),
            )
        };
        let mmio = self.mmio_base;
        // Take the buffer out so the borrow of `self.ctrlq` is disjoint; put it
        // back (cleared) to keep the capacity — no per-frame alloc.
        let mut pend = core::mem::take(&mut self.submit3d_pend);
        let queue = self.ctrlq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        let res = queue.enqueue_pair(mmio, hdr_bytes, &pend).map(|_| ());
        pend.clear();
        self.submit3d_pend = pend;
        res
    }

    /// Runs `f` with the control queue unbatched — each command submitted and waited — inside a
    /// batch: a buffer layer's rows the host must have copied before the present is acked, so the
    /// slot windowd hands back to the app is never read again (RFC-0114, `virgl_surfaces`).
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn ctrl_unbatched<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let batched = core::mem::replace(&mut self.ctrl_batch, false);
        let r = f(self);
        self.ctrl_batch = batched;
        r
    }

    /// Begin a control-queue command batch: subsequent `ctrl_submit_*` calls
    /// enqueue without waiting. Pair with [`ctrl_batch_end`].
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn ctrl_batch_begin(&mut self) {
        self.ctrl_batch = true;
    }

    /// True while the control ring is more than half busy with previous batches.
    /// The hold-phase splash tick uses this to SKIP re-enqueueing a frame instead
    /// of piling onto deferred completions — enqueueing anyway would park this
    /// single-threaded loop in ring back-pressure and starve the reveal gate's
    /// wall-clock re-evaluation (the serialized-500ms black screen).
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn ctrl_ring_congested(&self) -> bool {
        self.ctrlq.as_ref().map(|q| q.ring.in_flight() * 2 > q.ring.capacity()).unwrap_or(false)
    }

    /// End the batch — **pipelined: does NOT block**. Clears the batch flag and
    /// opportunistically `harvest`s completed slots (the next present would
    /// otherwise reclaim them). The present's own commands stay in flight and are
    /// reaped by the *next* frame's enqueue, so a textured draw whose completion
    /// QEMU defers never blocks this present. Emits the G3c "pipeline flowing"
    /// marker once the first prior-frame batch is reclaimed.
    #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
    pub(crate) fn ctrl_batch_end(&mut self) -> Result<(), GfxError> {
        self.flush_pending_3d()?;
        self.ctrl_batch = false;
        let queue = self.ctrlq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        let before = queue.ring.in_flight();
        queue.harvest();
        if before != 0
            && queue.ring.in_flight() != before
            && !PIPELINE_HARVEST_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed)
        {
            let _ = nexus_abi::debug_println(crate::markers::GPUD_CHAIN_BATCH_OK);
        }
        Ok(())
    }

    pub(crate) fn create_resource_os(
        &mut self,
        id: ResourceId,
        w: u32,
        h: u32,
        fmt: PixelFormat,
        byte_len: usize,
    ) -> Result<(usize, usize, u32), GfxError> {
        let backing_len = align_page(byte_len);
        // RFC-0098 C4 (TASK-0286 P4a): an anonymous object made for the GPU
        // (inside its DMA reach, TASK-0246 P1) — the device reads it through the
        // scatter-gather list `attach_backing_runs` builds.
        let backing_vmo = nexus_abi::vmo_create_for(self.device, backing_len).map_err(|_e| {
            let _ = nexus_abi::debug_println(GPUD_RESOURCE_VMO_CREATE_FAIL);
            GfxError::ResourceExhausted
        })?;
        let flags = nexus_abi::page_flags::VALID
            | nexus_abi::page_flags::USER
            | nexus_abi::page_flags::READ
            | nexus_abi::page_flags::WRITE;
        // RFC-0085: one whole-range `vm_map` at a kernel-chosen va — the
        // 32 MiB-slot arena and its per-page map loop are gone.
        let backing_va = nexus_abi::vm_map(backing_vmo, 0, backing_len, flags).map_err(|err| {
            let _ = nexus_abi::debug_println(GPUD_RESOURCE_VMO_MAP_FAIL);
            crate::diag::err_line(b"resource map", err);
            crate::diag::kv_line(
                b"resource map",
                &[(b"len", backing_len as u64), (b"w", u64::from(w)), (b"h", u64::from(h))],
            );
            GfxError::MmioFault
        })?;
        unsafe { core::ptr::write_bytes(backing_va as *mut u8, 0, backing_len) };

        let gpu_format = Self::to_gpu_format(fmt);
        // Debug: emit format and resource_id values
        match gpu_format {
            1 => {
                let _ = nexus_abi::trace_line("gpud: dbg fmt=B8G8R8A8");
            }
            67 => {
                let _ = nexus_abi::trace_line("gpud: dbg fmt=R8G8B8A8");
            }
            _ => {
                let _ = nexus_abi::trace_line("gpud: dbg fmt=UNKNOWN");
            }
        }
        match id.0 {
            0 => {
                let _ = nexus_abi::trace_line("gpud: dbg rid=0");
            }
            1 => {
                let _ = nexus_abi::trace_line("gpud: dbg rid=1");
            }
            _ => {
                let _ = nexus_abi::trace_line("gpud: dbg rid=OTHER");
            }
        }
        let create = protocol::VirtioGpuResourceCreate2d {
            hdr: ctrl_hdr(protocol::VIRTIO_GPU_CMD_CREATE_RESOURCE_2D),
            resource_id: id.0,
            format: gpu_format,
            width: w,
            height: h,
        };
        self.ctrl_submit_struct(&create).map_err(|e| {
            let _ = nexus_abi::debug_println(GPUD_RESOURCE_CREATE_CMD_FAIL);
            e
        })?;

        let hdr = ctrl_hdr(protocol::VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING);
        self.attach_backing_runs(hdr, id.0, backing_vmo, 0, byte_len).map_err(|e| {
            let _ = nexus_abi::debug_println(GPUD_RESOURCE_ATTACH_CMD_FAIL);
            e
        })?;
        let _ = nexus_abi::debug_println(GPUD_RESOURCE_CREATED);
        Ok((backing_va, backing_len, backing_vmo))
    }

    pub(crate) fn transfer_to_host_os(
        &mut self,
        record: ResourceRecord,
        rect: Rect,
    ) -> Result<(), GfxError> {
        let bytes_per_pixel = 4u64;
        let row_stride = u64::from(record.width)
            .checked_mul(bytes_per_pixel)
            .ok_or(GfxError::ResourceExhausted)?;
        let row_offset =
            u64::from(rect.y).checked_mul(row_stride).ok_or(GfxError::ResourceExhausted)?;
        let col_offset =
            u64::from(rect.x).checked_mul(bytes_per_pixel).ok_or(GfxError::ResourceExhausted)?;
        let offset = row_offset.checked_add(col_offset).ok_or(GfxError::ResourceExhausted)?;
        let cmd = protocol::VirtioGpuTransferToHost2d {
            hdr: ctrl_hdr(protocol::VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D),
            r: protocol::VirtioGpuRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            },
            offset,
            resource_id: record.id.0,
            _padding: 0,
        };
        self.ctrl_submit_struct(&cmd)
    }

    pub(crate) fn flush_rect_os(
        &mut self,
        record: ResourceRecord,
        rect: Rect,
    ) -> Result<(), GfxError> {
        let cmd = protocol::VirtioGpuResourceFlush {
            hdr: ctrl_hdr(protocol::VIRTIO_GPU_CMD_RESOURCE_FLUSH),
            r: protocol::VirtioGpuRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            },
            resource_id: record.id.0,
            _padding: 0,
        };
        self.ctrl_submit_struct(&cmd)
    }

    pub(crate) fn set_scanout_os(&mut self, record: ResourceRecord) -> Result<(), GfxError> {
        let cmd = protocol::VirtioGpuSetScanout {
            hdr: ctrl_hdr(protocol::VIRTIO_GPU_CMD_SET_SCANOUT),
            r: protocol::VirtioGpuRect { x: 0, y: 0, width: record.width, height: record.height },
            scanout_id: 0,
            resource_id: record.id.0,
        };
        self.ctrl_submit_struct(&cmd)
    }

    pub(crate) fn move_cursor_os(&mut self, x: u32, y: u32) -> Result<(), GfxError> {
        let cmd = protocol::VirtioGpuCursorPos {
            hdr: ctrl_hdr(protocol::VIRTIO_GPU_CMD_MOVE_CURSOR),
            pos: protocol::VirtioGpuCursorPosData { scanout_id: 0, x, y, _padding: 0 },
            resource_id: 1,
            hot_x: 0,
            hot_y: 0,
            _padding: 0,
        };
        self.cursor_submit_struct(&cmd)
    }

    pub(crate) fn ctrl_submit_struct<T>(&mut self, cmd: &T) -> Result<(), GfxError> {
        let bytes = unsafe {
            core::slice::from_raw_parts((cmd as *const T).cast::<u8>(), core::mem::size_of::<T>())
        };
        self.ctrl_submit_bytes(bytes)
    }

    /// Submit a cursor command (UPDATE_CURSOR / MOVE_CURSOR) on the cursor queue.
    /// Cursor-queue commands carry no response payload (see `submit_no_response`).
    pub(crate) fn cursor_submit_struct<T>(&mut self, cmd: &T) -> Result<(), GfxError> {
        let bytes = unsafe {
            core::slice::from_raw_parts((cmd as *const T).cast::<u8>(), core::mem::size_of::<T>())
        };
        let queue = self.cursorq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        queue.submit_no_response(self.mmio_base, bytes)
    }

    /// A command struct followed by a variable payload in ONE ring slot — an
    /// ATTACH_BACKING and its memory entries (`backing::attach_backing_runs`).
    pub(crate) fn ctrl_submit_payload<A>(&mut self, a: &A, b_bytes: &[u8]) -> Result<(), GfxError> {
        #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
        self.flush_pending_3d()?;
        let a_bytes = unsafe {
            core::slice::from_raw_parts((a as *const A).cast::<u8>(), core::mem::size_of::<A>())
        };
        let mmio = self.mmio_base;
        let batch = self.ctrl_batch;
        let queue = self.ctrlq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        if batch {
            queue.enqueue_pair(mmio, a_bytes, b_bytes).map(|_| ())
        } else {
            queue.submit_two(mmio, a_bytes, b_bytes)
        }
    }

    pub(crate) fn ctrl_submit_bytes(&mut self, bytes: &[u8]) -> Result<(), GfxError> {
        #[cfg(all(feature = "virgl", feature = "os-lite", target_os = "none"))]
        self.flush_pending_3d()?;
        let mmio = self.mmio_base;
        let batch = self.ctrl_batch;
        let queue = self.ctrlq.as_mut().ok_or(GfxError::DeviceNotFound)?;
        if batch {
            queue.enqueue_pair(mmio, bytes, &[]).map(|_| ())
        } else {
            queue.submit(mmio, bytes)
        }
    }

    /// Query scanout 0's preferred mode (`GET_DISPLAY_INFO` with a decoded
    /// reply — the ONE control command whose OK carries data). Blocking
    /// round-trip on the control queue; `None` = query failed / scanout
    /// disabled (callers keep their fallback mode).
    pub(crate) fn ctrl_query_display_info(&mut self) -> Option<(u32, u32)> {
        let cmd = protocol::VirtioGpuCtrlHdr {
            type_: protocol::VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
            flags: 0,
            fence_id: 0,
            ctx_id: 0,
            _padding: 0,
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&cmd as *const protocol::VirtioGpuCtrlHdr).cast::<u8>(),
                core::mem::size_of::<protocol::VirtioGpuCtrlHdr>(),
            )
        };
        let mmio = self.mmio_base;
        let queue = self.ctrlq.as_mut()?;
        queue.submit_display_info_query(mmio, bytes).ok()
    }
}
