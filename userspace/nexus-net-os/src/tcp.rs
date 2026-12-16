// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TCP sockets against their objects (RFC-0105 §2 "RX = a ring", "TX = a lease"). The
//! library's TCP sockets borrow the objects' storage (`store`); the window protocol
//! (`nexus_net::window`) says which bytes belong to whom. Per socket, BEFORE every poll: hand
//! the client's read bytes back (`recv`, at most twice at the wrap, the first slice at `applied
//! mod 2^r`) and apply its commit (`send` once or twice from `tx_off`; into a drained buffer the
//! library snaps to 0, so the committed bytes are moved to the front inside the one `send` —
//! counted as `tx_moved`). AFTER the poll: publish `rx_head`, issue the next lease where a commit
//! was applied (and the first one), grow an open lease. No `send` while a lease is open, so the
//! library's TX geometry changes only between a commit and the next lease. A slice where the
//! window says it must not be is an internal invariant broken: that socket is aborted and
//! counted (`geometry`), nothing else. Our code copies no payload byte (the move aside).
//!
//! [`Sockets`] owns the socket set and the objects: the set is declared first (dropped first), an
//! object leaves only through [`Sockets::close`] after its socket left the set, and no method
//! hands a TCP socket out by value or by `&mut` — so the storage outlives its borrower.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/tcp_window.rs` (10 000-step property test over a smoltcp pair, a
//!   dishonest client, the copy counters)

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use nexus_net::window::{StackWindow, WindowRejects};
use nexus_net::wire::WireAddr;
use smoltcp::iface::{Context, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::Device;
use smoltcp::socket::{dhcpv4, dns, icmp, tcp, udp, AnySocket, Socket};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{IpEndpoint, IpListenEndpoint};

use crate::store::{Storage, TcpObject};

/// TCP sockets one table holds at most.
pub const MAX_TCP: usize = 4096;

/// A TCP socket of one [`Sockets`] table (reused after [`Sockets::close`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpId(u16);

impl TcpId {
    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// Socket options of `TCP_CONNECT` / `TCP_LISTEN`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TcpOptions {
    pub nodelay: bool,
    pub keep_alive: Option<Duration>,
}

/// Why a TCP socket could not be opened (its object is dropped).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The object's storage already belongs to a socket (an object is never reused).
    Lent,
    /// The object's sizes are outside the contract (a `TcpObject` never has such).
    Range,
    /// The table holds [`MAX_TCP`] sockets.
    Full,
    Connect(tcp::ConnectError),
    Listen(tcp::ListenError),
}

/// What one turn changed for a socket — the edges the caller raises as events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Published {
    /// RX went from empty (as the client last stood) to non-empty.
    pub readable: bool,
    /// A new lease or a grown one, and the client asked (`tx_want`).
    pub writable: bool,
    /// The socket was aborted (the library's geometry was not where the window says).
    pub aborted: bool,
}

/// Byte counters of one table (wrapping).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TcpCounters {
    /// RX bytes handed back to the library (the clients read them in place).
    pub rx_bytes: u64,
    /// Committed TX bytes the library took in place.
    pub tx_bytes: u64,
    /// Of those, bytes moved to the front of a drained buffer (the one move of ours).
    pub tx_moved: u64,
    /// Committed bytes the stream could no longer take (it may not send any more).
    pub tx_dropped: u64,
    /// Sockets aborted because a library slice was not where the window says (0 in every
    /// legal run — an internal invariant, never caused by a client).
    pub geometry: u32,
}

/// The internal invariant "the library's slice is where the window says" broke.
struct Geometry;

/// One TCP socket's window state and its object.
struct Conn {
    handle: SocketHandle,
    win: StackWindow,
    rx_addr: usize,
    tx_addr: usize,
    /// A commit was applied: the next lease follows the poll.
    reissue: bool,
    /// Shut down or aborted: no commit applies, no lease follows.
    shut: bool,
    /// Aborted: nothing applies or publishes any more.
    broken: bool,
    /// An abort not yet reported.
    report_abort: bool,
    /// Last: the storage the library socket borrows. A `Conn` is dropped only after its socket
    /// left the set (`Sockets::close`) or with the whole table (the set drops first).
    obj: TcpObject,
}

impl Conn {
    /// Before a poll: the client's tail, then its commit.
    fn apply(&mut self, sock: &mut tcp::Socket<'static>, c: &mut TcpCounters) {
        if self.broken {
            return;
        }
        if self.apply_rx(sock, c).is_err() || self.apply_tx(sock, c).is_err() {
            self.abort_geometry(sock, c);
        }
    }

    fn abort_geometry(&mut self, sock: &mut tcp::Socket<'static>, c: &mut TcpCounters) {
        sock.abort();
        self.win.close_lease();
        self.shut = true;
        self.broken = true;
        self.report_abort = true;
        c.geometry = c.geometry.wrapping_add(1);
    }

    /// Hands the bytes the client read back to the library: exactly the clamped count, from
    /// `applied mod 2^r`, in at most two slices (the second at 0).
    fn apply_rx(
        &mut self,
        sock: &mut tcp::Socket<'static>,
        c: &mut TcpCounters,
    ) -> Result<(), Geometry> {
        let cap = self.win.rx_capacity();
        let base = self.rx_addr;
        let mut expect = self.win.rx_phys();
        let mut left = self.win.apply_rx_tail(self.obj.header());
        for _ in 0..2 {
            if left == 0 {
                return Ok(());
            }
            let Ok((at, n)) = sock.recv(|buf| {
                let at = buf.as_ptr().addr().wrapping_sub(base);
                let n = if at == expect { left.min(buf.len()) } else { 0 };
                (n, (at, n))
            }) else {
                // The library refuses `recv` only on an empty buffer of a stream that ended (or
                // was reset): there is nothing to hand back.
                return Ok(());
            };
            if at != expect || n == 0 {
                return Err(Geometry);
            }
            left -= n;
            c.rx_bytes = c.rx_bytes.wrapping_add(n as u64);
            if left > 0 && at + n != cap {
                return Err(Geometry);
            }
            expect = 0;
        }
        if left == 0 {
            Ok(())
        } else {
            Err(Geometry)
        }
    }

    /// Applies the client's commit of the open lease (closing it).
    fn apply_tx(
        &mut self,
        sock: &mut tcp::Socket<'static>,
        c: &mut TcpCounters,
    ) -> Result<(), Geometry> {
        let Some(lease) = self.win.lease() else {
            return Ok(());
        };
        let Some(n) = self.win.take_commit(self.obj.header()) else {
            return Ok(());
        };
        self.reissue = true;
        let (n, off) = (n as usize, lease.off as usize);
        let (cap, base) = (self.win.tx_capacity(), self.tx_addr);
        if n == 0 {
            return Ok(());
        }
        if sock.send_queue() == 0 && off != 0 {
            // Drained: the library snaps its base to 0 and offers the whole storage in one slice.
            let r = sock.send(|buf| {
                if buf.as_ptr().addr() != base || buf.len() != cap {
                    return (0, false);
                }
                if off + n <= cap {
                    buf.copy_within(off..off + n, 0);
                } else {
                    buf.rotate_left(off);
                }
                (n, true)
            });
            return match r {
                Ok(true) => {
                    c.tx_bytes = c.tx_bytes.wrapping_add(n as u64);
                    c.tx_moved = c.tx_moved.wrapping_add(n as u64);
                    Ok(())
                }
                Ok(false) => Err(Geometry),
                Err(_) => {
                    c.tx_dropped = c.tx_dropped.wrapping_add(n as u64);
                    Ok(())
                }
            };
        }
        let mut left = n;
        let mut expect = off;
        for _ in 0..2 {
            let r = sock.send(|buf| {
                let at = buf.as_ptr().addr().wrapping_sub(base);
                let k = if at == expect { left.min(buf.len()) } else { 0 };
                (k, (at, k))
            });
            let Ok((at, k)) = r else {
                c.tx_dropped = c.tx_dropped.wrapping_add(left as u64);
                return Ok(());
            };
            if at != expect || k == 0 {
                return Err(Geometry);
            }
            left -= k;
            c.tx_bytes = c.tx_bytes.wrapping_add(k as u64);
            if left == 0 {
                return Ok(());
            }
            if at + k != cap {
                return Err(Geometry);
            }
            expect = 0;
        }
        Err(Geometry)
    }

    /// After a poll: the head, then the next, first or grown lease.
    fn publish(&mut self, sock: &mut tcp::Socket<'static>, c: &mut TcpCounters) -> Published {
        let mut out =
            Published { aborted: core::mem::take(&mut self.report_abort), ..Published::default() };
        if self.broken {
            return out;
        }
        let hdr = self.obj.header();
        // Bytes a handshake carried are not the stream's until it is open (the library).
        let open = !matches!(
            sock.state(),
            tcp::State::Listen | tcp::State::SynSent | tcp::State::SynReceived
        );
        if open {
            let pos = self.win.rx_applied().wrapping_add(sock.recv_queue() as u64);
            out.readable = self.win.publish_rx_head(hdr, pos);
        }
        let cap = self.win.tx_capacity();
        if self.win.lease().is_some() {
            if sock.may_send() {
                out.writable = self.win.grow_lease(hdr, cap - sock.send_queue());
            }
        } else if !self.shut && (self.reissue || !self.win.leased_once()) {
            let base = self.tx_addr;
            // No lease is out: the one place a `send` may move the base (an empty buffer snaps).
            if let Ok(at) = sock.send(|buf| (0, buf.as_ptr().addr().wrapping_sub(base))) {
                if at >= cap {
                    self.abort_geometry(sock, c);
                    out.aborted = true;
                    return out;
                }
                out.writable = self.win.issue_lease(hdr, at, cap - sock.send_queue());
                self.reissue = false;
            }
        }
        out
    }
}

mod sealed {
    pub trait Sealed {}
}

/// The library's other socket kinds a table holds beside TCP (UDP, ICMP, DHCP) — never TCP.
pub trait Other: AnySocket<'static> + sealed::Sealed {}

impl sealed::Sealed for udp::Socket<'static> {}
impl Other for udp::Socket<'static> {}
impl sealed::Sealed for icmp::Socket<'static> {}
impl Other for icmp::Socket<'static> {}
impl sealed::Sealed for dhcpv4::Socket<'static> {}
impl Other for dhcpv4::Socket<'static> {}
impl sealed::Sealed for dns::Socket<'static> {}
impl Other for dns::Socket<'static> {}

/// One interface's socket set and the TCP sockets in it, each against its object.
pub struct Sockets {
    /// FIRST: dropped before `conns`, so every library socket is gone before its storage.
    set: SocketSet<'static>,
    conns: Vec<Option<Conn>>,
    counters: TcpCounters,
}

impl Default for Sockets {
    fn default() -> Self {
        Self::new()
    }
}

impl Sockets {
    pub fn new() -> Self {
        Self {
            set: SocketSet::new(Vec::new()),
            conns: Vec::new(),
            counters: TcpCounters::default(),
        }
    }

    /// A TCP socket over `obj` connecting `local` → `remote`.
    pub fn connect(
        &mut self,
        cx: &mut Context,
        obj: TcpObject,
        remote: IpEndpoint,
        local: IpListenEndpoint,
        opts: TcpOptions,
    ) -> Result<TcpId, OpenError> {
        self.open(obj, opts, |s| s.connect(cx, remote, local).map_err(OpenError::Connect))
    }

    /// A TCP socket over `obj` waiting for one connection on `local` (one backlog place).
    pub fn listen(
        &mut self,
        obj: TcpObject,
        local: IpListenEndpoint,
        opts: TcpOptions,
    ) -> Result<TcpId, OpenError> {
        self.open(obj, opts, |s| s.listen(local).map_err(OpenError::Listen))
    }

    fn open(
        &mut self,
        mut obj: TcpObject,
        opts: TcpOptions,
        start: impl FnOnce(&mut tcp::Socket<'static>) -> Result<(), OpenError>,
    ) -> Result<TcpId, OpenError> {
        let idx = match self.conns.iter().position(Option::is_none) {
            Some(i) => i,
            None if self.conns.len() < MAX_TCP => {
                self.conns.push(None);
                self.conns.len() - 1
            }
            None => return Err(OpenError::Full),
        };
        // An object's log2 values are inside the contract (`TcpObject::new` checked them).
        let win = StackWindow::new(obj.rx_log2(), obj.tx_log2()).ok_or(OpenError::Range)?;
        let Storage { rx, tx, rx_addr, tx_addr } = obj.lend().ok_or(OpenError::Lent)?;
        let mut sock = tcp::Socket::new(tcp::SocketBuffer::new(rx), tcp::SocketBuffer::new(tx));
        sock.set_nagle_enabled(!opts.nodelay);
        sock.set_keep_alive(opts.keep_alive);
        // On an error, locals drop before parameters: the borrower `sock` goes first, then `obj`.
        start(&mut sock)?;
        let handle = self.set.add(sock);
        self.conns[idx] = Some(Conn {
            handle,
            win,
            rx_addr,
            tx_addr,
            reissue: false,
            shut: false,
            broken: false,
            report_abort: false,
            obj,
        });
        Ok(TcpId(idx as u16))
    }

    /// Before every poll: every TCP socket takes its client's tail and commit.
    pub fn before_poll(&mut self) {
        let Self { set, conns, counters } = self;
        for conn in conns.iter_mut().flatten() {
            conn.apply(set.get_mut::<tcp::Socket>(conn.handle), counters);
        }
    }

    /// One poll of `iface` over this set.
    pub fn poll<D: Device + ?Sized>(
        &mut self,
        iface: &mut Interface,
        now: Instant,
        dev: &mut D,
    ) -> PollResult {
        iface.poll(now, dev, &mut self.set)
    }

    /// When the library next wants a poll.
    pub fn poll_at(&self, iface: &mut Interface, now: Instant) -> Option<Instant> {
        iface.poll_at(now, &self.set)
    }

    /// After every poll: heads, leases; `on` hears each socket whose turn raised an edge.
    pub fn after_poll(&mut self, mut on: impl FnMut(TcpId, Published)) {
        let Self { set, conns, counters } = self;
        for (i, slot) in conns.iter_mut().enumerate() {
            let Some(conn) = slot else { continue };
            let p = conn.publish(set.get_mut::<tcp::Socket>(conn.handle), counters);
            if p != Published::default() {
                on(TcpId(i as u16), p);
            }
        }
    }

    /// `SHUTDOWN`: what the client committed goes out, then the FIN; no lease follows.
    pub fn shutdown(&mut self, id: TcpId) -> bool {
        let Self { set, conns, counters } = self;
        let Some(conn) = conns.get_mut(id.index()).and_then(Option::as_mut) else {
            return false;
        };
        let sock = set.get_mut::<tcp::Socket>(conn.handle);
        conn.apply(sock, counters);
        conn.shut = true;
        conn.win.close_lease();
        sock.close();
        true
    }

    /// Resets the connection (one RST); nothing applies any more. The object stays until
    /// [`Self::close`].
    pub fn abort(&mut self, id: TcpId) -> bool {
        let Some(conn) = self.conns.get_mut(id.index()).and_then(Option::as_mut) else {
            return false;
        };
        self.set.get_mut::<tcp::Socket>(conn.handle).abort();
        conn.win.close_lease();
        conn.shut = true;
        conn.broken = true;
        true
    }

    /// `CLOSE`: the socket leaves the set (and is dropped), then its object (unmapped on the
    /// OS). The id may name another socket afterwards.
    pub fn close(&mut self, id: TcpId) -> bool {
        let Some(conn) = self.conns.get_mut(id.index()).and_then(Option::take) else {
            return false;
        };
        // The borrower leaves the set and drops at the end of this statement; `conn` (and with
        // it the object) at the end of the function.
        let _ = self.set.remove(conn.handle);
        true
    }

    /// The library's connection state.
    pub fn state(&self, id: TcpId) -> Option<tcp::State> {
        let conn = self.conns.get(id.index())?.as_ref()?;
        Some(self.set.get::<tcp::Socket>(conn.handle).state())
    }

    /// The socket's local and remote endpoint as the library holds them (`None` until both are).
    pub fn endpoints(&self, id: TcpId) -> Option<(WireAddr, WireAddr)> {
        let conn = self.conns.get(id.index())?.as_ref()?;
        let s = self.set.get::<tcp::Socket>(conn.handle);
        let wire = |e: IpEndpoint| {
            let smoltcp::wire::IpAddress::Ipv4(a) = e.addr;
            WireAddr { ip: a.octets(), port: e.port }
        };
        Some((wire(s.local_endpoint()?), wire(s.remote_endpoint()?)))
    }

    /// The socket's object (its capability for the client, its header).
    pub fn object(&self, id: TcpId) -> Option<&TcpObject> {
        Some(&self.conns.get(id.index())?.as_ref()?.obj)
    }

    /// What the socket's client stored that had to be clamped or ignored.
    pub fn rejects(&self, id: TcpId) -> Option<WindowRejects> {
        Some(self.conns.get(id.index())?.as_ref()?.win.rejects())
    }

    pub fn counters(&self) -> TcpCounters {
        self.counters
    }

    /// Adds a socket of another kind.
    pub fn add<S: Other>(&mut self, socket: S) -> SocketHandle {
        self.set.add(socket)
    }

    /// A socket of another kind; `None` for a handle of no such socket.
    pub fn get_mut<S: Other>(&mut self, handle: SocketHandle) -> Option<&mut S> {
        self.set.iter_mut().find(|(h, _)| *h == handle).and_then(|(_, s)| S::downcast_mut(s))
    }

    /// Removes a socket of another kind; `None` for a TCP handle (only [`Self::close`] removes
    /// those) or no socket.
    pub fn remove(&mut self, handle: SocketHandle) -> Option<Socket<'static>> {
        let other = self.set.iter().any(|(h, s)| h == handle && !matches!(s, Socket::Tcp(_)));
        other.then(|| self.set.remove(handle))
    }
}
