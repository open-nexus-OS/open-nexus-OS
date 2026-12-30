// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a session's TCP socket as `crate::TcpStream` (RFC-0105 §3, RFC-0129 "seams"): the
//! one adapter between the stack client's levels and the trait a protocol library (TLS) is
//! written against. It owns the socket object and a `Kick`; the control exchanges (`shutdown`,
//! `close` by handle) stay with the session's owner — `close()` here only ends the adapter.
//!
//! The whole contract is this table, levels read from the socket's header:
//!
//! | call  | level                                            | result                     |
//! |-------|--------------------------------------------------|----------------------------|
//! | read  | bytes in the window                              | `Ok(n)`, n > 0             |
//! | read  | `error` set                                      | `Err(net_error(error))`    |
//! | read  | `RESET`                                          | `Err(Disconnected)`        |
//! | read  | `RX_EOF` and the window empty                    | `Ok(0)` — the only `Ok(0)` |
//! | read  | none of these                                    | `Err(WouldBlock)`          |
//! | write | `error` set                                      | `Err(net_error(error))`    |
//! | write | `RESET`                                          | `Err(Disconnected)`        |
//! | write | `TX_SHUT`                                        | `Err(NotConnected)`        |
//! | write | the lease took n > 0 bytes                       | `Ok(n)`                    |
//! | write | no room                                          | `Err(WouldBlock)`, `WRITABLE` asked for |
//!
//! A dead socket never reads as `WouldBlock`: nobody would wake the caller. Bytes that arrived
//! before the end are delivered before the end is reported. Every word the stack waits for goes
//! through the `Kick`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below over `HostMem` with the stack's half (`StackWindow`)

use nexus_abi::shared_mem::SharedMem;

use super::stream::TcpStream;
use crate::layout::tcp as word;
use crate::wire::status;
use crate::NetError;

/// Tells the stack that a socket word it waits for changed (the session's kick rule: a `KICK`
/// goes out only when the stack armed the session's need-kick word).
pub trait Kick {
    fn changed(&self, word_changed: bool);
}

/// The socket's `error` level as the trait's error. A level a client cannot act on reads as a
/// lost connection: the stream is over either way.
pub fn net_error(code: u8) -> NetError {
    match code {
        status::TIMED_OUT => NetError::TimedOut,
        status::NO_BUFS => NetError::NoBufs,
        status::NOT_CONNECTED => NetError::NotConnected,
        status::ADDR_IN_USE => NetError::AddrInUse,
        status::UNSUPPORTED => NetError::Unsupported,
        _ => NetError::Disconnected,
    }
}

/// One TCP socket of a session behind `crate::TcpStream`.
pub struct Io<M, K> {
    tcp: TcpStream<M>,
    kick: K,
    closed: bool,
}

impl<M: SharedMem, K: Kick> Io<M, K> {
    pub fn new(tcp: TcpStream<M>, kick: K) -> Self {
        Self { tcp, kick, closed: false }
    }

    /// The socket's levels (`state`, `error`, `finished`) for the owner's rescan.
    pub fn socket(&self) -> &TcpStream<M> {
        &self.tcp
    }

    /// `close()` was called: the owner retires the socket by its handle.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// What ended the stream, if anything did: the error level first, then a reset.
    fn dead(&self) -> Option<NetError> {
        let code = self.tcp.error();
        if code != status::OK {
            return Some(net_error(code));
        }
        (self.tcp.state() & word::RESET != 0).then_some(NetError::Disconnected)
    }
}

impl<M: SharedMem, K: Kick> crate::TcpStream for Io<M, K> {
    fn handle(&self) -> u32 {
        self.tcp.handle()
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        if self.closed {
            return Err(NetError::NotConnected);
        }
        if buf.is_empty() {
            return Err(NetError::InvalidInput("empty read buffer"));
        }
        // The end is read BEFORE the window: the stack publishes a stream's last bytes before
        // it sets the end, so an end seen here and an empty window after it means no byte is
        // left — the other order could report the end with bytes still arriving.
        let dead = self.dead();
        let eof = self.tcp.state() & word::RX_EOF != 0;
        let (n, word_changed) = self.tcp.read(buf);
        self.kick.changed(word_changed);
        if n > 0 {
            return Ok(n);
        }
        match dead {
            Some(e) => Err(e),
            None if eof => Ok(0),
            None => Err(NetError::WouldBlock),
        }
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError> {
        if self.closed {
            return Err(NetError::NotConnected);
        }
        if let Some(e) = self.dead() {
            return Err(e);
        }
        if self.tcp.state() & word::TX_SHUT != 0 {
            return Err(NetError::NotConnected);
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let (n, word_changed) = self.tcp.write(buf);
        self.kick.changed(word_changed);
        if n > 0 {
            Ok(n)
        } else {
            // `TcpStream::write` asked for `WRITABLE` when it took less than all of `buf`.
            Err(NetError::WouldBlock)
        }
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

/// `KICK` (fire-and-forget) for session `number` on the stack's request endpoint `net`.
#[cfg(nexus_env = "os")]
pub(super) fn send_kick(net: u32, number: u32) {
    let mut frame = [0u8; crate::wire::HEADER_LEN];
    crate::wire::encode_header(&mut frame, crate::wire::OP_KICK, number);
    let _ = nexus_ipc::exchange::send_nonblocking(net, &frame);
}

/// The session's kick rule, detached from the session so a socket can be handed to a library:
/// the stack's endpoint, the session's number and its need-kick word.
#[cfg(nexus_env = "os")]
pub struct Kicker {
    net: u32,
    number: u32,
    words: alloc::rc::Rc<nexus_abi::shared_mem::MappedMem>,
}

#[cfg(nexus_env = "os")]
impl Kicker {
    pub(super) fn new(
        net: u32,
        number: u32,
        words: alloc::rc::Rc<nexus_abi::shared_mem::MappedMem>,
    ) -> Self {
        Self { net, number, words }
    }
}

#[cfg(nexus_env = "os")]
impl Kick for Kicker {
    fn changed(&self, word_changed: bool) {
        if word_changed && crate::window::take_kick(&*self.words) {
            send_kick(self.net, self.number);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{sizes_word, tcp_object_bytes};
    use crate::window::StackWindow;
    use crate::TcpStream as _;
    use core::cell::Cell;
    use nexus_driverkit::shared_ring::HostMem;

    const LOG2: u8 = 12;
    const CAP: usize = 1 << LOG2;

    /// Counts the words the adapter reported as changed.
    #[derive(Default)]
    struct Counted(Cell<usize>);

    impl Kick for &Counted {
        fn changed(&self, word_changed: bool) {
            self.0.set(self.0.get() + usize::from(word_changed));
        }
    }

    /// An object as the stack makes it: zeroed, with the sizes it granted.
    fn object() -> HostMem {
        let mem = HostMem::new(tcp_object_bytes(LOG2, LOG2).expect("size"));
        mem.store32(word::SIZES, sizes_word(LOG2, LOG2));
        mem
    }

    fn io<'a>(mem: &'a HostMem, kicks: &'a Counted) -> Io<&'a HostMem, &'a Counted> {
        Io::new(TcpStream::attach(7, mem).expect("socket"), kicks)
    }

    /// The stack puts `bytes` into RX storage at stream position `at` and publishes the head.
    fn stack_receive(mem: &HostMem, stack: &mut StackWindow, at: u64, bytes: &[u8]) {
        let base = crate::layout::tcp_rx_at();
        for (i, b) in bytes.iter().enumerate() {
            mem.write(base + (at as usize + i) % CAP, &[*b]);
        }
        stack.publish_rx_head(mem, at + bytes.len() as u64);
    }

    fn set_state(mem: &HostMem, bits: u32) {
        mem.store32(word::STATE, bits);
    }

    #[test]
    fn an_open_socket_without_bytes_would_block() {
        let (mem, kicks) = (object(), Counted::default());
        set_state(&mem, word::ESTABLISHED);
        let mut s = io(&mem, &kicks);
        assert_eq!(s.read(&mut [0u8; 8]), Err(NetError::WouldBlock));
        assert_eq!(s.handle(), 7);
    }

    #[test]
    fn bytes_are_read_and_handed_back_through_the_kick_rule() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        set_state(&mem, word::ESTABLISHED);
        stack_receive(&mem, &mut stack, 0, b"hello");
        let mut s = io(&mem, &kicks);
        let mut out = [0u8; 3];
        assert_eq!(s.read(&mut out), Ok(3));
        assert_eq!(&out, b"hel");
        let mut rest = [0u8; 8];
        assert_eq!(s.read(&mut rest), Ok(2));
        assert_eq!(&rest[..2], b"lo");
        assert_eq!(stack.apply_rx_tail(&mem), 5, "the stack sees every byte handed back");
        assert_eq!(s.read(&mut rest), Err(NetError::WouldBlock));
    }

    #[test]
    fn the_end_is_zero_only_after_the_last_byte() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        stack_receive(&mem, &mut stack, 0, b"tail");
        set_state(&mem, word::ESTABLISHED | word::RX_EOF);
        let mut s = io(&mem, &kicks);
        let mut out = [0u8; 16];
        assert_eq!(s.read(&mut out), Ok(4), "bytes before the end come first");
        assert_eq!(s.read(&mut out), Ok(0));
        assert_eq!(s.read(&mut out), Ok(0), "the end stays the end");
    }

    #[test]
    fn test_reject_reset_is_disconnected_not_would_block() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        stack_receive(&mem, &mut stack, 0, b"x");
        set_state(&mem, word::RESET);
        let mut s = io(&mem, &kicks);
        let mut out = [0u8; 4];
        assert_eq!(s.read(&mut out), Ok(1), "what arrived before the reset is delivered");
        assert_eq!(s.read(&mut out), Err(NetError::Disconnected));
        assert_eq!(s.write(b"late"), Err(NetError::Disconnected));
    }

    #[test]
    fn test_reject_error_level_is_its_error_on_both_sides() {
        for (code, want) in [
            (status::TIMED_OUT, NetError::TimedOut),
            (status::NO_BUFS, NetError::NoBufs),
            (status::IO, NetError::Disconnected),
            (status::DENY, NetError::Disconnected),
        ] {
            let (mem, kicks) = (object(), Counted::default());
            mem.store32(word::ERROR, u32::from(code));
            let mut s = io(&mem, &kicks);
            assert_eq!(s.read(&mut [0u8; 4]), Err(want.clone()));
            assert_eq!(s.write(b"x"), Err(want));
        }
    }

    #[test]
    fn test_reject_write_after_shutdown() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        let _ = stack.issue_lease(&mem, 0, CAP);
        set_state(&mem, word::ESTABLISHED | word::TX_SHUT);
        let mut s = io(&mem, &kicks);
        assert_eq!(s.write(b"x"), Err(NetError::NotConnected));
        assert_eq!(stack.take_commit(&mem), None, "nothing was written into the lease");
    }

    #[test]
    fn a_write_without_room_asks_for_writable_and_never_returns_zero() {
        let (mem, kicks) = (object(), Counted::default());
        set_state(&mem, word::ESTABLISHED);
        let mut s = io(&mem, &kicks);
        assert_eq!(s.write(b"data"), Err(NetError::WouldBlock));
        assert_eq!(mem.load32(word::TX_WANT), 1, "the stack raises WRITABLE with the next lease");
    }

    #[test]
    fn a_write_into_a_lease_commits_once_and_reports_the_word() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        set_state(&mem, word::ESTABLISHED);
        let _ = stack.issue_lease(&mem, 0, 3);
        let mut s = io(&mem, &kicks);
        assert_eq!(s.write(b"hello"), Ok(3), "what the lease takes, no more");
        assert_eq!(stack.take_commit(&mem), Some(3));
        assert_eq!(kicks.0.get(), 1, "the commit is a word the stack waits for");
        assert_eq!(s.write(b"lo"), Err(NetError::WouldBlock), "one commit per lease");
    }

    #[test]
    fn a_closed_adapter_touches_nothing() {
        let (mem, kicks) = (object(), Counted::default());
        let mut stack = StackWindow::new(LOG2, LOG2).expect("stack");
        set_state(&mem, word::ESTABLISHED);
        stack_receive(&mem, &mut stack, 0, b"left");
        let mut s = io(&mem, &kicks);
        s.close();
        assert!(s.is_closed());
        assert_eq!(s.read(&mut [0u8; 4]), Err(NetError::NotConnected));
        assert_eq!(s.write(b"x"), Err(NetError::NotConnected));
        assert_eq!(s.socket().readable(), 4, "the bytes stay in the window");
        assert_eq!(kicks.0.get(), 0);
    }

    #[test]
    fn test_reject_empty_read_buffer_is_not_the_end() {
        let (mem, kicks) = (object(), Counted::default());
        set_state(&mem, word::ESTABLISHED);
        let mut s = io(&mem, &kicks);
        assert_eq!(s.read(&mut []), Err(NetError::InvalidInput("empty read buffer")));
    }
}
