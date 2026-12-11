// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The one ordered byte stream of a QUIC-v2 session. Send side: a 64 KiB ring of
//! unacknowledged bytes (backpressure above it) with a bounded retransmission queue of lost
//! ranges. Receive side: a 64 KiB window ring with offset reassembly; out-of-order data is placed
//! in the ring and tracked as at most 32 disjoint segments (a 33rd is dropped unacknowledged).
//! Only authenticated DATA frames reach `RecvStream::on_data` (the session's apply step).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; userspace/dsoftbus/core/tests/quic_v2_{recovery,rejects}.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec;

use super::{Reject, RECV_WINDOW, REORDER_SEGMENTS, RETX_QUEUE, SEND_BUFFER, STREAM_LIMIT};

const SEND_MASK: u64 = SEND_BUFFER as u64 - 1;
const RECV_MASK: u64 = RECV_WINDOW as u64 - 1;

/// A byte range of the stream carried by one packet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub off: u64,
    pub len: u16,
}

impl Range {
    pub fn end(&self) -> u64 {
        self.off + u64::from(self.len)
    }
}

/// Copies `src` into the ring `buf` at stream offset `off`.
fn ring_put(buf: &mut [u8], mask: u64, off: u64, src: &[u8]) {
    let start = (off & mask) as usize;
    let first = src.len().min(buf.len() - start);
    buf[start..start + first].copy_from_slice(&src[..first]);
    buf[..src.len() - first].copy_from_slice(&src[first..]);
}

/// Copies from the ring `buf` at stream offset `off` into `dst`.
fn ring_get(buf: &[u8], mask: u64, off: u64, dst: &mut [u8]) {
    let start = (off & mask) as usize;
    let first = dst.len().min(buf.len() - start);
    dst[..first].copy_from_slice(&buf[start..start + first]);
    let rest = dst.len() - first;
    dst[first..].copy_from_slice(&buf[..rest]);
}

pub struct SendStream {
    buf: Box<[u8]>,
    /// Every byte below is acknowledged.
    acked: u64,
    /// The next byte never sent.
    next: u64,
    /// The end of the written bytes.
    end: u64,
    retx: [Range; RETX_QUEUE],
    retx_len: usize,
}

impl Default for SendStream {
    fn default() -> Self {
        Self::new()
    }
}

impl SendStream {
    pub fn new() -> Self {
        Self {
            buf: vec![0u8; SEND_BUFFER].into_boxed_slice(),
            acked: 0,
            next: 0,
            end: 0,
            retx: [Range::default(); RETX_QUEUE],
            retx_len: 0,
        }
    }

    /// Room left in the send buffer (and in the stream's 4 GiB offset space).
    pub fn room(&self) -> usize {
        let used = self.end - self.acked;
        let buf_room = SEND_BUFFER as u64 - used;
        buf_room.min(STREAM_LIMIT - self.end) as usize
    }

    /// Accepts as many bytes as fit; the rest is the caller's to retry (backpressure).
    pub fn write(&mut self, data: &[u8]) -> usize {
        let n = data.len().min(self.room());
        if n > 0 {
            ring_put(&mut self.buf, SEND_MASK, self.end, &data[..n]);
            self.end += n as u64;
        }
        n
    }

    pub fn has_pending(&self) -> bool {
        self.retx_len > 0 || self.next < self.end
    }

    pub fn has_retx(&self) -> bool {
        self.retx_len > 0
    }

    /// Every written byte is acknowledged.
    pub fn is_drained(&self) -> bool {
        self.acked == self.end && self.retx_len == 0
    }

    /// The whole 4 GiB offset space is written and acknowledged.
    pub fn is_exhausted(&self) -> bool {
        self.end == STREAM_LIMIT && self.is_drained()
    }

    /// Takes the lowest queued retransmission, at most `max` bytes of it.
    pub fn take_retx(&mut self, max: usize) -> Option<Range> {
        if self.retx_len == 0 || max == 0 {
            return None;
        }
        let mut best = 0;
        for i in 1..self.retx_len {
            if self.retx[i].off < self.retx[best].off {
                best = i;
            }
        }
        let r = self.retx[best];
        let take = usize::from(r.len).min(max) as u16;
        if take == r.len {
            self.retx_len -= 1;
            self.retx[best] = self.retx[self.retx_len];
        } else {
            self.retx[best] = Range { off: r.off + u64::from(take), len: r.len - take };
        }
        Some(Range { off: r.off, len: take })
    }

    /// Takes at most `max` never-sent bytes.
    pub fn take_new(&mut self, max: usize) -> Option<Range> {
        let avail = self.end - self.next;
        let take = avail.min(max as u64).min(u64::from(u16::MAX)) as u16;
        if take == 0 {
            return None;
        }
        let r = Range { off: self.next, len: take };
        self.next += u64::from(take);
        Some(r)
    }

    /// Copies a range's bytes (it lies inside `[acked, end)`) into `out`.
    pub fn copy_out(&self, r: Range, out: &mut [u8]) {
        ring_get(&self.buf, SEND_MASK, r.off, &mut out[..usize::from(r.len)]);
    }

    /// Queues a lost range. `false` only if the queue is full, which its bound excludes; the
    /// session then closes rather than lose data.
    pub fn on_lost(&mut self, r: Range) -> bool {
        if r.end() <= self.acked || r.len == 0 {
            return true;
        }
        if self.retx_len >= RETX_QUEUE {
            return false;
        }
        self.retx[self.retx_len] = r;
        self.retx_len += 1;
        true
    }

    /// Moves `acked` to the lowest byte still outstanding: `min_in_flight` is the lowest offset
    /// carried by a tracked unacknowledged packet (or `None`).
    pub fn advance_acked(&mut self, min_in_flight: Option<u64>) {
        let mut low = self.next;
        if let Some(m) = min_in_flight {
            low = low.min(m);
        }
        for r in &self.retx[..self.retx_len] {
            low = low.min(r.off);
        }
        if low > self.acked {
            self.acked = low;
        }
    }

    pub fn acked(&self) -> u64 {
        self.acked
    }
}

pub struct RecvStream {
    buf: Box<[u8]>,
    /// The application has read every byte below.
    read: u64,
    /// Every byte below has arrived.
    contig: u64,
    /// Out-of-order segments above `contig`: ascending, disjoint, non-adjacent `[start, end)`.
    segs: [(u64, u64); REORDER_SEGMENTS],
    nsegs: usize,
}

impl Default for RecvStream {
    fn default() -> Self {
        Self::new()
    }
}

impl RecvStream {
    pub fn new() -> Self {
        Self {
            buf: vec![0u8; RECV_WINDOW].into_boxed_slice(),
            read: 0,
            contig: 0,
            segs: [(0, 0); REORDER_SEGMENTS],
            nsegs: 0,
        }
    }

    /// Places authenticated stream bytes. `Ok` means committed (new or already held): the packet
    /// may be acknowledged. `DataBeyondWindow` / `ReorderFull` mean dropped: it must not be.
    pub fn on_data(&mut self, off: u32, bytes: &[u8]) -> Result<(), Reject> {
        let start = u64::from(off);
        let end = start + bytes.len() as u64;
        if end > STREAM_LIMIT {
            return Err(Reject::MalformedFrame);
        }
        if end <= self.contig {
            return Ok(());
        }
        if end > self.read + RECV_WINDOW as u64 {
            return Err(Reject::DataBeyondWindow);
        }
        let s = start.max(self.contig);
        if s > self.contig && self.segments_after_insert(s, end) > REORDER_SEGMENTS {
            return Err(Reject::ReorderFull);
        }
        let skip = (s - start) as usize;
        ring_put(&mut self.buf, RECV_MASK, s, &bytes[skip..]);
        if s == self.contig {
            self.contig = end;
            self.absorb();
        } else {
            self.insert(s, end);
        }
        Ok(())
    }

    fn segments_after_insert(&self, s: u64, e: u64) -> usize {
        let touching = self.segs[..self.nsegs].iter().filter(|&&(a, b)| a <= e && s <= b).count();
        self.nsegs + 1 - touching
    }

    fn insert(&mut self, s: u64, e: u64) {
        let (mut ms, mut me) = (s, e);
        let mut out = [(0u64, 0u64); REORDER_SEGMENTS];
        let mut n = 0;
        let mut placed = false;
        for &(a, b) in &self.segs[..self.nsegs] {
            if b < ms {
                out[n] = (a, b);
                n += 1;
            } else if a > me {
                if !placed {
                    out[n] = (ms, me);
                    n += 1;
                    placed = true;
                }
                out[n] = (a, b);
                n += 1;
            } else {
                ms = ms.min(a);
                me = me.max(b);
            }
            if n >= REORDER_SEGMENTS {
                break;
            }
        }
        if !placed && n < REORDER_SEGMENTS {
            out[n] = (ms, me);
            n += 1;
        }
        self.segs = out;
        self.nsegs = n;
    }

    /// Folds segments that now touch `contig` into it.
    fn absorb(&mut self) {
        let mut k = 0;
        while k < self.nsegs && self.segs[k].0 <= self.contig {
            self.contig = self.contig.max(self.segs[k].1);
            k += 1;
        }
        if k > 0 {
            self.segs.copy_within(k..self.nsegs, 0);
            self.nsegs -= k;
        }
    }

    /// Copies in-order bytes out; returns how many.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let avail = (self.contig - self.read) as usize;
        let n = avail.min(out.len());
        if n > 0 {
            ring_get(&self.buf, RECV_MASK, self.read, &mut out[..n]);
            self.read += n as u64;
        }
        n
    }

    pub fn readable(&self) -> usize {
        (self.contig - self.read) as usize
    }

    pub fn segments(&self) -> usize {
        self.nsegs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembles_out_of_order_and_wraps() {
        let mut r = RecvStream::new();
        let mut sink = [0u8; 8];
        // Push the read point near the ring's end so later data wraps.
        let filler = [7u8; 1000];
        let mut off = 0u32;
        while u64::from(off) + 1000 <= RECV_WINDOW as u64 - 4 {
            r.on_data(off, &filler).unwrap();
            off += 1000;
            let mut big = [0u8; 1000];
            assert_eq!(r.read(&mut big), 1000);
        }
        // Bring the in-order point to 2 bytes before the ring's end.
        let pad = (RECV_WINDOW as u32 - 2) - off;
        r.on_data(off, &filler[..pad as usize]).unwrap();
        let mut big = [0u8; 1000];
        assert_eq!(r.read(&mut big), pad as usize);
        off += pad;
        r.on_data(off + 4, b"efgh").unwrap();
        assert_eq!(r.segments(), 1);
        assert_eq!(r.read(&mut sink), 0);
        r.on_data(off, b"abcd").unwrap();
        assert_eq!(r.segments(), 0);
        assert_eq!(r.read(&mut sink), 8);
        assert_eq!(&sink, b"abcdefgh");
    }

    #[test]
    fn send_ring_backpressure_and_retx_order() {
        let mut s = SendStream::new();
        let data = [1u8; SEND_BUFFER + 10];
        assert_eq!(s.write(&data), SEND_BUFFER);
        assert_eq!(s.write(&data), 0);
        let a = s.take_new(100).unwrap();
        let b = s.take_new(100).unwrap();
        assert!(s.on_lost(b));
        assert!(s.on_lost(a));
        assert_eq!(s.take_retx(60), Some(Range { off: 0, len: 60 }));
        assert_eq!(s.take_retx(100), Some(Range { off: 60, len: 40 }));
        assert_eq!(s.take_retx(100), Some(Range { off: 100, len: 100 }));
        s.advance_acked(None);
        assert_eq!(s.acked(), 200);
        assert_eq!(s.write(&data), 200);
    }
}
