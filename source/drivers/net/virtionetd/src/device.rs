// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The virtio-net device between its two queues and the device ring (RFC-0105 §1):
//! buffers the stack lends go to the receive queue, frames it queues go to the transmit queue,
//! and what the device returns is completed into the done rings — the frame stays in the
//! buffer, the virtio header lands in its head room. Pure over a register [`Bus`] and
//! [`SharedMem`], so the host tests drive the code the service runs.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/device.rs — a frame each way through a mock device, the interrupt
//!   completed only after the drain, the device's and the stack's rejects
//!
//! INVARIANTS:
//! - The device is told no address before its reset read back complete ([`Quiet`]) and the
//!   driver claimed it (RFC-0134).
//! - A buffer reaches a queue only out of `DriverSide::{rx_take, tx_take}` and leaves the
//!   driver only through `rx_complete` / `tx_complete`, after the device returned it.
//! - A pass on a pending interrupt acknowledges the device FIRST, then drains both used rings
//!   until each is empty, then feeds. [`Drained`] (driverkit's, shared by every net driver) — what the line's completion takes — exists
//!   only as the result of such a pass.
//! - Bounded work: a pass takes at most `buf_count` descriptors per ring and reaps at most
//!   what is in flight; nothing is fed during the reap.
//! - A fault ([`Fault`]) closes the device: it is reset, its link word is 0, no pass touches
//!   it again.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::netring::{
    self, Descriptor, Drained, DriverSide, NetGeometry, BUF_BYTES, LINK_UP, MAX_MTU, MIN_FRAME,
};
use nexus_driverkit::shared_ring::RingError;
use nexus_hal::Bus;
use nexus_virtio::{QueueSetup, StatusZero, VirtioError, VirtioMmio};

use crate::queue::{Reject, Virtqueue, AVAIL_AT, QUEUE_BYTES, QUEUE_SIZE, USED_AT};

/// VirtIO device id of a network card.
pub const VIRTIO_DEVICE_ID_NET: u32 = 1;
/// Bytes of queue memory the device needs: the receive queue's page, then the transmit queue's.
pub const QUEUES_BYTES: usize = 2 * QUEUE_BYTES;
/// Packet buffers of the device ring: both queues full and as many again with the stack.
pub const BUFFERS: u16 = 256;
/// Bytes in front of every frame: the virtio-net header (12) ends where the frame starts.
pub const HEAD_ROOM: u16 = 16;

const RX_QUEUE: u32 = 0;
const TX_QUEUE: u32 = 1;
const FEATURE_MAC: u64 = 1 << 5;
const FEATURE_MRG_RXBUF: u64 = 1 << 15;
const FEATURE_VERSION_1: u64 = 1 << 32;
/// virtio-mmio `InterruptStatus` / `InterruptACK`.
const REG_INTERRUPT_STATUS: usize = 0x060;
const REG_INTERRUPT_ACK: usize = 0x064;
/// The header in front of a frame: 10 bytes on a legacy device without merged buffers, else 12.
const HDR_LEGACY: u16 = 10;
const HDR: u16 = 12;
/// Where `num_buffers` sits in the 12-byte header.
const HDR_NUM_BUFFERS_AT: usize = 10;

const _: () = assert!(HEAD_ROOM >= HDR && BUFFERS >= 2 * QUEUE_SIZE);
const _: () = assert!(HEAD_ROOM as usize + MIN_FRAME as usize + MAX_MTU as usize <= BUF_BYTES);

/// Why the device did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// Not a virtio-net device behind the window, or the handshake failed.
    Virtio(VirtioError),
    /// The device offers no MAC address.
    NoMac,
    /// The queue memory is not two pages inside its mapping.
    QueueMemory,
    /// The device ring does not fit the shared object.
    Ring(RingError),
}

/// Why the device was closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The stack broke a ring (an index out of its bounds, a done ring kept full).
    Ring(RingError),
    /// The device moved a used index beyond what it holds.
    UsedIndex,
}

/// What one pass asks of the caller.
#[derive(Debug)]
#[must_use]
pub struct Pass {
    /// Send the stack ONE notify.
    pub notify: bool,
    /// Complete the interrupt line (the pass ran on a pending one).
    pub irq: Option<Drained>,
}

/// The counters of the stats line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// Frames completed to the stack.
    pub rx: u64,
    /// Frames the device sent.
    pub tx: u64,
    /// Times a receive left the device without one buffer to receive into (the device, not
    /// the driver, drops what arrives then).
    pub drop_nobuf: u64,
    /// Rejected words: the device's used elements and frames, the stack's descriptors.
    pub bad: u64,
}

/// A started virtio-net device and its device ring.
pub struct Net<B: Bus, M> {
    dev: VirtioMmio<B>,
    rxq: Virtqueue<M>,
    txq: Virtqueue<M>,
    ring: DriverSide<M>,
    shared: M,
    runs: Vec<DmaRun>,
    /// Buffers taken from `rx_free` that wait for a free receive descriptor.
    rx_wait: VecDeque<u16>,
    /// Frames taken from `tx` that wait for a free transmit descriptor.
    tx_wait: VecDeque<Descriptor>,
    hdr: u16,
    merged: bool,
    mac: [u8; 6],
    stats: Stats,
    closed: bool,
}

/// A virtio-net device whose reset was read back complete: it holds no address of the driver
/// before this one. The driver claims the device now (RFC-0134) — the memory [`Quiet::start`]
/// takes can only be named to it after that.
pub struct Quiet<B: Bus> {
    dev: VirtioMmio<B>,
}

impl<B: Bus> Quiet<B> {
    /// Probes the device behind `bus` and resets it; the proof is what it is claimed with.
    pub fn reset(bus: B) -> Result<(Self, StatusZero), StartError> {
        let dev = VirtioMmio::new(bus);
        dev.probe(VIRTIO_DEVICE_ID_NET).map_err(StartError::Virtio)?;
        let zero = dev.reset().map_err(StartError::Virtio)?;
        Ok((Self { dev }, zero))
    }

    /// Brings the device up to DRIVER_OK: features (MAC, merged
    /// receive buffers, VERSION_1 — what it offers of them), two queues of 64 in `queues`
    /// (zero, [`QUEUES_BYTES`] long, at the device's address `queues_bus`), and the device
    /// ring written into `shared` (zero, `object_bytes(BUFFERS)` long, addressed by the
    /// device through `runs`). The link word says up: the device reports no link state.
    pub fn start<M: SharedMem + Clone>(
        self,
        queues: M,
        queues_bus: u64,
        shared: M,
        runs: &[DmaRun],
    ) -> Result<Net<B, M>, StartError> {
        let dev = self.dev;
        let accepted = dev
            .negotiate_features(FEATURE_MAC | FEATURE_MRG_RXBUF | FEATURE_VERSION_1)
            .map_err(StartError::Virtio)?;
        if accepted & FEATURE_MAC == 0 {
            return Err(StartError::NoMac);
        }
        let merged = accepted & FEATURE_MRG_RXBUF != 0;
        let hdr = if merged || accepted & FEATURE_VERSION_1 != 0 { HDR } else { HDR_LEGACY };
        let (m0, m1) = (dev.read_config(0).to_le_bytes(), dev.read_config(4).to_le_bytes());
        let mac = [m0[0], m0[1], m0[2], m0[3], m1[0], m1[1]];

        let queue = |index: u32| -> Result<Virtqueue<M>, StartError> {
            let q = Virtqueue::new(queues.clone(), index as usize * QUEUE_BYTES)
                .ok_or(StartError::QueueMemory)?;
            let at = |offset: usize| {
                queues_bus.checked_add((q.base() + offset) as u64).ok_or(StartError::QueueMemory)
            };
            let setup = QueueSetup {
                size: QUEUE_SIZE,
                desc_paddr: at(0)?,
                avail_paddr: at(AVAIL_AT)?,
                used_paddr: at(USED_AT)?,
            };
            dev.setup_queue(index, &setup).map_err(StartError::Virtio)?;
            Ok(q)
        };
        let (rxq, txq) = (queue(RX_QUEUE)?, queue(TX_QUEUE)?);

        let geo = NetGeometry {
            buf_count: BUFFERS,
            head_room: HEAD_ROOM,
            tail_room: 0,
            mtu: MAX_MTU,
            mac,
        };
        let ring = DriverSide::create(shared.clone(), geo).map_err(StartError::Ring)?;
        ring.set_link(LINK_UP);
        dev.driver_ok();
        Ok(Net {
            dev,
            rxq,
            txq,
            ring,
            shared,
            runs: runs.to_vec(),
            rx_wait: VecDeque::new(),
            tx_wait: VecDeque::new(),
            hdr,
            merged,
            mac,
            stats: Stats::default(),
            closed: false,
        })
    }
}

impl<B: Bus, M: SharedMem + Clone> Net<B, M> {
    /// The device's MAC address.
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// What the stack says about the device (`netring::STATE_*`).
    pub fn stack_state(&self) -> u32 {
        self.ring.stack_state()
    }

    /// The counters; `bad` includes the stack's descriptors the ring refused.
    pub fn stats(&self) -> Stats {
        Stats { bad: self.stats.bad.saturating_add(self.ring.bad().into()), ..self.stats }
    }

    /// Whether the device runs on its queues now. Only reads.
    pub fn running(&self) -> bool {
        self.dev.running()
    }

    /// Whether a fault closed the device.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// One turn. `irq` = the interrupt line is pending: the device is acknowledged before the
    /// used rings are drained, and the result carries the line's completion. Then: take what
    /// the stack published, reap what the device returned (to empty), feed the queues. On a
    /// fault the device is closed.
    pub fn pass(&mut self, irq: bool) -> Result<Pass, Fault> {
        if self.closed {
            return Ok(Pass { notify: false, irq: None });
        }
        if irq {
            self.acknowledge();
        }
        self.ring.sleep_disarm();
        match self.turn() {
            Ok(notify) => Ok(Pass { notify, irq: irq.then(Drained::after_acknowledge_and_drain) }),
            Err(fault) => {
                self.close();
                Err(fault)
            }
        }
    }

    /// Before parking: `true` = nothing waits in the rings, park. `false` = run another pass.
    pub fn sleep_arm(&mut self) -> Result<bool, Fault> {
        if self.closed {
            return Ok(true);
        }
        match self.ring.sleep_arm() {
            Ok(park) => Ok(park),
            Err(e) => {
                self.close();
                Err(Fault::Ring(e))
            }
        }
    }

    /// Resets the device and takes the link down. Buffers at the device are never completed:
    /// the stack forgets what it lent when the device goes.
    pub fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            // Nothing is freed on this reset: a device that does not finish it stays closed, and
            // its memory stays this process's.
            let _ = self.dev.reset();
            self.ring.set_link(0);
        }
    }

    fn acknowledge(&self) {
        let status = self.dev.bus().read(REG_INTERRUPT_STATUS);
        if status != 0 {
            self.dev.bus().write(REG_INTERRUPT_ACK, status);
        }
    }

    fn turn(&mut self) -> Result<bool, Fault> {
        while let Some(buffer) = self.ring.rx_take().map_err(Fault::Ring)? {
            self.rx_wait.push_back(buffer);
        }
        while let Some(frame) = self.ring.tx_take().map_err(Fault::Ring)? {
            self.tx_wait.push_back(frame);
        }
        let (reaped, received) = self.reap()?;
        let fed = self.feed()?;
        if received && self.rxq.in_flight() == 0 {
            self.stats.drop_nobuf = self.stats.drop_nobuf.saturating_add(1);
        }
        Ok(reaped | fed)
    }

    /// Both used rings, until each is empty. Returns (notify the stack, a receive returned).
    fn reap(&mut self) -> Result<(bool, bool), Fault> {
        let (mut notify, mut received) = (false, false);
        while let Some(used) = self.rxq.take_used() {
            received = true;
            notify |= match used {
                Ok(used) => self.received(used.token, used.len)?,
                Err(Reject::LenBeyondBuffer { token, .. }) => self.rx_error(token)?,
                Err(Reject::Index) => return Err(Fault::UsedIndex),
                Err(Reject::IdOutOfRange(_) | Reject::IdNotLent(_)) => self.bad(),
            };
        }
        while let Some(used) = self.txq.take_used() {
            notify |= match used {
                Ok(used) => {
                    self.stats.tx = self.stats.tx.saturating_add(1);
                    self.ring.tx_complete(used.token, true).map_err(Fault::Ring)?
                }
                Err(Reject::LenBeyondBuffer { token, .. }) => {
                    self.bad();
                    self.ring.tx_complete(token, false).map_err(Fault::Ring)?
                }
                Err(Reject::Index) => return Err(Fault::UsedIndex),
                Err(Reject::IdOutOfRange(_) | Reject::IdNotLent(_)) => self.bad(),
            };
        }
        Ok((notify, received))
    }

    /// Counts one rejected word; `false` (nothing to notify).
    fn bad(&mut self) -> bool {
        self.stats.bad = self.stats.bad.saturating_add(1);
        false
    }

    /// Gives a receive buffer back without a frame.
    fn rx_error(&mut self, buffer: u16) -> Result<bool, Fault> {
        self.bad();
        self.ring.rx_complete(buffer, None).map_err(Fault::Ring)
    }

    /// The device wrote `len` bytes (bounded by what it was lent) into `buffer`: header, frame.
    fn received(&mut self, buffer: u16, len: u32) -> Result<bool, Fault> {
        let frame = len
            .checked_sub(self.hdr.into())
            .and_then(|l| u16::try_from(l).ok())
            .filter(|l| *l >= MIN_FRAME);
        let (Some(frame), Some(at)) = (frame, self.ring.buffer_at(buffer)) else {
            return self.rx_error(buffer);
        };
        if self.merged {
            // One buffer holds a whole frame (MTU 1500): a frame the device spread over more
            // is not taken.
            let mut count = [0u8; 2];
            let hdr_at = at + usize::from(HEAD_ROOM - self.hdr);
            self.shared.read(hdr_at + HDR_NUM_BUFFERS_AT, &mut count);
            if u16::from_le_bytes(count) != 1 {
                return self.rx_error(buffer);
            }
        }
        match self.ring.rx_complete(buffer, Some((HEAD_ROOM, frame))) {
            Ok(notify) => {
                self.stats.rx = self.stats.rx.saturating_add(1);
                Ok(notify)
            }
            Err(RingError::Range) => self.rx_error(buffer),
            Err(e) => Err(Fault::Ring(e)),
        }
    }

    /// Backlogs → queues while descriptors are free; one kick per queue that gained one.
    fn feed(&mut self) -> Result<bool, Fault> {
        let mut notify = false;
        let hdr = usize::from(self.hdr);
        let start = usize::from(HEAD_ROOM) - hdr;
        let mut kick = false;
        while self.rxq.free() > 0 {
            let Some(buffer) = self.rx_wait.pop_front() else { break };
            let len = BUF_BYTES - start;
            match self.device_address(buffer, start, len) {
                Some(addr) => kick |= self.rxq.lend(addr, len as u32, true, buffer),
                None => notify |= self.rx_error(buffer)?,
            }
        }
        if kick {
            self.dev.notify_queue(RX_QUEUE);
        }
        kick = false;
        while self.txq.free() > 0 {
            let Some(frame) = self.tx_wait.pop_front() else { break };
            // `tx_take` held the frame to `offset >= head_room` and inside the buffer.
            let at = usize::from(frame.offset).checked_sub(hdr);
            let len = hdr + usize::from(frame.len);
            let target = at.and_then(|at| {
                let object = self.ring.buffer_at(frame.buffer)? + at;
                Some((object, self.device_address(frame.buffer, at, len)?))
            });
            match target {
                Some((object, addr)) => {
                    // The header in the head room, in place: no offload, no checksum.
                    self.shared.write(object, &[0u8; HDR as usize][..hdr]);
                    kick |= self.txq.lend(addr, len as u32, false, frame.buffer);
                }
                None => {
                    self.bad();
                    notify |= self.ring.tx_complete(frame.buffer, false).map_err(Fault::Ring)?;
                }
            }
        }
        if kick {
            self.dev.notify_queue(TX_QUEUE);
        }
        Ok(notify)
    }

    /// The device's address of `len` bytes at `offset` inside `buffer`.
    fn device_address(&self, buffer: u16, offset: usize, len: usize) -> Option<u64> {
        if offset.checked_add(len)? > BUF_BYTES {
            return None;
        }
        netring::bus_at(&self.runs, self.ring.buffer_at(buffer)? + offset, len)
    }
}
