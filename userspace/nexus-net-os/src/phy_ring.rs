// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the stack library's device over the device ring (RFC-0105 §1), IN PLACE: an RX token
//! hands the library the received frame where the driver put it, a TX token hands it the
//! transmit buffer to build the frame in — no copy of ours on the NIC path, so TCP stays at the
//! library's one copy per direction (frame ↔ socket buffer).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (a mock driver over the same object, TCP/UDP/ICMP/DHCP)
//!
//! INVARIANTS:
//! - A slice of a device buffer exists only inside a token's `consume`: RX between `rx_peek`
//!   and `rx_release`, TX between `tx_reserve` and `tx_submit`/`tx_unreserve`. The slices come
//!   from `store::DeviceObject`, which refuses any overlap on its own.
//! - The ring is borrowed (`try_borrow_mut`) only between calls, never across the library's
//!   closure: smoltcp consumes the paired TX token inside the RX token's closure. A conflict, a
//!   refused lend, no free buffer or an oversized frame drops that frame (counted); a ring fault
//!   (`PeerIndex`) marks the device broken — the caller closes it. Nothing here panics.
//! - Bounded: at most [`RX_PER_ROUND`] frames per poll round ([`PhyRing::begin_round`]).

use alloc::rc::Rc;
use alloc::vec;
use core::cell::{Cell, RefCell};

use nexus_driverkit::netring::inplace::{InPlace, RxFrame};
use nexus_driverkit::netring::{
    StackSide, BUF_BYTES, LINK_UP, MIN_FRAME, STATE_ATTACHED, STATE_DOWN,
};
use nexus_driverkit::shared_ring::RingError;
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;

use crate::frame_note::{dhcp_type, dhcp_xid, digest, Dir, Notes, Seen};
use crate::store::DeviceObject;

/// The device object as the ring code holds it.
pub type DeviceMem = Rc<DeviceObject>;

/// Frames the device yields to the library in one poll round.
pub const RX_PER_ROUND: u32 = 32;

/// What the device did, since attach.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhyCounters {
    /// Frames received and handed to the library in place.
    pub rx_frames: u64,
    /// Frames the library wrote in place and that went to the driver.
    pub tx_frames: u64,
    /// Bytes of those frames.
    pub rx_bytes: u64,
    /// See `rx_bytes`.
    pub tx_bytes: u64,
    /// Frames dropped: no free transmit buffer, too long, or a lend refused.
    pub tx_dropped: u32,
    /// Frames the library got empty: a lend refused (never with an honest stack).
    pub rx_dropped: u32,
    /// The ring was busy when a token needed it (a re-entrancy the library never does).
    pub conflicts: u32,
    /// Frames from the driver given back unread while the device was closed (`set_closed`).
    pub rx_closed: u32,
    /// Frames the library built while the device was closed: none reached the ring.
    pub tx_closed: u32,
}

/// The library's device over one attached device object.
pub struct PhyRing {
    dev: DeviceMem,
    ring: RefCell<InPlace<DeviceMem>>,
    counters: Cell<PhyCounters>,
    /// The first frames and every DHCP frame, for the caller's log (`frame_note`).
    notes: RefCell<Notes>,
    /// The `xid` of the last DHCP frame sent (a received one is compared with it).
    last_xid: Cell<Option<u32>>,
    /// The digest of the last DHCP frame received (a repeat is compared with it).
    last_rx: Cell<Option<u32>>,
    rx_left: Cell<u32>,
    notify: Cell<bool>,
    broken: Cell<bool>,
    /// The interface is switched off (RFC-0105 amendment 2026-12-17): nothing is handed to
    /// the library and nothing it builds reaches the ring.
    closed: Cell<bool>,
    /// The switch as the driver reads it: off until the caller said it once ([`Self::set_closed`]).
    said_on: Cell<bool>,
    mac: Cell<[u8; 6]>,
    mtu: usize,
    rx_target: u32,
}

impl PhyRing {
    /// Attaches the device object: header read once and checked, in-place layout checked,
    /// buffers above the rings made lendable. `BadHeader` = not a device ring.
    pub fn attach(dev: DeviceObject) -> Result<Self, RingError> {
        let dev = Rc::new(dev);
        let ring = InPlace::new(StackSide::attach(dev.clone())?)?;
        if !dev.set_lend_floor(ring.buffers_at()) {
            return Err(RingError::BadHeader);
        }
        let geo = *ring.side().geometry();
        let room = BUF_BYTES - usize::from(geo.head_room) - usize::from(geo.tail_room);
        let mtu = (usize::from(MIN_FRAME) + usize::from(geo.mtu)).min(room);
        Ok(Self {
            dev,
            ring: RefCell::new(ring),
            counters: Cell::new(PhyCounters::default()),
            notes: RefCell::new(Notes::default()),
            last_xid: Cell::new(None),
            last_rx: Cell::new(None),
            rx_left: Cell::new(RX_PER_ROUND),
            notify: Cell::new(false),
            broken: Cell::new(false),
            closed: Cell::new(false),
            said_on: Cell::new(false),
            mac: Cell::new(geo.mac),
            mtu,
            rx_target: u32::from(geo.buf_count / 2),
        })
    }

    /// The device's MAC address: declared at attach, read again at a link ([`Self::reread_mac`]).
    pub fn mac(&self) -> [u8; 6] {
        self.mac.get()
    }

    /// The header's address as it is now, if it is a station's; the one held stays otherwise.
    pub(crate) fn reread_mac(&self) -> [u8; 6] {
        if let Some(mac) = self.ring.try_borrow().ok().and_then(|r| r.side().mac_now()) {
            self.mac.set(mac);
        }
        self.mac.get()
    }

    /// Whether the driver says the link is up (one load).
    pub fn link_up(&self) -> bool {
        self.link() & LINK_UP != 0
    }

    /// The driver's link word in ONE load (RFC-0105 §1): bit0 up, bits 1..=7 the link
    /// generation, bits 8.. the speed. A flap between two turns shows as another generation.
    pub fn link(&self) -> u32 {
        self.ring.try_borrow().map_or(0, |r| r.side().link())
    }

    /// Publishes that the stack took the device, and its switch; then notify the driver.
    pub(crate) fn say_state(&self) {
        let down = if self.said_on.get() { 0 } else { STATE_DOWN };
        if let Ok(r) = self.ring.try_borrow() {
            r.side().set_state(STATE_ATTACHED | down);
        }
    }

    /// Closes or opens the device for traffic (the interface's switch; the role sets it once
    /// per turn, before the library's). Closed: a received frame goes back to the pool unread
    /// and counted, and a frame the library builds is written into scratch memory and counted
    /// — to the library the same as a pulled cable, so its timers back off as they do there.
    /// The rings stay served (sent buffers come back, receive buffers stay lent). The driver
    /// reads it in the state word (RFC-0105 §1, bit1): a radio is off with it.
    pub fn set_closed(&self, closed: bool) {
        self.closed.set(closed);
        if self.said_on.replace(!closed) == closed {
            self.say_state();
            self.or_notify(true);
        }
    }

    /// Whether the device is closed for traffic.
    pub fn closed(&self) -> bool {
        self.closed.get()
    }

    /// Closed: every frame that waits goes back unread (bounded by the ring).
    fn discard_received(&self) {
        while let Some(frame) = self.with_ring(|r| r.rx_peek()).flatten() {
            self.with_ring(|r| r.rx_release(frame.buffer));
            self.count(|c| c.rx_closed = c.rx_closed.saturating_add(1));
        }
    }

    /// A ring fault was seen: the driver broke the ring, close the device.
    pub fn broken(&self) -> bool {
        self.broken.get()
    }

    /// What the device did since attach.
    pub fn counters(&self) -> PhyCounters {
        self.counters.get()
    }

    /// The frame notes since the last call (the first frames, every DHCP frame); cleared.
    pub fn take_notes(&self) -> Notes {
        self.notes.try_borrow_mut().map(|mut n| core::mem::take(&mut *n)).unwrap_or_default()
    }

    /// Notes the frame that is the `n`th of its direction (a refused lend: an empty one).
    fn note(&self, dir: Dir, n: u64, frame: &[u8]) {
        let seen = Seen { own: self.mac(), xid: self.last_xid.get(), last_rx: self.last_rx.get() };
        if let Ok(mut notes) = self.notes.try_borrow_mut() {
            notes.note(dir, n, frame, seen);
        }
        match dir {
            Dir::Tx => {
                if let Some(xid) = dhcp_xid(frame) {
                    self.last_xid.set(Some(xid));
                }
            }
            Dir::Rx => {
                if dhcp_type(frame).is_some() {
                    self.last_rx.set(Some(digest(frame)));
                }
            }
        }
    }

    /// Descriptors from the driver dropped, buffers it returned with an error, refused own
    /// calls and refused lends (the last two must stay 0).
    pub fn faults(&self) -> (u32, u32, u32, u32) {
        let lends = self.dev.lends_refused();
        self.ring
            .try_borrow()
            .map_or((0, 0, 0, lends), |r| (r.side().bad(), r.side().errors(), r.refused(), lends))
    }

    /// Before a turn and after it: sent buffers back, receive buffers lent up to half the pool.
    pub fn service(&self) {
        let target = self.rx_target;
        let notify = self.with_ring(|r| {
            r.side_mut().tx_reap()?;
            r.side_mut().rx_fill(target)
        });
        self.or_notify(notify == Some(true));
    }

    /// A new poll round: the RX budget refills.
    pub fn begin_round(&self) {
        self.rx_left.set(RX_PER_ROUND);
    }

    /// Whether the driver must be notified (frames or buffers were queued); clears it.
    pub fn take_notify(&self) -> bool {
        self.notify.replace(false)
    }

    /// Before parking: `true` = nothing waits on the done rings. Disarm on every wake.
    pub fn sleep_arm(&self) -> bool {
        self.with_ring(|r| r.side_mut().sleep_arm()).unwrap_or(false)
    }

    /// Awake again.
    pub fn sleep_disarm(&self) {
        if let Ok(mut r) = self.ring.try_borrow_mut() {
            r.side_mut().sleep_disarm();
        }
    }

    fn or_notify(&self, notify: bool) {
        self.notify.set(self.notify.get() | notify);
    }

    fn count(&self, f: impl FnOnce(&mut PhyCounters)) {
        let mut c = self.counters.get();
        f(&mut c);
        self.counters.set(c);
    }

    /// `f` with the ring borrowed for this call only. A conflict is counted here, a refused own
    /// call by `InPlace`; a ring fault (`PeerIndex`) marks the device broken.
    fn with_ring<R>(
        &self,
        f: impl FnOnce(&mut InPlace<DeviceMem>) -> Result<R, RingError>,
    ) -> Option<R> {
        let Ok(mut ring) = self.ring.try_borrow_mut() else {
            self.count(|c| c.conflicts = c.conflicts.saturating_add(1));
            return None;
        };
        match f(&mut ring) {
            Ok(r) => Some(r),
            Err(RingError::PeerIndex) => {
                self.broken.set(true);
                None
            }
            Err(_) => None,
        }
    }
}

impl Device for PhyRing {
    type RxToken<'a> = Rx<'a>;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
        if self.rx_left.get() == 0 || self.broken.get() {
            return None;
        }
        if self.closed.get() {
            self.discard_received();
            return None;
        }
        let frame = self.with_ring(|r| r.rx_peek()).flatten()?;
        self.rx_left.set(self.rx_left.get() - 1);
        Some((Rx { phy: self, frame: Some(frame) }, Tx { phy: self }))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        if self.closed.get() {
            return (!self.broken.get()).then_some(Tx { phy: self });
        }
        let free = self.ring.try_borrow().is_ok_and(|r| r.side().free_buffers() > 0);
        (free && !self.broken.get()).then_some(Tx { phy: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = self.mtu;
        caps
    }
}

/// A received frame the stack holds; released when consumed (or dropped unconsumed).
pub struct Rx<'a> {
    phy: &'a PhyRing,
    frame: Option<RxFrame>,
}

impl Rx<'_> {
    fn release(&mut self) {
        if let Some(frame) = self.frame.take() {
            self.phy.with_ring(|r| r.rx_release(frame.buffer));
        }
    }
}

impl Drop for Rx<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

impl phy::RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(mut self, f: F) -> R {
        let Some(frame) = self.frame else { return f(&[]) };
        let phy = self.phy;
        // The frame's number is the driver's: the nth it put into the ring. Frames given back
        // unread while the device was closed count, or every later frame would carry a number
        // the driver gave to another (the net-lease chain pairs the two sides by it).
        let seen = phy.counters();
        let n = seen.rx_frames + u64::from(seen.rx_closed) + 1;
        let noted = |b: &[u8]| {
            phy.note(Dir::Rx, n, b);
            f(b)
        };
        let r = match phy.dev.lend(frame.at, frame.len, noted) {
            Ok(r) => {
                phy.count(|c| {
                    (c.rx_frames, c.rx_bytes) = (c.rx_frames + 1, c.rx_bytes + frame.len as u64)
                });
                r
            }
            Err(noted) => {
                phy.count(|c| c.rx_dropped = c.rx_dropped.saturating_add(1));
                noted(&[])
            }
        };
        self.release();
        r
    }
}

/// The right to send one frame; the buffer is taken when the library writes.
pub struct Tx<'a> {
    phy: &'a PhyRing,
}

impl Tx<'_> {
    fn drop_frame<R, F: FnOnce(&mut [u8]) -> R>(&self, len: usize, f: F) -> R {
        self.phy.count(|c| c.tx_dropped = c.tx_dropped.saturating_add(1));
        f(&mut vec![0u8; len])
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let phy = self.phy;
        if phy.closed.get() {
            phy.count(|c| c.tx_closed = c.tx_closed.saturating_add(1));
            return f(&mut vec![0u8; len]);
        }
        let slot = match phy.ring.try_borrow_mut() {
            Ok(mut ring) => ring.tx_reserve(),
            Err(_) => {
                phy.count(|c| c.conflicts = c.conflicts.saturating_add(1));
                None
            }
        };
        let Some(slot) = slot.filter(|s| len <= s.room) else {
            if let Some(slot) = slot {
                phy.with_ring(|r| r.tx_unreserve(slot.buffer));
            }
            return self.drop_frame(len, f);
        };
        let n = phy.counters().tx_frames + 1;
        let built = |b: &mut [u8]| {
            let r = f(b);
            phy.note(Dir::Tx, n, b);
            r
        };
        match phy.dev.lend_mut(slot.at, len, built) {
            Ok(r) => {
                // A refused submit (our bug, counted by `InPlace`) gives the buffer back.
                let submitted = phy.with_ring(|ring| match ring.tx_submit(slot.buffer, len) {
                    Err(RingError::Range) => ring.tx_unreserve(slot.buffer).map(|()| None),
                    other => other.map(Some),
                });
                match submitted.flatten() {
                    Some(notify) => {
                        phy.or_notify(notify);
                        phy.count(|c| {
                            (c.tx_frames, c.tx_bytes) = (c.tx_frames + 1, c.tx_bytes + len as u64)
                        });
                    }
                    None => phy.count(|c| c.tx_dropped = c.tx_dropped.saturating_add(1)),
                }
                r
            }
            Err(built) => {
                phy.with_ring(|r| r.tx_unreserve(slot.buffer));
                self.drop_frame(len, built)
            }
        }
    }
}
