// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: socket storage (RFC-0105 §2 "TCP socket object") — the crate's ONE unsafe module.
//! A TCP socket object `[4096 header][rx 2^r][tx 2^t]` (`nexus_net::layout`) made zero by the
//! stack: on the OS a lazily committed VMO mapped read-write once (one region; its capability
//! is what the client gets), on the host a leaked zeroed allocation. Its RX and TX ranges ARE
//! the stack library's socket buffers: lent ONCE as `&'static mut [u8]` (an object is never
//! reused for a second connection), crate-internally, and only by `tcp::Sockets`, which owns
//! the socket set holding the borrower and drops it first — the storage outlives the library
//! socket by construction. The stack's own word view ([`TcpObject::header`]) covers the header
//! only, so in the stack its words and the library's slices never overlap; the other side of
//! the storage is the client, through the window protocol's ordering (`nexus_net::window`).
//!
//! The other objects of contract v2 live here too, so the crate keeps ONE unsafe module: a
//! [`SharedObject`] (a UDP socket object the stack makes; the device object a driver moved to
//! the stack) and the [`DeviceObject`], whose packet buffers are lent to the library IN PLACE
//! (RFC-0105 §1) — a slice only inside a closure, only above the rings, never overlapping
//! another slice alive in this process; which buffer the stack holds is `netring::inplace`'s.
//!
//! Why not `nexus_abi::shared_mem::MappedMem`: it exposes no base address (by design — it hands
//! out no reference), and the library needs slices; this module maps the object itself and
//! implements [`SharedMem`] over that mapping with the same bounds (`holds`, `span`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/tcp_window.rs` (every socket of the property test lives here),
//!   `tests/through.rs` (the device object under the engine), the lending tests below (miri);
//!   every QEMU lane with a TCP client (RFC-0105)

use core::cell::Cell;
use core::ptr;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use nexus_abi::shared_mem::{holds, span, SharedMem};
use nexus_net::layout::{sizes_word, tcp_object_bytes, tcp_rx_at, tcp_tx_at, OBJECT_HEADER, SIZES};

/// Why a socket object could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// `rx_log2`/`tx_log2` outside the contract's range.
    Range,
    /// The kernel refused the object or its mapping.
    NoMemory,
}

/// Word and byte access to a span of a socket object: atomics for words (SeqCst — the window
/// protocol's release/acquire edges), volatile copies for bytes, everything bounded against the
/// span (refused and counted outside it, like `MappedMem`). Never hands out a reference into
/// the memory. Constructed only here, over memory that outlives the value.
pub struct ObjectMem {
    base: usize,
    len: usize,
    refused: AtomicU32,
}

impl ObjectMem {
    /// Accesses refused or clamped so far (wrapping). Not 0 = a caller's bounds are wrong.
    pub fn refused(&self) -> u32 {
        self.refused.load(Ordering::Relaxed)
    }

    fn refuse(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// The address of the `width`-byte word at `at`: inside the span and aligned (the base is
    /// 8-aligned — a page on the OS, a `u64` allocation on the host).
    fn word(&self, at: usize, width: usize) -> Option<usize> {
        if holds(self.len, at, width) {
            Some(self.base + at)
        } else {
            self.refuse();
            None
        }
    }

    fn word32(&self, at: usize) -> Option<&AtomicU32> {
        let addr = self.word(at, 4)?;
        // SAFETY: `addr..addr + 4` lies inside the span and is 4-aligned (`word`); the span lies
        // inside an object that stays mapped (OS) or allocated (host, leaked) at least as long
        // as `self` (an `ObjectMem` is a field of its `TcpObject` / `SharedObject`, or a
        // host-only view of leaked memory). The other side writes the word at any time: an
        // atomic is the type for that, and the library's slices never cover a word the stack
        // reaches this way (TCP: the header only; device: below the lend floor).
        Some(unsafe { &*ptr::with_exposed_provenance::<AtomicU32>(addr) })
    }

    fn word64(&self, at: usize) -> Option<&AtomicU64> {
        let addr = self.word(at, 8)?;
        // SAFETY: as `word32`, for 8 bytes, 8-aligned.
        Some(unsafe { &*ptr::with_exposed_provenance::<AtomicU64>(addr) })
    }

    fn clamp(&self, at: usize, want: usize) -> usize {
        let n = span(self.len, at, want);
        if n != want {
            self.refuse();
        }
        n
    }
}

impl SharedMem for ObjectMem {
    fn len(&self) -> usize {
        self.len
    }
    fn load32(&self, at: usize) -> u32 {
        self.word32(at).map_or(0, |w| w.load(Ordering::SeqCst))
    }
    fn store32(&self, at: usize, v: u32) {
        if let Some(w) = self.word32(at) {
            w.store(v, Ordering::SeqCst);
        }
    }
    fn swap32(&self, at: usize, v: u32) -> u32 {
        self.word32(at).map_or(0, |w| w.swap(v, Ordering::SeqCst))
    }
    fn load64(&self, at: usize) -> u64 {
        self.word64(at).map_or(0, |w| w.load(Ordering::SeqCst))
    }
    fn store64(&self, at: usize, v: u64) {
        if let Some(w) = self.word64(at) {
            w.store(v, Ordering::SeqCst);
        }
    }
    fn read(&self, at: usize, out: &mut [u8]) {
        let n = self.clamp(at, out.len());
        for (i, byte) in out[..n].iter_mut().enumerate() {
            // SAFETY: `at + i < self.len` (`clamp`), inside memory that outlives `self` (see
            // `word32`). A volatile read of one byte the other side may be writing: the value
            // is payload, never an index.
            *byte =
                unsafe { ptr::with_exposed_provenance::<u8>(self.base + at + i).read_volatile() };
        }
    }
    fn write(&self, at: usize, src: &[u8]) {
        let n = self.clamp(at, src.len());
        for (i, byte) in src[..n].iter().enumerate() {
            // SAFETY: as `read`, a volatile write of one byte inside the span.
            unsafe {
                ptr::with_exposed_provenance_mut::<u8>(self.base + at + i).write_volatile(*byte)
            };
        }
    }
}

/// OS: a lazily committed object (each page zero at first touch), mapped once read-write.
#[cfg(nexus_env = "os")]
fn make(len: usize) -> Result<(usize, nexus_abi::Handle), StoreError> {
    let handle = nexus_abi::vmo_create_lazy(len).map_err(|_| StoreError::NoMemory)?;
    map_rw(handle, len).map(|base| (base, handle))
}

/// OS: maps `handle` read-write (never executable); closes it when the kernel refuses.
#[cfg(nexus_env = "os")]
fn map_rw(handle: nexus_abi::Handle, len: usize) -> Result<usize, StoreError> {
    use nexus_abi::page_flags;
    let flags = page_flags::VALID | page_flags::USER | page_flags::READ | page_flags::WRITE;
    match nexus_abi::vm_map(handle, 0, len, flags) {
        Ok(base) => Ok(base),
        Err(_) => {
            let _ = nexus_abi::cap_close(handle);
            Err(StoreError::NoMemory)
        }
    }
}

/// Host: a zeroed allocation that is never freed — it outlives every borrower trivially.
#[cfg(not(nexus_env = "os"))]
fn make(len: usize) -> usize {
    let cells: &'static mut [u64] =
        alloc::boxed::Box::leak(alloc::vec![0u64; len.div_ceil(8)].into_boxed_slice());
    cells.as_mut_ptr().expose_provenance()
}

/// A whole shared object in the stack: one the stack made (a UDP socket object) or one a peer
/// made and moved here (the device object). Word and byte access to all of it ([`ObjectMem`],
/// through `Deref`); it never hands out a reference into the memory.
pub struct SharedObject {
    mem: ObjectMem,
    #[cfg(nexus_env = "os")]
    handle: nexus_abi::Handle,
}

impl SharedObject {
    /// A zeroed object of `len` bytes (a page multiple on the OS), mapped read-write.
    pub fn new(len: usize) -> Result<Self, StoreError> {
        if len == 0 {
            return Err(StoreError::Range);
        }
        #[cfg(nexus_env = "os")]
        let (base, handle) = make(len)?;
        #[cfg(not(nexus_env = "os"))]
        let base = make(len);
        Ok(Self {
            mem: ObjectMem { base, len, refused: AtomicU32::new(0) },
            #[cfg(nexus_env = "os")]
            handle,
        })
    }

    /// A peer's object, mapped read-write; takes the capability (closed on failure). `len`
    /// must be bounded by the caller (`cap_query` against the contract's largest object).
    #[cfg(nexus_env = "os")]
    pub fn map(handle: nexus_abi::Handle, len: usize) -> Result<Self, StoreError> {
        let Some(len) = len.checked_next_multiple_of(4096).filter(|l| *l != 0) else {
            let _ = nexus_abi::cap_close(handle);
            return Err(StoreError::Range);
        };
        let base = map_rw(handle, len)?;
        Ok(Self { mem: ObjectMem { base, len, refused: AtomicU32::new(0) }, handle })
    }

    /// The object's capability in the stack (to `cap_clone` into a reply).
    #[cfg(nexus_env = "os")]
    pub fn handle(&self) -> nexus_abi::Handle {
        self.handle
    }

    /// Host only: the other process's view of the whole object (its own mapping on the OS).
    #[cfg(not(nexus_env = "os"))]
    pub fn peer_view(&self) -> ObjectMem {
        ObjectMem { base: self.mem.base, len: self.mem.len, refused: AtomicU32::new(0) }
    }
}

impl core::ops::Deref for SharedObject {
    type Target = ObjectMem;
    fn deref(&self) -> &ObjectMem {
        &self.mem
    }
}

#[cfg(nexus_env = "os")]
impl Drop for SharedObject {
    fn drop(&mut self) {
        // A `DeviceObject` lends slices only inside a closure that borrows it, so none is alive.
        let _ = nexus_abi::vm_unmap(self.mem.base, self.mem.len);
        let _ = nexus_abi::cap_close(self.handle);
    }
}

/// Lends that may be alive at once (a TX frame written while an RX frame is read, nested).
const LENDS: usize = 4;

/// The device object (RFC-0105 §1) in the stack: its words for the ring code (`Deref` to
/// [`ObjectMem`]) and its buffers lent as slices to the stack library, in place. A slice exists
/// only inside the closure of [`Self::lend`] / [`Self::lend_mut`]; the caller lends only a
/// buffer the ring's owner table says the stack holds (`netring::inplace`). This type refuses
/// on its own, whatever the caller: a range below the buffer area or outside the mapping, and a
/// range overlapping a lend still alive — so no `&mut` ever aliases another slice here.
pub struct DeviceObject {
    obj: SharedObject,
    /// Lends start at or above this; the mapping's end until [`Self::set_lend_floor`].
    floor: Cell<usize>,
    /// Alive lends as `[start, end)`; `end == 0` = a free entry.
    alive: [Cell<(usize, usize)>; LENDS],
    refused: Cell<u32>,
}

/// Ends a lend when its closure returns (or unwinds).
struct LendGuard<'a> {
    entry: &'a Cell<(usize, usize)>,
}

impl Drop for LendGuard<'_> {
    fn drop(&mut self) {
        self.entry.set((0, 0));
    }
}

impl DeviceObject {
    /// Wraps the mapped object; nothing is lendable before [`Self::set_lend_floor`].
    pub fn new(obj: SharedObject) -> Self {
        let floor = Cell::new(obj.mem.len);
        Self { obj, floor, alive: Default::default(), refused: Cell::new(0) }
    }

    /// Where the buffers start (the canonical layout's offset, checked by `InPlace::new`);
    /// below it lie the header and the rings, which the ring code reaches with atomics.
    /// Refused below page 0's end or while a lend is alive.
    pub(crate) fn set_lend_floor(&self, at: usize) -> bool {
        let idle = self.alive.iter().all(|e| e.get().1 == 0);
        let ok = idle && at >= 4096 && at <= self.obj.mem.len;
        if ok {
            self.floor.set(at);
        } else {
            self.refuse();
        }
        ok
    }

    /// Lends refused so far. Not 0 = a caller's bounds or ownership are wrong.
    pub fn lends_refused(&self) -> u32 {
        self.refused.get()
    }

    fn refuse(&self) {
        self.refused.set(self.refused.get().wrapping_add(1));
    }

    /// Starts a lend of `[at, at + len)`: inside `[floor, end)`, disjoint from every alive one.
    fn begin(&self, at: usize, len: usize) -> Option<(usize, LendGuard<'_>)> {
        let end = at.checked_add(len).filter(|e| at >= self.floor.get() && *e <= self.obj.mem.len);
        let overlaps = |e: (usize, usize), end: usize| e.1 != 0 && at < e.1 && e.0 < end;
        let entry = match end {
            Some(end) if !self.alive.iter().any(|e| overlaps(e.get(), end)) && len != 0 => {
                self.alive.iter().find(|e| e.get().1 == 0).map(|e| (e, end))
            }
            _ => None,
        };
        let Some((entry, end)) = entry else {
            self.refuse();
            return None;
        };
        entry.set((at, end));
        Some((self.obj.mem.base + at, LendGuard { entry }))
    }

    /// `f` over the bytes `[at, at + len)` (a received frame the stack holds); refused (counted)
    /// = `f` comes back uncalled.
    pub(crate) fn lend<R, F: FnOnce(&[u8]) -> R>(
        &self,
        at: usize,
        len: usize,
        f: F,
    ) -> Result<R, F> {
        let Some((addr, _guard)) = self.begin(at, len) else { return Err(f) };
        // SAFETY: `[addr, addr + len)` lies inside the mapping, above the header and rings (the
        // floor), and overlaps no other slice alive in this process (`begin`, ended by the guard
        // when `f` returns); the mapping outlives `self`, which `f` cannot outlive. The stack
        // does not write these bytes while the slice lives. The driver maps the same bytes in
        // its process but writes a buffer only while it holds it, and the stack lends only a
        // buffer the ring's owner table says the stack holds; a driver breaking that changes
        // frame bytes the library parses as untrusted input anyway.
        let bytes =
            unsafe { core::slice::from_raw_parts(ptr::with_exposed_provenance::<u8>(addr), len) };
        Ok(f(bytes))
    }

    /// `f` over the bytes `[at, at + len)` to write (a transmit buffer the stack holds); refused
    /// (counted) = `f` comes back uncalled.
    pub(crate) fn lend_mut<R, F: FnOnce(&mut [u8]) -> R>(
        &self,
        at: usize,
        len: usize,
        f: F,
    ) -> Result<R, F> {
        let Some((addr, _guard)) = self.begin(at, len) else { return Err(f) };
        // SAFETY: as `lend`; the range overlaps no other alive lend, shared or mutable, so this
        // is the only reference to these bytes in the process while `f` runs.
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(ptr::with_exposed_provenance_mut::<u8>(addr), len)
        };
        Ok(f(bytes))
    }

    /// Host only: the driver's view (its own mapping on the OS).
    #[cfg(not(nexus_env = "os"))]
    pub fn peer_view(&self) -> ObjectMem {
        self.obj.peer_view()
    }
}

impl core::ops::Deref for DeviceObject {
    type Target = ObjectMem;
    fn deref(&self) -> &ObjectMem {
        &self.obj.mem
    }
}

/// The library's two buffers of one object, lent once. `rx_addr`/`tx_addr` are the slices'
/// addresses — the window's offset checks measure the library's slices against them.
pub(crate) struct Storage {
    pub(crate) rx: &'static mut [u8],
    pub(crate) tx: &'static mut [u8],
    pub(crate) rx_addr: usize,
    pub(crate) tx_addr: usize,
}

/// One TCP socket object, owned by the stack for the life of one connection.
pub struct TcpObject {
    /// The header's word view (`[0, 4096)`), the stack's half of the window.
    header: ObjectMem,
    /// The whole object's bytes.
    len: usize,
    rx_log2: u8,
    tx_log2: u8,
    /// The storage was lent to a library socket (never twice).
    lent: bool,
    #[cfg(nexus_env = "os")]
    handle: nexus_abi::Handle,
}

impl TcpObject {
    /// A zeroed object with `2^rx_log2` RX and `2^tx_log2` TX bytes.
    pub fn new(rx_log2: u8, tx_log2: u8) -> Result<Self, StoreError> {
        let len = tcp_object_bytes(rx_log2, tx_log2).ok_or(StoreError::Range)?;
        #[cfg(nexus_env = "os")]
        let (base, handle) = make(len)?;
        #[cfg(not(nexus_env = "os"))]
        let base = make(len);
        let header = ObjectMem { base, len: OBJECT_HEADER, refused: AtomicU32::new(0) };
        // What was granted, for the client (amendment 2026-12-29): written here, before any
        // capability to the object exists outside the stack, and never read by the stack.
        header.store32(SIZES, sizes_word(rx_log2, tx_log2));
        Ok(Self {
            header,
            len,
            rx_log2,
            tx_log2,
            lent: false,
            #[cfg(nexus_env = "os")]
            handle,
        })
    }

    /// `log2` of the RX storage.
    pub fn rx_log2(&self) -> u8 {
        self.rx_log2
    }

    /// `log2` of the TX storage.
    pub fn tx_log2(&self) -> u8 {
        self.tx_log2
    }

    /// The whole object's bytes (what the client maps).
    pub fn object_bytes(&self) -> usize {
        self.len
    }

    /// The stack's word view of the header.
    pub fn header(&self) -> &ObjectMem {
        &self.header
    }

    /// The object's capability in the stack (to `cap_clone` into the client's reply).
    #[cfg(nexus_env = "os")]
    pub fn handle(&self) -> nexus_abi::Handle {
        self.handle
    }

    /// Host only: the client's view of the whole object (what the other process maps on the
    /// OS). It aliases the library's slices exactly as the client's mapping does — ordered only
    /// by the window protocol.
    #[cfg(not(nexus_env = "os"))]
    pub fn client_view(&self) -> ObjectMem {
        ObjectMem { base: self.header.base, len: self.len, refused: AtomicU32::new(0) }
    }

    /// The RX and TX storage for the ONE library socket of this object; `None` once lent.
    pub(crate) fn lend(&mut self) -> Option<Storage> {
        if self.lent {
            return None;
        }
        self.lent = true;
        let base = self.header.base;
        let (rx_addr, rx_len) = (base + tcp_rx_at(), 1usize << self.rx_log2);
        let (tx_addr, tx_len) = (base + tcp_tx_at(self.rx_log2), 1usize << self.tx_log2);
        // SAFETY: both ranges lie inside the object (`tcp_object_bytes` = header + rx + tx), are
        // disjoint from each other and from the header (the only part `header` touches), and are
        // made into slices exactly once per object (`lent`), so no second `&mut` to these bytes
        // ever exists in this process. `'static` holds in effect: the host never frees the
        // memory; on the OS the mapping ends only when this object drops, and `lend` is called
        // only by `tcp::Sockets`, which drops the borrowing library socket (removed from, or
        // dropped with, its set) before the object. The client maps the same bytes in another
        // process; it writes TX bytes only inside a lease the library does not touch and reads RX
        // bytes the library will not move until the client hands them back — the window protocol
        // orders both through SeqCst header words. A client breaking that order changes payload
        // bytes of its own stream only: the library derives no index from storage bytes.
        let (rx, tx) = unsafe {
            (
                core::slice::from_raw_parts_mut(
                    ptr::with_exposed_provenance_mut::<u8>(rx_addr),
                    rx_len,
                ),
                core::slice::from_raw_parts_mut(
                    ptr::with_exposed_provenance_mut::<u8>(tx_addr),
                    tx_len,
                ),
            )
        };
        Some(Storage { rx, tx, rx_addr, tx_addr })
    }
}

#[cfg(nexus_env = "os")]
impl Drop for TcpObject {
    fn drop(&mut self) {
        // Reached only after the library socket that borrowed the storage is gone (`lend`).
        let _ = nexus_abi::vm_unmap(self.header.base, self.len);
        let _ = nexus_abi::cap_close(self.handle);
    }
}

#[cfg(all(test, not(nexus_env = "os")))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn device() -> DeviceObject {
        let dev = DeviceObject::new(SharedObject::new(3 * 4096).unwrap());
        assert!(dev.set_lend_floor(4096));
        dev
    }

    #[test]
    fn a_lend_sees_the_peers_bytes_and_the_peer_sees_a_mutable_lend() {
        let dev = device();
        let peer = dev.peer_view();
        peer.write(5000, &[7; 16]);
        let sum = dev.lend(5000, 16, |b| b.iter().map(|x| u32::from(*x)).sum::<u32>()).ok();
        assert_eq!(sum, Some(112));
        // Nested and disjoint: an RX slice alive while a TX slice is written.
        let nested = dev
            .lend(5000, 16, |_| dev.lend_mut(6000, 4, |b| b.copy_from_slice(&[1, 2, 3, 4])).ok());
        assert_eq!(nested.ok(), Some(Some(())));
        let mut back = [0u8; 4];
        peer.read(6000, &mut back);
        assert_eq!((back, dev.lends_refused()), ([1, 2, 3, 4], 0));
    }

    #[test]
    fn test_reject_lend_overlapping_an_alive_lend() {
        let dev = device();
        let inner = dev.lend_mut(5000, 100, |_| {
            let a = dev.lend(5050, 10, |_| ()).ok();
            (a, dev.lend_mut(4990, 11, |_| ()).ok(), dev.lend(5100, 1, |_| ()).ok())
        });
        assert_eq!(inner.ok(), Some((None, None, Some(()))));
        assert_eq!(dev.lends_refused(), 2);
        assert_eq!(dev.lend(5000, 100, |_| ()).ok(), Some(()), "ended with its closure");
    }

    #[test]
    fn test_reject_lend_below_the_floor_or_beyond_the_mapping() {
        let dev = DeviceObject::new(SharedObject::new(3 * 4096).unwrap());
        assert!(dev.lend(5000, 1, |_| ()).is_err(), "nothing before the floor is set");
        assert!(!dev.set_lend_floor(100), "page 0 is never lent");
        assert!(dev.set_lend_floor(4096));
        for (at, len) in [(4095, 2), (3 * 4096 - 1, 2), (usize::MAX, 2), (5000, 0)] {
            assert!(dev.lend(at, len, |_| ()).is_err(), "{at}+{len}");
        }
        assert_eq!(dev.lend_mut(3 * 4096 - 1, 1, |b| b.len()).ok(), Some(1));
        let while_lent = dev.lend(5000, 1, |_| dev.set_lend_floor(8192)).ok();
        assert_eq!((while_lent, dev.lends_refused()), (Some(false), 7));
    }

    #[test]
    fn test_reject_more_nested_lends_than_entries() {
        let dev = device();
        let leaf = || dev.lend(4100, 1, |_| ()).ok();
        let depth = dev.lend(4096, 1, |_| {
            dev.lend(4097, 1, |_| dev.lend(4098, 1, |_| dev.lend(4099, 1, |_| leaf()).ok()).ok())
                .ok()
        });
        assert_eq!((depth.ok(), dev.lends_refused()), (Some(Some(Some(Some(None)))), 1));
    }
}
