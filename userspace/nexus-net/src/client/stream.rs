// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one TCP socket as a client holds it (RFC-0105 §2 "TCP socket object"): the mapped
//! object and `window::ClientWindow`, pure over any `SharedMem`. RX is read in place and handed
//! back by storing `rx_tail`; TX is written into the stack's lease and committed ONCE per lease.
//! Every call reports whether the stack must be kicked (the caller then does `take_kick` on the
//! session — `Session` does it). The header's levels (`state`, `error`, the addresses) are read
//! here and bounded: unknown state bits are masked, an address that does not decode is `None`.
//! `forward` moves bytes from one socket's RX window into another's lease (the gateway's
//! proxy): never more than both sides hold, and it says when the receiver ran out of room so
//! the caller stops reading until `WRITABLE`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below over `HostMem` with the stack's half (`StackWindow`)

use nexus_abi::shared_mem::SharedMem;

use crate::layout::{tcp as word, tcp_sizes};
use crate::window::ClientWindow;
use crate::wire::{WireAddr, ADDR_LEN};

/// The state bits a client understands.
const STATE_MASK: u32 = word::ESTABLISHED | word::RX_EOF | word::TX_SHUT | word::RESET;

/// Bytes `forward` copies per step through its scratch buffer.
pub const FORWARD_CHUNK: usize = 1024;

/// One TCP socket of a session.
pub struct TcpStream<M> {
    handle: u32,
    mem: M,
    win: ClientWindow,
    /// What the stack granted, as read once at `attach`.
    sizes: (u8, u8),
}

/// What one `forward` did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Forward {
    /// Bytes moved from the source's RX into the target's lease (and committed).
    pub moved: usize,
    /// The stack waits for one of the words stored: kick it.
    pub kick: bool,
    /// The source still holds bytes the target had no room for: stop reading the source
    /// until the target's `WRITABLE`.
    pub stalled: bool,
}

impl<M: SharedMem> TcpStream<M> {
    /// The socket `handle` over its object `mem`, with the sizes the stack granted: the
    /// header's `SIZES` word, read ONCE here and never again (a client that rewrites it later
    /// changes nothing). `None` = the word does not describe this object — a size outside the
    /// contract's range, a bit it does not name, or an object of another length than `mem` —
    /// and no window is built (`mem` is dropped).
    pub fn attach(handle: u32, mem: M) -> Option<Self> {
        let (rx_log2, tx_log2) = tcp_sizes(mem.load32(word::SIZES), mem.len())?;
        let win = ClientWindow::new(rx_log2, tx_log2)?;
        Some(Self { handle, mem, win, sizes: (rx_log2, tx_log2) })
    }

    /// `(rx_log2, tx_log2)` the stack granted: what was asked for, or less.
    pub fn sizes(&self) -> (u8, u8) {
        self.sizes
    }

    /// The stack's handle (names the socket in events and ops).
    pub fn handle(&self) -> u32 {
        self.handle
    }

    /// The header's `state` level (`layout::tcp::{ESTABLISHED, RX_EOF, TX_SHUT, RESET}`).
    pub fn state(&self) -> u32 {
        self.mem.load32(word::STATE) & STATE_MASK
    }

    /// The header's `error` level (a `wire::status` code, 0 = none; out of range = `IO`).
    pub fn error(&self) -> u8 {
        u8::try_from(self.mem.load32(word::ERROR)).unwrap_or(crate::wire::status::IO)
    }

    /// The connection's peer as the stack published it.
    pub fn peer(&self) -> Option<WireAddr> {
        self.addr(word::PEER)
    }

    /// The connection's local address as the stack published it.
    pub fn local(&self) -> Option<WireAddr> {
        self.addr(word::LOCAL)
    }

    fn addr(&self, at: usize) -> Option<WireAddr> {
        let mut raw = [0u8; ADDR_LEN];
        self.mem.read(at, &mut raw);
        WireAddr::decode(&raw).ok()
    }

    /// Bytes readable now.
    pub fn readable(&self) -> usize {
        self.win.readable(&self.mem)
    }

    /// No byte will come any more: the stream ended (FIN or reset) and nothing is left.
    pub fn finished(&self) -> bool {
        self.state() & (word::RX_EOF | word::RESET) != 0 && self.readable() == 0
    }

    /// Copies up to `out.len()` readable bytes and hands them back. `(n, kick)`.
    pub fn read(&mut self, out: &mut [u8]) -> (usize, bool) {
        let n = self.win.read(&self.mem, out);
        let kick = n > 0 && self.win.consume(&self.mem, n);
        (n, kick)
    }

    /// Writes what the current lease takes of `src` and commits it. `(n, kick)`. When not all
    /// of `src` fit, a `WRITABLE` event is asked for (the next lease raises it).
    pub fn write(&mut self, src: &[u8]) -> (usize, bool) {
        let mut n = 0;
        if self.win.lease(&self.mem).is_some() {
            n = self.win.write(&self.mem, src);
        }
        if n < src.len() {
            self.win.want_writable(&self.mem, true);
            // The stack loads `tx_want` after its lease store: look once more.
            if n == 0 && self.win.lease(&self.mem).is_some() {
                n = self.win.write(&self.mem, src);
            }
        } else {
            self.win.want_writable(&self.mem, false);
        }
        let kick = n > 0 && self.win.commit(&self.mem);
        (n, kick)
    }

    /// Writes into the current lease WITHOUT committing (several slices into one lease); 0 =
    /// no lease or no room left. [`Self::commit`] once after.
    pub fn fill(&mut self, src: &[u8]) -> usize {
        if self.win.lease(&self.mem).is_none() {
            return 0;
        }
        self.win.write(&self.mem, src)
    }

    /// The ONE commit of what [`Self::fill`] wrote. `true` = a word the stack waits for changed.
    pub fn commit(&mut self) -> bool {
        self.win.commit(&self.mem)
    }

    /// Room in the current lease (`None` = wait for the next one; `WRITABLE` is asked for).
    pub fn room(&mut self) -> Option<usize> {
        let room = self.win.lease(&self.mem).filter(|r| *r > 0);
        if room.is_none() {
            self.win.want_writable(&self.mem, true);
            return self.win.lease(&self.mem).filter(|r| *r > 0);
        }
        room
    }
}

/// Moves what `from` holds into `to`'s lease, at most what the lease takes, and commits once.
pub fn forward<A: SharedMem, B: SharedMem>(
    from: &mut TcpStream<A>,
    to: &mut TcpStream<B>,
) -> Forward {
    let avail = from.readable();
    if avail == 0 {
        return Forward::default();
    }
    let Some(room) = to.room() else {
        return Forward { moved: 0, kick: false, stalled: true };
    };
    let total = avail.min(room);
    let mut scratch = [0u8; FORWARD_CHUNK];
    let mut out = Forward::default();
    while out.moved < total {
        let want = (total - out.moved).min(FORWARD_CHUNK);
        let got = from.win.read(&from.mem, &mut scratch[..want]);
        let put = to.win.write(&to.mem, &scratch[..got]);
        out.kick |= put > 0 && from.win.consume(&from.mem, put);
        out.moved += put;
        if put < want {
            break;
        }
    }
    out.kick |= out.moved > 0 && to.win.commit(&to.mem);
    out.stalled = out.moved < avail;
    to.win.want_writable(&to.mem, out.stalled);
    out
}

#[cfg(all(test, nexus_env = "host"))]
mod tests {
    use super::*;
    use crate::layout::{sizes_word, tcp_object_bytes};
    use crate::window::StackWindow;
    use nexus_driverkit::shared_ring::HostMem;

    const LOG2: u8 = 12;
    const CAP: usize = 1 << LOG2;

    /// An object as the stack makes it: zeroed, with the sizes it granted.
    fn object() -> HostMem {
        let mem = HostMem::new(tcp_object_bytes(LOG2, LOG2).expect("size"));
        mem.store32(word::SIZES, sizes_word(LOG2, LOG2));
        mem
    }

    /// The stack puts `bytes` into RX storage at stream position `at` and publishes the head.
    fn stack_receive(mem: &HostMem, stack: &mut StackWindow, at: u64, bytes: &[u8]) {
        let base = crate::layout::tcp_rx_at();
        for (i, b) in bytes.iter().enumerate() {
            let pos = (at as usize + i) % CAP;
            mem.write(base + pos, &[*b]);
        }
        stack.publish_rx_head(mem, at + bytes.len() as u64);
    }

    #[test]
    fn bytes_cross_from_one_window_into_the_other_lease() {
        let (a_mem, b_mem) = (object(), object());
        let (mut a_stack, mut b_stack) =
            (StackWindow::new(LOG2, LOG2).expect("a"), StackWindow::new(LOG2, LOG2).expect("b"));
        let mut a = TcpStream::attach(1, &a_mem).expect("a");
        let mut b = TcpStream::attach(2, &b_mem).expect("b");
        stack_receive(&a_mem, &mut a_stack, 0, b"ping");
        let _ = b_stack.issue_lease(&b_mem, 0, CAP);
        assert!(b_stack.lease().is_some());
        let f = forward(&mut a, &mut b);
        assert_eq!((f.moved, f.stalled), (4, false));
        assert_eq!(b_stack.take_commit(&b_mem), Some(4));
        assert_eq!(a.readable(), 0, "the source's bytes were handed back");
        assert_eq!(a_stack.apply_rx_tail(&a_mem), 4);
    }

    #[test]
    fn a_full_lease_stalls_the_source_and_asks_for_writable() {
        let (a_mem, b_mem) = (object(), object());
        let mut a_stack = StackWindow::new(LOG2, LOG2).expect("a");
        let mut b_stack = StackWindow::new(LOG2, LOG2).expect("b");
        let mut a = TcpStream::attach(1, &a_mem).expect("a");
        let mut b = TcpStream::attach(2, &b_mem).expect("b");
        stack_receive(&a_mem, &mut a_stack, 0, &[7u8; 100]);
        let _ = b_stack.issue_lease(&b_mem, 0, 40);
        let f = forward(&mut a, &mut b);
        assert_eq!((f.moved, f.stalled), (40, true));
        assert_eq!(a.readable(), 60, "what did not fit stays in the source");
        assert_eq!(b_mem.load32(word::TX_WANT), 1, "the target asks for WRITABLE");
        // No lease until the stack issues the next: nothing moves, still stalled.
        let again = forward(&mut a, &mut b);
        assert_eq!((again.moved, again.stalled), (0, true));
    }

    #[test]
    fn a_write_commits_once_and_asks_for_more_room() {
        let mem = object();
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        let mut s = TcpStream::attach(3, &mem).expect("s");
        assert_eq!(s.write(b"abc").0, 0, "no lease yet");
        assert_eq!(mem.load32(word::TX_WANT), 1);
        assert!(stack.issue_lease(&mem, 0, 2), "the client asked for WRITABLE");
        assert_eq!(s.write(b"abc").0, 2);
        assert_eq!(s.write(b"c").0, 0, "one commit per lease");
        assert_eq!(stack.take_commit(&mem), Some(2));
    }

    #[test]
    fn test_reject_unknown_state_bits_and_a_dirty_peer_address() {
        let mem = object();
        let s = TcpStream::attach(4, &mem).expect("s");
        mem.store32(word::STATE, 0xFFFF_FF00 | word::RX_EOF);
        assert_eq!(s.state(), word::RX_EOF);
        assert!(s.finished());
        let mut dirty = WireAddr { ip: [10, 0, 2, 15], port: 1 }.encode();
        dirty[1] = 9;
        mem.write(word::PEER, &dirty);
        assert_eq!(s.peer(), None);
        mem.store32(word::ERROR, 0x1_0000);
        assert_eq!(s.error(), crate::wire::status::IO);
    }

    #[test]
    fn the_sizes_are_the_granted_ones_read_once() {
        // The client asked for more; the stack made 13/12 and said so.
        let mem = HostMem::new(tcp_object_bytes(13, 12).expect("size"));
        mem.store32(word::SIZES, sizes_word(13, 12));
        let s = TcpStream::attach(6, &mem).expect("the granted sizes");
        assert_eq!(s.sizes(), (13, 12));
        // A word rewritten afterwards is not read again.
        mem.store32(word::SIZES, sizes_word(20, 20));
        assert_eq!(s.sizes(), (13, 12));
    }

    #[test]
    fn test_reject_a_socket_whose_sizes_are_not_its_object() {
        let mem = object();
        // Nobody wrote the word.
        mem.store32(word::SIZES, 0);
        assert!(TcpStream::attach(5, &mem).is_none());
        // Out of range, a reserved bit, a window past the mapping, a smaller object's sizes.
        for bad in [
            sizes_word(11, LOG2),
            sizes_word(LOG2, 21),
            sizes_word(LOG2, LOG2) | 1 << 16,
            sizes_word(LOG2, LOG2) | 1 << 31,
            sizes_word(20, 20),
            sizes_word(LOG2 + 1, LOG2),
        ] {
            mem.store32(word::SIZES, bad);
            assert!(TcpStream::attach(5, &mem).is_none(), "{bad:#x}");
        }
        let wide = HostMem::new(tcp_object_bytes(14, 14).expect("size"));
        wide.store32(word::SIZES, sizes_word(LOG2, LOG2));
        assert!(TcpStream::attach(5, &wide).is_none(), "an object longer than its sizes say");
    }
}
