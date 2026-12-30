// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The device's side of `nx lab bulk`: where the desk's (or the lane's) peer is, and one
//! connection asked for one thing by its first byte. The bytes both ways are one pattern, the
//! byte at stream position `p` is `p % PERIOD`, so a hole or a repeat shows wherever it falls.
//! Users: the driver's kill (`driver_restart`) and the speed reading (`perf`).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the QEMU kill lane (`just ci-os-net-kill`); the peer's own tests
//!   (`tools/nx/src/lab_bulk.rs`)

use nexus_net::client::{Tcp, TcpOptions};
use nexus_net::wire::WireAddr;

use super::Net;

/// The lane's peer: user-mode networking maps the gateway to the host's loopback.
const LAB_ON_QEMU: WireAddr = WireAddr { ip: [10, 0, 2, 2], port: 12_500 };
/// The pattern's period: a prime, so no page, segment or ring slot repeats it.
pub(crate) const PERIOD: usize = 251;

/// What the peer is asked for: the connection's first byte (`tools/nx/src/lab_bulk.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Ask {
    /// The peer's fixed length of the pattern (8 MiB), then the end of the stream.
    Whole = b'W',
    /// The pattern until this side leaves.
    Endless = b'E',
    /// Take what this side sends until its end, answer the count (8 bytes, little-endian).
    Take = b'T',
}

/// Where the peer is; `None` on a board whose image names none.
pub(crate) fn peer(board: bool) -> Option<WireAddr> {
    if board {
        crate::os_lite::tls_fetch::parse_endpoint(option_env!("NEXUS_LAB_BULK_ADDR")?)
    } else {
        Some(LAB_ON_QEMU)
    }
}

/// The pattern's byte at stream position `pos`.
pub(crate) fn pattern(pos: usize) -> u8 {
    (pos % PERIOD) as u8
}

/// A connection to the peer with `ask` said, asking for windows of `2^win` bytes each way; what
/// the stack granted is the socket's (`Tcp::sizes`).
pub(crate) fn open(net: &mut Net, peer: WireAddr, ask: Ask, win: u8) -> Option<Tcp> {
    let opts = TcpOptions { rx_log2: win, tx_log2: win, ..TcpOptions::default() };
    let mut stream = net.connect_with(peer, opts)?;
    if net.write_all(&mut stream, &[ask as u8]) {
        return Some(stream);
    }
    net.close(stream);
    None
}
