// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The network device ring (RFC-0105 §1): one object a network driver makes and shares with
//! the stack — a device header, four shared rings of descriptors, and the packet buffers.
//!
//! CONTEXT: the driver process ([`DriverSide`], the creator) and netstackd ([`StackSide`]) each
//! hold one side; neither trusts the other. Frames stay in the buffers: a descriptor names
//! one. Wakes follow RFC-0125 per ring; every call here returns "notify the peer" as a `bool`,
//! the caller owns the two endpoints (`DEVICE_NOTIFY` to the stack, `RING_NOTIFY` to the driver).
//! OWNERS: @runtime @drivers
//! STATUS: Functional (TASK-0375 P1)
//! TEST_COVERAGE: `tests` below — every reject of RFC-0105 §1 by name.
//!
//! LAYOUT: page 0 = device header; four rings (S = 8, N = `buf_count`: a ring holds every
//! buffer, so an honest peer never fills one); `buf_count` x 2048 bytes at a page boundary.
//! Header, little-endian u32 words, written once by the driver (magic last), read once by the
//! stack (the mac again at every link generation, RFC-0137: a station's is per network):
//! 0 magic "NXND" · 4 version · 8 buf_bytes · 12 buf_count · 16 head_room · 20 tail_room ·
//! 24 mtu · 28 mac[0..4] · 32 mac[4..6] · 36/40/44/48 offsets of rx_free, rx_done, tx,
//! tx_done · 52 offset of the buffers. Live words, a line each: 64 `link` (the driver writes:
//! bit0 up, bits 8.. speed in Mbit/s), 128 `stack_state` (the stack writes).
//! Rings: `rx_free` stack→driver (empty buffers; offset and len unused), `rx_done`
//! driver→stack (frames; flag bit0 = receive error, no frame), `tx` stack→driver (frames at
//! `offset >= head_room`), `tx_done` driver→stack (bit0 = not sent; offset and len unused).
//!
//! INVARIANTS:
//! - One owner per side. Each side keeps a private table, one state per buffer (stack: Free |
//!   LentRx | LentTx; driver: NotMine | Rx | Tx). The STACK owns the allocator.
//! - Every pop is checked: the descriptor is copied out of the ring once; `buffer <
//!   buf_count`; the table holds the state that ring implies; reserved flags 0; a frame lies
//!   between head room (tx) and tail room and is at least an Ethernet header. Anything else is
//!   counted and dropped and the table does NOT change — a buffer returned twice or never lent
//!   is neither used nor freed twice.
//! - A side's own calls are held to the same bounds (`Range`), so a length the device reported
//!   cannot leave the driver unchecked.
//! - Offsets from the header are bounded against the mapping once, at attach. Regions that
//!   overlap give the driver nothing it does not have: it may write the whole object anyway,
//!   and the stack bounds everything it reads from it, every time.
//! - Bounded work: one call drops at most `buf_count` bad descriptors, then returns.

use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::SharedMem;

use crate::shared_ring::{ring_bytes, Consumer, Producer, Ring, RingError};

/// "NXND", the first word of the device header.
pub const DEVICE_MAGIC: u32 = 0x444E_584E;
/// The device ring version this code speaks.
pub const DEVICE_VERSION: u32 = 1;
/// Bytes of one packet buffer.
pub const BUF_BYTES: usize = 2048;
/// Fewest and most buffers of a device (a power of two between them).
pub const MIN_BUFFERS: u16 = 16;
/// See [`MIN_BUFFERS`].
pub const MAX_BUFFERS: u16 = 4096;
/// Most bytes in front of a frame for the device's own header.
pub const MAX_HEAD_ROOM: u16 = 256;
/// Most bytes kept free behind a frame.
pub const MAX_TAIL_ROOM: u16 = 64;
/// Smallest and largest MTU a device may declare.
pub const MIN_MTU: u16 = 576;
/// See [`MIN_MTU`].
pub const MAX_MTU: u16 = 1500;
/// The shortest frame: an Ethernet header.
pub const MIN_FRAME: u16 = 14;
/// Descriptor flag bit0 on a done ring: the frame was not received / not sent.
pub const FLAG_ERROR: u16 = 1;
/// `link` bit0: the link is up. The whole word of an up link is [`link_word`]'s.
pub const LINK_UP: u32 = 1;
/// The link generation's bits (1..=7 of the link word), counted mod 128.
pub const GENERATION_MASK: u8 = 0x7f;

/// The link word of an up link: [`LINK_UP`], the generation (another one for every up, so that a
/// down and up between two looks of the stack is seen), Mbit/s from bit 8 (0 = not known).
pub const fn link_word(generation: u8, mbit: u32) -> u32 {
    LINK_UP | ((generation & GENERATION_MASK) as u32) << 1 | mbit << 8
}
/// `stack_state`: the stack attached; `STATE_REFUSED | code`: it refused the device.
pub const STATE_ATTACHED: u32 = 1;
/// `stack_state`, beside [`STATE_ATTACHED`]: the interface is switched off, or its switch is not
/// known yet. No frame of the stack's comes and none is taken; what a driver adds is its power: a
/// radio is off and silent.
pub const STATE_DOWN: u32 = 2;
/// See [`STATE_ATTACHED`].
pub const STATE_REFUSED: u32 = 0x100;

const PAGE: usize = 4096;
const SLOT: usize = 8;
const STATIC_WORDS: usize = 14;
const OFF_MAC: usize = 28;
const OFF_LINK: usize = 64;
const OFF_STATE: usize = 128;
/// The rings in header order.
const RX_FREE: usize = 0;
const RX_DONE: usize = 1;
const TX: usize = 2;
const TX_DONE: usize = 3;

const _: () = {
    let frame = MAX_HEAD_ROOM as usize + MIN_FRAME as usize + MAX_MTU as usize;
    assert!(frame + MAX_TAIL_ROOM as usize <= BUF_BYTES, "the largest frame fits a buffer");
    assert!(STATIC_WORDS * 4 <= OFF_LINK && OFF_LINK / 64 != OFF_STATE / 64 && OFF_STATE < PAGE);
    assert!(core::mem::size_of::<Descriptor>() == SLOT);
    match layout(MAX_BUFFERS) {
        Some((_, _, bytes)) => assert!(bytes <= u32::MAX as usize, "offsets are u32 words"),
        None => panic!("the largest device has a layout"),
    }
};

/// One ring slot and the device's declared geometry: the data both sides check.
mod geometry;
pub use geometry::{Descriptor, NetGeometry};

/// The four ring offsets, the buffers' offset and the object's bytes for `buf_count` buffers.
const fn layout(buf_count: u16) -> Option<([usize; 4], usize, usize)> {
    if !buf_count.is_power_of_two() || buf_count < MIN_BUFFERS || buf_count > MAX_BUFFERS {
        return None;
    }
    let Some(ring) = ring_bytes(SLOT, buf_count as u32) else { return None };
    let buffers = (PAGE + 4 * ring).next_multiple_of(PAGE);
    let rings = [PAGE, PAGE + ring, PAGE + 2 * ring, PAGE + 3 * ring];
    Some((rings, buffers, buffers + buf_count as usize * BUF_BYTES))
}

/// Bytes of the object a driver makes for `buf_count` buffers (whole pages); `None` for a
/// count outside the contract.
pub const fn object_bytes(buf_count: u16) -> Option<usize> {
    match layout(buf_count) {
        Some((_, _, bytes)) => Some(bytes),
        None => None,
    }
}

/// A buffer in one side's table. Stack: `Idle` = Free, `Rx` = LentRx, `Tx` = LentTx.
/// Driver: `Idle` = NotMine, `Rx` / `Tx` = held for that direction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    Idle,
    Rx,
    Tx,
}

/// The next descriptor of `ring`, copied out; it stays in the ring until consumed.
fn peek<M: SharedMem>(ring: &mut Consumer<M>) -> Result<Option<Descriptor>, RingError> {
    if ring.available()? == 0 {
        return Ok(None);
    }
    let mut raw = [0u8; SLOT];
    ring.slot_read(0, &mut raw)?;
    Ok(Some(Descriptor::decode(raw)))
}

/// Arms both rings a side sleeps on: `true` = both empty, park; `false` = work, do not.
fn arm<M: SharedMem>(a: &mut Consumer<M>, b: &mut Consumer<M>) -> Result<bool, RingError> {
    if a.sleep_arm()? && b.sleep_arm()? {
        return Ok(true);
    }
    a.sleep_disarm();
    b.sleep_disarm();
    Ok(false)
}

/// The driver's side: it made the object, consumes `rx_free` and `tx`, produces the done rings.
pub struct DriverSide<M> {
    mem: M,
    geo: NetGeometry,
    buffers_at: usize,
    rx_free: Consumer<M>,
    rx_done: Producer<M>,
    tx: Consumer<M>,
    tx_done: Producer<M>,
    hold: Vec<Hold>,
    bad: u32,
}

impl<M: SharedMem + Clone> DriverSide<M> {
    /// Writes the device header and four empty rings into `mem` ([`object_bytes`] long, zero)
    /// and keeps what it wrote. Share the object only afterwards.
    pub fn create(mem: M, geo: NetGeometry) -> Result<Self, RingError> {
        let plan = if geo.valid() { layout(geo.buf_count) } else { None };
        let (rings, buffers_at, bytes) = plan.ok_or(RingError::Range)?;
        if bytes > mem.len() {
            return Err(RingError::Range);
        }
        let n = u32::from(geo.buf_count);
        let ring = |i: usize| Ring::init(mem.clone(), rings[i], SLOT, n);
        let (rx_free, rx_done) = (ring(RX_FREE)?.into_consumer(), ring(RX_DONE)?.into_producer());
        let (tx, tx_done) = (ring(TX)?.into_consumer(), ring(TX_DONE)?.into_producer());
        let [m0, m1, m2, m3, m4, m5] = geo.mac;
        let words: [u32; STATIC_WORDS] = [
            DEVICE_MAGIC,
            DEVICE_VERSION,
            BUF_BYTES as u32,
            n,
            geo.head_room.into(),
            geo.tail_room.into(),
            geo.mtu.into(),
            u32::from_le_bytes([m0, m1, m2, m3]),
            u32::from_le_bytes([m4, m5, 0, 0]),
            rings[RX_FREE] as u32,
            rings[RX_DONE] as u32,
            rings[TX] as u32,
            rings[TX_DONE] as u32,
            buffers_at as u32,
        ];
        mem.store32(OFF_LINK, 0);
        mem.store32(OFF_STATE, 0);
        for (i, word) in words.into_iter().enumerate().rev() {
            mem.store32(4 * i, word);
        }
        let hold = vec![Hold::Idle; usize::from(geo.buf_count)];
        Ok(Self { mem, geo, buffers_at, rx_free, rx_done, tx, tx_done, hold, bad: 0 })
    }

    /// The object offset of `buffer`'s first byte (what the device is programmed with, through
    /// the mapping's runs); `None` outside the device.
    pub fn buffer_at(&self, buffer: u16) -> Option<usize> {
        let index = usize::from(buffer);
        (index < self.hold.len()).then(|| self.buffers_at + index * BUF_BYTES)
    }

    /// Publishes the link word: [`LINK_UP`] and the speed in bits 8.. (then notify the stack).
    pub fn set_link(&self, link: u32) {
        self.mem.store32(OFF_LINK, link);
    }

    /// Another hardware address for the next link (RFC-0137: a station's address is per
    /// network). Call it while the link is down: the stack reads it with the next up.
    pub fn set_mac(&self, mac: [u8; 6]) {
        let [m0, m1, m2, m3, m4, m5] = mac;
        self.mem.store32(OFF_MAC, u32::from_le_bytes([m0, m1, m2, m3]));
        self.mem.store32(OFF_MAC + 4, u32::from_le_bytes([m4, m5, 0, 0]));
    }

    /// What the stack says about the device: 0, [`STATE_ATTACHED`] or [`STATE_REFUSED`]` | code`.
    pub fn stack_state(&self) -> u32 {
        self.mem.load32(OFF_STATE)
    }

    /// Descriptors from the stack that were dropped.
    pub fn bad(&self) -> u32 {
        self.bad
    }

    /// The next empty buffer the stack lent for receive; the driver holds it from here on.
    pub fn rx_take(&mut self) -> Result<Option<u16>, RingError> {
        Ok(self.take(false)?.map(|d| d.buffer))
    }

    /// The next frame to send; the driver holds its buffer from here on. The bytes in front
    /// of `offset` (at least `head_room`) are the driver's for its device's header.
    pub fn tx_take(&mut self) -> Result<Option<Descriptor>, RingError> {
        self.take(true)
    }

    fn take(&mut self, tx: bool) -> Result<Option<Descriptor>, RingError> {
        for _ in 0..=self.hold.len() {
            let ring = if tx { &mut self.tx } else { &mut self.rx_free };
            let Some(d) = peek(ring)? else { break };
            // No producer of a device ring waits for space, so nobody is owed a notify here.
            ring.consume(1)?;
            let frame = !tx || self.geo.frame_ok(&d, self.geo.head_room);
            match self.hold.get_mut(usize::from(d.buffer)) {
                Some(hold) if *hold == Hold::Idle && d.flags == 0 && frame => {
                    *hold = if tx { Hold::Tx } else { Hold::Rx };
                    return Ok(Some(d));
                }
                _ => self.bad = self.bad.saturating_add(1),
            }
        }
        Ok(None)
    }

    /// Gives a receive buffer back: `Some((offset, len))` = the frame in it, `None` = receive
    /// error. `Range` (nothing changes) for a buffer the driver does not hold for receive or a
    /// frame outside it — bound the device's length with this. `true` = notify the stack.
    pub fn rx_complete(
        &mut self,
        buffer: u16,
        frame: Option<(u16, u16)>,
    ) -> Result<bool, RingError> {
        let d = match frame {
            Some((offset, len)) => Descriptor { buffer, offset, len, flags: 0 },
            None => Descriptor { buffer, offset: 0, len: 0, flags: FLAG_ERROR },
        };
        if frame.is_some() && !self.geo.frame_ok(&d, 0) {
            return Err(RingError::Range);
        }
        self.complete(false, d)
    }

    /// Gives a sent frame's buffer back (`sent` = false: the device refused it). `Range` for
    /// a buffer the driver does not hold for send. `true` = notify the stack.
    pub fn tx_complete(&mut self, buffer: u16, sent: bool) -> Result<bool, RingError> {
        let flags = if sent { 0 } else { FLAG_ERROR };
        self.complete(true, Descriptor { buffer, offset: 0, len: 0, flags })
    }

    fn complete(&mut self, tx: bool, d: Descriptor) -> Result<bool, RingError> {
        let (ring, held) =
            if tx { (&mut self.tx_done, Hold::Tx) } else { (&mut self.rx_done, Hold::Rx) };
        let Some(hold) = self.hold.get_mut(usize::from(d.buffer)).filter(|h| **h == held) else {
            return Err(RingError::Range);
        };
        // A done ring holds every buffer: full means the stack lent one it never took back.
        if ring.free()? == 0 {
            return Err(RingError::PeerIndex);
        }
        ring.slot_write(0, &d.encode())?;
        *hold = Hold::Idle;
        ring.publish(1)
    }

    /// Before parking: `true` = no buffer and no frame waits, park on the driver's notify
    /// endpoint. Call [`Self::sleep_disarm`] on every wake.
    pub fn sleep_arm(&mut self) -> Result<bool, RingError> {
        arm(&mut self.rx_free, &mut self.tx)
    }

    /// Before parking, for a driver that leaves lent buffers in `rx_free` until it can use them
    /// (a MAC that re-arms its receive descriptors a cache block at a time): `rx` = a buffer the
    /// stack lends must wake it (the driver is starved for one). Without `rx` only `tx` is armed
    /// and `rx_free` may hold buffers. `true` = park. Call [`Self::sleep_disarm`] on every wake.
    pub fn sleep_arm_for(&mut self, rx: bool) -> Result<bool, RingError> {
        self.sleep_arm_on(true, rx)
    }

    /// [`Self::sleep_arm_for`], for a driver whose device may have no room for a frame either:
    /// without `tx` the stack's frames stay where they are and wake nobody; the device's own event
    /// brings the next pass.
    pub fn sleep_arm_on(&mut self, tx: bool, rx: bool) -> Result<bool, RingError> {
        let clear = (!tx || self.tx.sleep_arm()?) && (!rx || self.rx_free.sleep_arm()?);
        if !tx || !clear {
            self.tx.sleep_disarm();
        }
        if !rx || !clear {
            self.rx_free.sleep_disarm();
        }
        Ok(clear)
    }

    /// Awake again: the stack need not notify.
    pub fn sleep_disarm(&mut self) {
        self.rx_free.sleep_disarm();
        self.tx.sleep_disarm();
    }
}

/// The stack's side: it owns the buffer allocator, produces `rx_free` and `tx`, consumes the
/// done rings.
pub struct StackSide<M> {
    mem: M,
    geo: NetGeometry,
    buffers_at: usize,
    rx_free: Producer<M>,
    rx_done: Consumer<M>,
    tx: Producer<M>,
    tx_done: Consumer<M>,
    hold: Vec<Hold>,
    free: Vec<u16>,
    lent_rx: u32,
    bad: u32,
    errors: u32,
}

impl<M: SharedMem + Clone> StackSide<M> {
    /// Reads the device header ONCE and checks every word; attaches the four rings (each must
    /// hold `buf_count` descriptors). All buffers start free. `BadHeader` = not a device ring.
    pub fn attach(mem: M) -> Result<Self, RingError> {
        if mem.len() < PAGE {
            return Err(RingError::BadHeader);
        }
        let mut words = [0u32; STATIC_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            *word = mem.load32(4 * i);
        }
        let [magic, version, buf_bytes, count, head, tail, mtu, mac_lo, mac_hi, rings @ .., buffers] =
            words;
        // A word too large for its field becomes a value `valid` refuses.
        let small = |word: u32| u16::try_from(word).unwrap_or(u16::MAX);
        let ([m0, m1, m2, m3], [m4, m5, ..]) = (mac_lo.to_le_bytes(), mac_hi.to_le_bytes());
        let geo = NetGeometry {
            buf_count: small(count),
            head_room: small(head),
            tail_room: small(tail),
            mtu: small(mtu),
            mac: [m0, m1, m2, m3, m4, m5],
        };
        let buffers_at = buffers as usize;
        let header_ok = magic == DEVICE_MAGIC
            && version == DEVICE_VERSION
            && buf_bytes as usize == BUF_BYTES
            && geo.valid()
            && buffers_at.is_multiple_of(PAGE)
            // The rings and the buffers sit exactly where the standard layout puts them: a ring a
            // driver placed inside the buffer area would alias bytes the stack lends in place.
            && layout(geo.buf_count)
                .is_some_and(|(r, b, _)| rings.map(|x| x as usize) == r && b == buffers_at);
        let buffers_end = buffers_at.checked_add(usize::from(geo.buf_count) * BUF_BYTES);
        if !header_ok || buffers_end.is_none_or(|end| end > mem.len()) {
            return Err(RingError::BadHeader);
        }
        let n = u32::from(geo.buf_count);
        let ring = |i: usize| match Ring::attach(mem.clone(), rings[i] as usize, SLOT, n) {
            Ok(ring) if ring.slots() == n => Ok(ring),
            _ => Err(RingError::BadHeader),
        };
        let (rx_free, rx_done) = (ring(RX_FREE)?.into_producer(), ring(RX_DONE)?.into_consumer());
        let (tx, tx_done) = (ring(TX)?.into_producer(), ring(TX_DONE)?.into_consumer());
        let hold = vec![Hold::Idle; usize::from(geo.buf_count)];
        let free = (0..geo.buf_count).rev().collect();
        let (lent_rx, bad, errors) = (0, 0, 0);
        Ok(Self {
            mem,
            geo,
            buffers_at,
            rx_free,
            rx_done,
            tx,
            tx_done,
            hold,
            free,
            lent_rx,
            bad,
            errors,
        })
    }

    /// What the driver declared, as read at attach.
    pub fn geometry(&self) -> &NetGeometry {
        &self.geo
    }

    /// The link word now: [`LINK_UP`], the speed in bits 8.. (one load; the driver's to change).
    pub fn link(&self) -> u32 {
        self.mem.load32(OFF_LINK)
    }

    /// The hardware address now: read again at every link generation, after the link word.
    /// `None` = no station's address (a group address, or none at all).
    pub fn mac_now(&self) -> Option<[u8; 6]> {
        let [m0, m1, m2, m3] = self.mem.load32(OFF_MAC).to_le_bytes();
        let [m4, m5, ..] = self.mem.load32(OFF_MAC + 4).to_le_bytes();
        let mac = [m0, m1, m2, m3, m4, m5];
        (m0 & 1 == 0 && mac != [0; 6]).then_some(mac)
    }

    /// Publishes [`STATE_ATTACHED`], with [`STATE_DOWN`] while the interface is switched off, or
    /// [`STATE_REFUSED`]` | code` (then notify the driver).
    pub fn set_state(&self, state: u32) {
        self.mem.store32(OFF_STATE, state);
    }

    /// Buffers in the free list.
    pub fn free_buffers(&self) -> usize {
        self.free.len()
    }

    /// Descriptors from the driver that were dropped.
    pub fn bad(&self) -> u32 {
        self.bad
    }

    /// Buffers the driver gave back with [`FLAG_ERROR`].
    pub fn errors(&self) -> u32 {
        self.errors
    }

    /// Lends free buffers for receive until `target` are lent. `true` = notify the driver.
    pub fn rx_fill(&mut self, target: u32) -> Result<bool, RingError> {
        let room = self.rx_free.free()?;
        let mut n = 0;
        while n < room && self.lent_rx < target {
            let Some(buffer) = self.free.pop() else { break };
            self.rx_free.slot_write(n, &Descriptor { buffer, ..Descriptor::default() }.encode())?;
            self.hold[usize::from(buffer)] = Hold::Rx;
            (n, self.lent_rx) = (n + 1, self.lent_rx + 1);
        }
        self.rx_free.publish(n)
    }

    /// Copies the next received frame into `out` and frees its buffer: `Some(len)`, or `None`
    /// when no frame waits. `Range` (the frame stays) when `out` is shorter than the frame —
    /// pass [`BUF_BYTES`].
    pub fn rx_pop(&mut self, out: &mut [u8]) -> Result<Option<usize>, RingError> {
        for _ in 0..=self.hold.len() {
            let Some(d) = peek(&mut self.rx_done)? else { break };
            let (index, len) = (usize::from(d.buffer), usize::from(d.len));
            let frame = d.flags == 0 && self.geo.frame_ok(&d, 0);
            let lent = self.hold.get(index) == Some(&Hold::Rx);
            if lent && frame && out.len() < len {
                return Err(RingError::Range);
            }
            // No producer of a device ring waits for space, so nobody is owed a notify here.
            self.rx_done.consume(1)?;
            if !lent || !(frame || d.flags == FLAG_ERROR) {
                self.bad = self.bad.saturating_add(1);
                continue;
            }
            self.hold[index] = Hold::Idle;
            self.free.push(d.buffer);
            self.lent_rx -= 1;
            if frame {
                let at = self.buffers_at + index * BUF_BYTES + usize::from(d.offset);
                self.mem.read(at, &mut out[..len]);
                return Ok(Some(len));
            }
            self.errors = self.errors.saturating_add(1);
        }
        Ok(None)
    }

    /// Copies `frame` into a free buffer behind the head room and queues it: `Some(notify the
    /// driver)`, or `None` when no buffer is free (the caller drops or waits for
    /// [`Self::tx_reap`]). `Range` for a frame shorter than an Ethernet header or longer than
    /// a buffer holds.
    pub fn tx_send(&mut self, frame: &[u8]) -> Result<Option<bool>, RingError> {
        let len = u16::try_from(frame.len()).map_err(|_| RingError::Range)?;
        let d = Descriptor { buffer: 0, offset: self.geo.head_room, len, flags: 0 };
        if !self.geo.frame_ok(&d, d.offset) {
            return Err(RingError::Range);
        }
        if self.tx.free()? == 0 {
            return Ok(None);
        }
        let Some(buffer) = self.free.pop() else { return Ok(None) };
        let index = usize::from(buffer);
        self.mem.write(self.buffers_at + index * BUF_BYTES + usize::from(d.offset), frame);
        self.tx.slot_write(0, &Descriptor { buffer, ..d }.encode())?;
        self.hold[index] = Hold::Tx;
        self.tx.publish(1).map(Some)
    }

    /// Takes sent buffers back into the free list; how many came back.
    pub fn tx_reap(&mut self) -> Result<u32, RingError> {
        let mut back = 0;
        for _ in 0..=self.hold.len() {
            let Some(d) = peek(&mut self.tx_done)? else { break };
            self.tx_done.consume(1)?;
            match self.hold.get_mut(usize::from(d.buffer)) {
                Some(hold) if *hold == Hold::Tx && d.flags & !FLAG_ERROR == 0 => {
                    *hold = Hold::Idle;
                    self.free.push(d.buffer);
                    back += 1;
                    self.errors = self.errors.saturating_add(u32::from(d.flags));
                }
                _ => self.bad = self.bad.saturating_add(1),
            }
        }
        Ok(back)
    }

    /// Before parking: `true` = no frame and no sent buffer waits, park on the stack's notify
    /// endpoint. Call [`Self::sleep_disarm`] on every wake.
    pub fn sleep_arm(&mut self) -> Result<bool, RingError> {
        arm(&mut self.rx_done, &mut self.tx_done)
    }

    /// Awake again: the driver need not notify.
    pub fn sleep_disarm(&mut self) {
        self.rx_done.sleep_disarm();
        self.tx_done.sleep_disarm();
    }
}

/// In-place frames for the stack: a held buffer instead of a copy.
pub mod inplace;

/// The control frames between a net driver and the stack (one module for both sides).
pub mod control;

/// A driver's hops of the `net-lease` chain: the frames a pass resolved, numbered as the stack
/// numbers them.
pub mod hops;

/// The driver's process around its device: one pass per wake, the control requests, the lines.
pub mod shell;

// The pass rule's proof and a DMA object's runs: the driver-side helpers every net driver shares.
mod pass;
mod runs;
pub use pass::Drained;
pub use runs::bus_at;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
