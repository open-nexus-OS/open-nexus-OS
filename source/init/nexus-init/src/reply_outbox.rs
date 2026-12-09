// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Owed route replies (TASK-0370 P0, RFC-0033 amendment 2026-10-21). A route reply
//! that met a full client queue waits HERE — fixed capacity, in ask order per channel — until
//! the kernel's writable member says the queue has room. Pure bookkeeping: no syscall, no
//! allocation; the responder's glue (`route_reply.rs`) does the sends and the arming.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: Unit tests below (order, bounds, flush stops at a full queue, dead/stale)

/// A route reply on the wire: the 13-byte v1 reply plus the echoed nonce (RFC-0093 §1).
pub const FRAME_LEN: usize = 17;

/// Owed replies ONE channel may hold. A client's reply queue takes `CTRL_EP_DEPTH` (8)
/// replies before it is full, and its request queue holds as many asks: a client that read
/// none of 8 replies and is owed 8 more has 16 asks unanswered — twice what its own request
/// queue can carry at once. Past that it is not slow, it is not reading; the reply is dropped
/// loudly instead of letting one client take the shared ring.
pub const OWED_PER_CHANNEL: usize = 8;

/// Owed replies over all channels. The largest burst init produces by itself is the whole
/// route park resuming at once (`route_park::PARK_MAX` = 32 asks); everything else is one
/// reply per ask read from a bounded request queue.
pub const OWED_MAX: usize = 32;

/// One reply init still owes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Owed {
    /// Index into init's control-channel list (the asker).
    pub chan: u16,
    /// The asker's pid when it asked: a respawned service on the same channel never asked.
    pub pid: u32,
    /// The encoded route reply (status, slots, nonce).
    pub frame: [u8; FRAME_LEN],
}

/// The outbox refused a reply: this channel or the whole ring is at its bound.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OutboxFull;

/// What one send attempt of an owed reply came to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Attempt {
    /// Delivered: the reply leaves the outbox.
    Sent,
    /// The queue is still full: this reply and every later one of its channel stay, in order.
    Full,
    /// The client is dead: every owed reply of its channel is dropped.
    Dead,
    /// This one reply has no asker any more (a new incarnation holds the channel): it alone
    /// is dropped.
    Stale,
}

/// Owed replies in arrival order — which is ask order per channel.
pub struct ReplyOutbox {
    owed: [Owed; OWED_MAX],
    len: usize,
}

impl Default for ReplyOutbox {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyOutbox {
    /// An outbox that owes nothing.
    pub const fn new() -> Self {
        Self { owed: [Owed { chan: 0, pid: 0, frame: [0; FRAME_LEN] }; OWED_MAX], len: 0 }
    }

    /// Whether no reply is owed.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether `chan` has a reply waiting: a new reply for it must queue behind, never
    /// overtake.
    pub fn owes(&self, chan: u16) -> bool {
        self.owed[..self.len].iter().any(|o| o.chan == chan)
    }

    /// Queues a reply behind everything already owed. Refused at either bound.
    pub fn push(&mut self, owed: Owed) -> Result<(), OutboxFull> {
        let of_chan = self.owed[..self.len].iter().filter(|o| o.chan == owed.chan).count();
        if self.len >= OWED_MAX || of_chan >= OWED_PER_CHANNEL {
            return Err(OutboxFull);
        }
        self.owed[self.len] = owed;
        self.len += 1;
        Ok(())
    }

    /// Offers every owed reply to `send`, oldest first. A channel whose queue is `Full` keeps
    /// its replies in order and is not offered again in this pass; `still_owing` is called
    /// once for each such channel (the caller arms its writable member).
    pub fn flush(
        &mut self,
        mut send: impl FnMut(&Owed) -> Attempt,
        mut still_owing: impl FnMut(u16),
    ) {
        // Channels settled in this pass: at most one entry per owed reply.
        let mut full = [0u16; OWED_MAX];
        let mut full_len = 0usize;
        let mut dead = [0u16; OWED_MAX];
        let mut dead_len = 0usize;
        let mut kept = 0usize;
        for at in 0..self.len {
            let owed = self.owed[at];
            if dead[..dead_len].contains(&owed.chan) {
                continue;
            }
            if !full[..full_len].contains(&owed.chan) {
                match send(&owed) {
                    Attempt::Sent | Attempt::Stale => continue,
                    Attempt::Dead => {
                        dead[dead_len] = owed.chan;
                        dead_len += 1;
                        continue;
                    }
                    Attempt::Full => {
                        full[full_len] = owed.chan;
                        full_len += 1;
                        still_owing(owed.chan);
                    }
                }
            }
            self.owed[kept] = owed;
            kept += 1;
        }
        self.len = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owed(chan: u16, tag: u8) -> Owed {
        Owed { chan, pid: 7, frame: [tag; FRAME_LEN] }
    }

    /// Flushes with every queue open; returns what left, in order.
    fn drain(outbox: &mut ReplyOutbox) -> Vec<(u16, u8)> {
        let mut sent = Vec::new();
        outbox.flush(
            |o| {
                sent.push((o.chan, o.frame[0]));
                Attempt::Sent
            },
            |_| {},
        );
        sent
    }

    #[test]
    fn owed_replies_leave_in_ask_order_per_channel() {
        let mut outbox = ReplyOutbox::new();
        for (chan, tag) in [(1, 10), (2, 20), (1, 11), (2, 21), (1, 12)] {
            assert_eq!(outbox.push(owed(chan, tag)), Ok(()));
        }
        assert!(outbox.owes(1) && outbox.owes(2) && !outbox.owes(3));
        assert_eq!(drain(&mut outbox), [(1, 10), (2, 20), (1, 11), (2, 21), (1, 12)]);
        assert!(outbox.is_empty());
    }

    #[test]
    fn test_reject_owed_reply_beyond_outbox_bound() {
        let mut outbox = ReplyOutbox::new();
        for tag in 0..OWED_PER_CHANNEL as u8 {
            assert_eq!(outbox.push(owed(4, tag)), Ok(()));
        }
        // The reply past the channel's bound is refused; another channel is not affected.
        assert_eq!(outbox.push(owed(4, 99)), Err(OutboxFull));
        assert_eq!(outbox.push(owed(5, 50)), Ok(()));
        let sent = drain(&mut outbox);
        let of_four: Vec<u8> = sent.iter().filter(|(c, _)| *c == 4).map(|(_, t)| *t).collect();
        assert_eq!(of_four, (0..OWED_PER_CHANNEL as u8).collect::<Vec<u8>>());
        assert!(sent.contains(&(5, 50)));
    }

    #[test]
    fn test_reject_owed_reply_beyond_total_bound() {
        let mut outbox = ReplyOutbox::new();
        for at in 0..OWED_MAX {
            let chan = (at / OWED_PER_CHANNEL) as u16;
            assert_eq!(outbox.push(owed(chan, at as u8)), Ok(()));
        }
        // A channel that owes nothing is refused too: the ring is fixed, it never grows.
        assert_eq!(outbox.push(owed(100, 1)), Err(OutboxFull));
        assert_eq!(drain(&mut outbox).len(), OWED_MAX);
        assert_eq!(outbox.push(owed(100, 1)), Ok(()));
    }

    #[test]
    fn flush_stops_a_channel_at_its_first_full_queue() {
        let mut outbox = ReplyOutbox::new();
        for (chan, tag) in [(1, 10), (2, 20), (1, 11), (2, 21), (1, 12)] {
            assert_eq!(outbox.push(owed(chan, tag)), Ok(()));
        }
        // Channel 1 takes one reply, then its queue is full; channel 2 has room throughout.
        let mut room_one = 1;
        let mut offered = Vec::new();
        let mut owing = Vec::new();
        outbox.flush(
            |o| {
                offered.push((o.chan, o.frame[0]));
                if o.chan == 1 {
                    if room_one == 0 {
                        return Attempt::Full;
                    }
                    room_one -= 1;
                }
                Attempt::Sent
            },
            |chan| owing.push(chan),
        );
        // (1, 12) is never offered: it must not overtake (1, 11).
        assert_eq!(offered, [(1, 10), (2, 20), (1, 11), (2, 21)]);
        assert_eq!(owing, [1]);
        assert!(outbox.owes(1) && !outbox.owes(2));
        assert_eq!(drain(&mut outbox), [(1, 11), (1, 12)]);
    }

    #[test]
    fn a_dead_client_loses_all_its_owed_replies_and_only_its_own() {
        let mut outbox = ReplyOutbox::new();
        for (chan, tag) in [(1, 10), (2, 20), (1, 11), (2, 21)] {
            assert_eq!(outbox.push(owed(chan, tag)), Ok(()));
        }
        let mut offered = 0;
        outbox.flush(
            |o| {
                offered += 1;
                if o.chan == 1 {
                    Attempt::Dead
                } else {
                    Attempt::Full
                }
            },
            |_| {},
        );
        // One attempt tells the death; the second reply of channel 1 is not sent again.
        assert_eq!(offered, 2);
        assert!(!outbox.owes(1));
        assert_eq!(drain(&mut outbox), [(2, 20), (2, 21)]);
    }

    #[test]
    fn a_stale_reply_goes_alone() {
        let mut outbox = ReplyOutbox::new();
        assert_eq!(outbox.push(Owed { chan: 3, pid: 7, frame: [1; FRAME_LEN] }), Ok(()));
        assert_eq!(outbox.push(Owed { chan: 3, pid: 8, frame: [2; FRAME_LEN] }), Ok(()));
        // pid 8 holds the channel now: the reply asked under pid 7 has no asker.
        let mut sent = Vec::new();
        outbox.flush(
            |o| {
                if o.pid != 8 {
                    return Attempt::Stale;
                }
                sent.push(o.frame[0]);
                Attempt::Sent
            },
            |_| {},
        );
        assert_eq!(sent, [2]);
        assert!(outbox.is_empty());
    }
}
