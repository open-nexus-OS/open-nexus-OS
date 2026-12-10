// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the single choke point for every payload copy OF OURS in the stack (RFC-0105 §2
//! "Copies, as the gate must report them"). Today only UDP copies: a record's payload between
//! the socket object's ring and the stack library's private packet buffers, once per direction
//! (the library's own copy, packet buffer ↔ frame, is the second of the contract's 2/2). TCP
//! adds nothing here — the library's frame ↔ socket-buffer copy is its one copy per direction,
//! and the drained-buffer move is `tcp::TcpCounters::tx_moved`. Device frames are read and
//! written in place (`phy_ring`), so the NIC path copies nothing of ours either.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (the counters after the TCP and UDP echoes)

/// Payload copies of ours, per direction: how many and how many bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copies {
    /// Copies into the client's objects (received data).
    pub rx: u64,
    /// Bytes of those copies.
    pub rx_bytes: u64,
    /// Copies out of the client's objects (data to send).
    pub tx: u64,
    /// Bytes of those copies.
    pub tx_bytes: u64,
}

impl Copies {
    /// Runs `copy` — one received payload copied by us; it returns `Some(bytes)` when it did
    /// copy, `None` when nothing was copied — and counts it.
    pub(crate) fn count_rx<R>(&mut self, copy: impl FnOnce() -> (Option<usize>, R)) -> R {
        let (n, r) = copy();
        if let Some(n) = n {
            self.rx += 1;
            self.rx_bytes += n as u64;
        }
        r
    }

    /// As [`Self::count_rx`], for a payload to send.
    pub(crate) fn count_tx<R>(&mut self, copy: impl FnOnce() -> (Option<usize>, R)) -> R {
        let (n, r) = copy();
        if let Some(n) = n {
            self.tx += 1;
            self.tx_bytes += n as u64;
        }
        r
    }
}
