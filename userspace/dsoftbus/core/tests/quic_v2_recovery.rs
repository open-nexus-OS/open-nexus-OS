// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Host suite for the QUIC-v2 transport core's recovery (TASK-0024 P1, RFC-0128 §4): a
//! seeded, deterministic lossy-link emulator (loss, reorder window 8, duplication; xorshift64*)
//! drives two sans-IO sessions in simulated time. Transfer under loss, NewReno halving and
//! congestion-avoidance growth, PTO doubling, handshake give-up, idle close + reopen, sizes and
//! bounds. Run with `--nocapture` for the measured numbers.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use dsoftbus_core::transport::cc::NewReno;
use dsoftbus_core::transport::{
    CloseReason, ConnectionId, Identity, Session, SessionState, INITIAL_WINDOW, MAX_ACK_RANGES,
    MAX_CWND, MAX_DATAGRAM, MIN_WINDOW, MS, RECV_WINDOW, REORDER_SEGMENTS, REPLAY_WINDOW,
    SEND_BUFFER,
};
use nexus_noise_xk::StaticKeypair;

const SEC: u64 = 1_000 * MS;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pct(&mut self, p: u64) -> bool {
        self.next() % 100 < p
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone, Copy)]
struct LinkCfg {
    loss_pct: u64,
    dup_pct: u64,
    reorder_pct: u64,
    reorder_window: u64,
    delay_ns: u64,
    ns_per_byte: u64,
}

const CLEAN: LinkCfg = LinkCfg {
    loss_pct: 0,
    dup_pct: 0,
    reorder_pct: 0,
    reorder_window: 8,
    delay_ns: 10 * MS,
    ns_per_byte: 400, // 20 Mbit/s
};

const LOSSY: LinkCfg = LinkCfg { loss_pct: 10, dup_pct: 5, reorder_pct: 25, ..CLEAN };

struct Pkt {
    at: u64,
    seq: u64,
    to: usize,
    bytes: Vec<u8>,
}

struct Net {
    rng: Rng,
    cfg: LinkCfg,
    free_at: [u64; 2],
    queue: Vec<Pkt>,
    seq: u64,
}

impl Net {
    fn push(&mut self, at: u64, to: usize, bytes: &[u8]) {
        self.seq += 1;
        self.queue.push(Pkt { at, seq: self.seq, to, bytes: bytes.to_vec() });
    }

    fn send(&mut self, now: u64, to: usize, bytes: &[u8]) {
        if self.rng.pct(self.cfg.loss_pct) {
            return;
        }
        let slot = MAX_DATAGRAM as u64 * self.cfg.ns_per_byte;
        let ser = bytes.len() as u64 * self.cfg.ns_per_byte;
        let start = now.max(self.free_at[to]);
        self.free_at[to] = start + ser;
        let mut at = start + ser + self.cfg.delay_ns;
        if self.rng.pct(self.cfg.reorder_pct) {
            // Overtaken by up to `reorder_window` later full-size datagrams.
            at += (1 + self.rng.below(self.cfg.reorder_window)) * slot;
        }
        self.push(at, to, bytes);
        if self.rng.pct(self.cfg.dup_pct) {
            let extra = self.rng.below(self.cfg.reorder_window + 1) * slot;
            self.push(at + extra, to, bytes);
        }
    }

    fn next_at(&self) -> Option<u64> {
        self.queue.iter().map(|p| p.at).min()
    }

    fn pop_due(&mut self, now: u64) -> Option<Pkt> {
        let (i, _) = self
            .queue
            .iter()
            .enumerate()
            .filter(|(_, p)| p.at <= now)
            .min_by_key(|(_, p)| (p.at, p.seq))?;
        Some(self.queue.swap_remove(i))
    }
}

fn identities() -> (Identity, Identity) {
    let a = StaticKeypair::from_secret([0x11; 32]);
    let b = StaticKeypair::from_secret([0x22; 32]);
    (
        Identity { local: a, remote_static: b.public, eph_seed: [0x33; 32] },
        Identity { local: b, remote_static: a.public, eph_seed: [0x44; 32] },
    )
}

/// Two sessions (0 = initiator/sender, 1 = responder/receiver) over the emulated link.
struct Sim {
    s: [Session; 2],
    net: Net,
    now: u64,
    /// Drop every datagram addressed to endpoint `i`.
    blackhole: [bool; 2],
    /// Indexes of endpoint 0's datagrams to drop (0 = MSG1).
    drop_from_a: Vec<u64>,
    a_sent: u64,
    burst: [(u64, u64); 2],
    max_burst: [u64; 2],
    max_datagram: usize,
    max_cwnd: u64,
    last_ok_rx: [u64; 2],
    sends: Vec<(usize, u64)>,
}

impl Sim {
    fn new(seed: u64, cfg: LinkCfg, cid: u32) -> Self {
        let (ia, ib) = identities();
        Self {
            s: [Session::connect(ConnectionId(cid), &ia), Session::accept(ConnectionId(cid), &ib)],
            net: Net { rng: Rng(seed), cfg, free_at: [0; 2], queue: Vec::new(), seq: 0 },
            now: 0,
            blackhole: [false; 2],
            drop_from_a: Vec::new(),
            a_sent: 0,
            burst: [(u64::MAX, 0); 2],
            max_burst: [0; 2],
            max_datagram: 0,
            max_cwnd: 0,
            last_ok_rx: [0; 2],
            sends: Vec::new(),
        }
    }

    fn step(&mut self, app: &mut impl FnMut(&mut [Session; 2], u64) -> bool) -> bool {
        while let Some(p) = self.net.pop_due(self.now) {
            if self.s[p.to].on_datagram(self.now, &p.bytes).is_ok() {
                self.last_ok_rx[p.to] = self.now;
            }
        }
        for e in 0..2 {
            if self.s[e].next_deadline().is_some_and(|d| d <= self.now) {
                self.s[e].on_deadline(self.now);
            }
        }
        let done = app(&mut self.s, self.now);
        for e in 0..2 {
            let mut buf = [0u8; MAX_DATAGRAM];
            while let Some(n) = self.s[e].poll_transmit(self.now, &mut buf) {
                assert!(n <= MAX_DATAGRAM);
                self.max_datagram = self.max_datagram.max(n);
                if self.burst[e].0 != self.now {
                    self.burst[e] = (self.now, 0);
                }
                self.burst[e].1 += n as u64;
                self.max_burst[e] = self.max_burst[e].max(self.burst[e].1);
                self.max_cwnd = self.max_cwnd.max(self.s[e].stats().cwnd);
                self.sends.push((e, self.now));
                let mut drop = self.blackhole[1 - e];
                if e == 0 {
                    drop |= self.drop_from_a.contains(&self.a_sent);
                    self.a_sent += 1;
                }
                if !drop {
                    self.net.send(self.now, 1 - e, &buf[..n]);
                }
            }
        }
        done
    }

    fn next_event(&self) -> Option<u64> {
        [self.net.next_at(), self.s[0].next_deadline(), self.s[1].next_deadline()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Steps until `app` reports done (true) or no event remains before `until` (false).
    fn run(&mut self, until: u64, app: &mut impl FnMut(&mut [Session; 2], u64) -> bool) -> bool {
        let mut same = 0;
        loop {
            if self.step(app) {
                return true;
            }
            let Some(t) = self.next_event() else {
                return false;
            };
            if t > self.now {
                if t > until {
                    return false;
                }
                self.now = t;
                same = 0;
            } else {
                same += 1;
                assert!(same < 1_000, "livelock: a deadline stays due at {} ns", self.now);
            }
        }
    }

    fn establish(&mut self) {
        let ok = self.run(5 * SEC, &mut |s, _| s[0].is_established() && s[1].is_established());
        assert!(ok, "handshake did not finish");
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i.wrapping_mul(31) ^ (i >> 9)) as u8).collect()
}

struct Transfer {
    done_ns: Option<u64>,
    data_ok: bool,
}

fn transfer(sim: &mut Sim, total: usize, until: u64) -> Transfer {
    let src = pattern(total);
    let mut written = 0;
    let mut sink = Vec::with_capacity(total);
    let start = sim.now;
    let done = sim.run(until, &mut |s, _| {
        written += s[0].write(&src[written..]);
        let mut rb = [0u8; 4096];
        loop {
            let n = s[1].read(&mut rb);
            if n == 0 {
                break;
            }
            sink.extend_from_slice(&rb[..n]);
        }
        sink.len() == total
    });
    Transfer { done_ns: done.then(|| sim.now - start), data_ok: sink == src }
}

#[test]
fn transfer_256k_completes_under_loss_reorder_and_duplication() {
    const TOTAL: usize = 256 * 1024;
    let mut worst = 0;
    for seed in 1..=8u64 {
        let mut sim = Sim::new(0x9E37_79B9_7F4A_7C15 ^ seed, LOSSY, 1);
        let t = transfer(&mut sim, TOTAL, 60 * SEC);
        let done = t.done_ns.expect("256 KiB transfer did not finish within 60 s simulated");
        assert!(t.data_ok, "stream bytes differ (seed {seed})");
        let a = sim.s[0].stats();
        let b = sim.s[1].stats();
        println!(
            "lossy seed={seed} time_ms={} retransmits={} lost={} pto={} congestion_events={} \
             persistent={} final_cwnd={} srtt_us={} a_sent={} b_rejected={} b_reorder_dropped={} \
             max_burst={:?} max_datagram={}",
            done / MS,
            a.retransmits,
            a.lost,
            a.pto,
            a.congestion_events,
            a.persistent_congestion,
            a.cwnd,
            a.srtt_ns / 1_000,
            a.packets_sent,
            b.rejected,
            b.reorder_dropped,
            sim.max_burst,
            sim.max_datagram,
        );
        assert!(sim.max_datagram <= MAX_DATAGRAM);
        assert!(sim.max_burst.iter().all(|&b| b <= INITIAL_WINDOW), "burst over 12 000 B");
        assert!(sim.max_cwnd <= MAX_CWND);
        assert!(a.cwnd >= MIN_WINDOW);
        assert!(a.retransmits > 0 && a.lost > 0, "the link lost nothing?");
        worst = worst.max(done);
    }
    println!("lossy worst_time_ms={}", worst / MS);
}

#[test]
fn transfer_on_a_clean_link_is_bounded_by_the_window() {
    let mut sim = Sim::new(7, CLEAN, 1);
    let t = transfer(&mut sim, 256 * 1024, 60 * SEC);
    let done = t.done_ns.expect("clean transfer did not finish");
    assert!(t.data_ok);
    let a = sim.s[0].stats();
    println!(
        "clean time_ms={} retransmits={} lost={} final_cwnd={} srtt_us={} max_burst={:?}",
        done / MS,
        a.retransmits,
        a.lost,
        a.cwnd,
        a.srtt_ns / 1_000,
        sim.max_burst
    );
    assert_eq!(a.lost, 0);
    assert_eq!(a.retransmits, 0);
    // The pacer reaches its burst exactly once the window allows ten full datagrams.
    assert_eq!(sim.max_burst[0], INITIAL_WINDOW);
    assert!(sim.max_cwnd <= MAX_CWND);
    assert_eq!(a.cwnd, MAX_CWND, "slow start ends at the 64 KiB clamp on a clean link");
}

#[test]
fn cwnd_halves_once_per_recovery_period() {
    let mut cc = NewReno::new();
    for _ in 0..10 {
        cc.on_sent(1200);
    }
    // Three losses of one flight (sent before the recovery period began): one halving.
    cc.on_lost(1200);
    cc.on_congestion_event(5, 100);
    assert_eq!(cc.cwnd(), INITIAL_WINDOW / 2);
    cc.on_lost(1200);
    cc.on_congestion_event(7, 110);
    cc.on_lost(1200);
    cc.on_congestion_event(100, 120);
    assert_eq!(cc.cwnd(), INITIAL_WINDOW / 2);
    // A packet sent after the period began: halves again, never below the minimum.
    cc.on_congestion_event(101, 200);
    assert_eq!(cc.cwnd(), INITIAL_WINDOW / 4);
    cc.on_congestion_event(300, 400);
    assert_eq!(cc.cwnd(), MIN_WINDOW);
    cc.on_persistent_congestion();
    assert_eq!(cc.cwnd(), MIN_WINDOW);

    // The same rule through a session: three consecutive datagrams of one flight lost.
    let mut sim = Sim::new(3, CLEAN, 1);
    sim.drop_from_a = vec![20, 21, 22];
    let t = transfer(&mut sim, 128 * 1024, 30 * SEC);
    assert!(t.done_ns.is_some() && t.data_ok);
    let a = sim.s[0].stats();
    assert!(a.lost >= 3, "lost={}", a.lost);
    assert_eq!(a.congestion_events, 1, "one recovery period, one reduction");

    // Two losses far apart: two recovery periods, two reductions.
    let mut sim = Sim::new(3, CLEAN, 1);
    sim.drop_from_a = vec![20, 90];
    let t = transfer(&mut sim, 128 * 1024, 30 * SEC);
    assert!(t.done_ns.is_some() && t.data_ok);
    assert_eq!(sim.s[0].stats().congestion_events, 2);
}

#[test]
fn cwnd_grows_one_datagram_per_cwnd_acked_in_congestion_avoidance() {
    let mut cc = NewReno::new();
    // Slow start: cwnd grows by the acknowledged bytes.
    cc.on_sent(1200);
    cc.on_acked(1200, 1, false);
    assert_eq!(cc.cwnd(), INITIAL_WINDOW + 1200);
    // Application-limited packets do not grow it.
    cc.on_sent(1200);
    cc.on_acked(1200, 2, true);
    assert_eq!(cc.cwnd(), INITIAL_WINDOW + 1200);
    // Enter congestion avoidance.
    cc.on_congestion_event(3, 10);
    let w = cc.cwnd();
    assert_eq!(w, (INITIAL_WINDOW + 1200) / 2);
    assert_eq!(cc.ssthresh(), w);
    // Packets sent inside the recovery period do not grow it.
    cc.on_sent(1200);
    cc.on_acked(1200, 10, false);
    assert_eq!(cc.cwnd(), w);
    // One max datagram per cwnd of acknowledged bytes, exactly.
    let mut acked = 0;
    while acked + 1200 < w {
        cc.on_sent(1200);
        cc.on_acked(1200, 20, false);
        acked += 1200;
        assert_eq!(cc.cwnd(), w, "grew before a full cwnd was acknowledged");
    }
    cc.on_sent(1200);
    cc.on_acked(1200, 20, false);
    assert_eq!(cc.cwnd(), w + MAX_DATAGRAM as u64);
    // Clamped at 64 KiB.
    for _ in 0..10_000 {
        cc.on_sent(1200);
        cc.on_acked(1200, 30, false);
    }
    assert_eq!(cc.cwnd(), MAX_CWND);
}

#[test]
fn pto_doubles_and_the_handshake_gives_up_at_10s() {
    let (ia, _) = identities();
    let mut s = Session::connect(ConnectionId(9), &ia);
    let mut buf = [0u8; MAX_DATAGRAM];
    let mut sends = Vec::new();
    let mut now = 0;
    loop {
        s.on_deadline(now);
        while let Some(n) = s.poll_transmit(now, &mut buf) {
            assert_eq!(n, 12 + nexus_noise_xk::MSG1_LEN);
            sends.push(now);
        }
        match s.next_deadline() {
            Some(t) => now = t,
            None => break,
        }
    }
    // Initial PTO 999 ms (kInitialRtt 333 ms, max_ack_delay 0 in the handshake), doubling.
    assert_eq!(sends, vec![0, 999 * MS, (999 + 1998) * MS, (999 + 1998 + 3996) * MS]);
    assert_eq!(now, 10 * SEC);
    assert_eq!(s.state(), SessionState::Closed(CloseReason::HandshakeTimeout));
    assert!(s.poll_transmit(now, &mut buf).is_none());
}

#[test]
fn responder_gives_up_10s_after_the_first_msg1() {
    let mut sim = Sim::new(5, CLEAN, 4);
    sim.blackhole[0] = true; // MSG2 never reaches the initiator.
    sim.drop_from_a = vec![1, 2, 3, 4]; // only the first MSG1 arrives.
    let ok = sim.run(20 * SEC, &mut |s, _| s[1].is_closed());
    assert!(ok);
    let first_msg1_arrival = 10 * MS + 44 * 400;
    assert_eq!(sim.now, first_msg1_arrival + 10 * SEC);
    assert_eq!(sim.s[1].state(), SessionState::Closed(CloseReason::HandshakeTimeout));
}

#[test]
fn pto_doubles_on_tail_loss_of_an_established_session() {
    let mut sim = Sim::new(11, CLEAN, 2);
    sim.establish();
    // Quiesce: the handshake's ACKs settle.
    sim.run(sim.now + 2 * SEC, &mut |_, _| false);
    sim.blackhole = [true, true];
    let t0 = sim.now;
    sim.s[0].write(&[7u8; 10_000]);
    sim.step(&mut |_, _| false);
    let flight = sim.sends.iter().filter(|&&(e, t)| e == 0 && t == t0).count();
    assert_eq!(flight, 9, "10 000 B leave as one paced flight");
    let mut last_send = t0;
    let mut intervals = Vec::new();
    for _ in 0..4 {
        let d = sim.s[0].next_deadline().unwrap();
        intervals.push(d - last_send);
        sim.now = d;
        sim.step(&mut |_, _| false);
        let probes = sim.sends.iter().filter(|&&(e, t)| e == 0 && t == d).count();
        assert_eq!(probes, 2, "a PTO sends two probes");
        last_send = d;
    }
    for w in intervals.windows(2) {
        assert_eq!(w[1], 2 * w[0], "PTO doubles: {intervals:?}");
    }
    assert_eq!(sim.s[0].stats().pto, 4);
    println!("pto intervals_ms={:?}", intervals.iter().map(|i| i / MS).collect::<Vec<_>>());
}

#[test]
fn idle_close_at_30s_and_reopen() {
    let mut sim = Sim::new(13, CLEAN, 5);
    sim.establish();
    let t = transfer(&mut sim, 16 * 1024, 10 * SEC);
    assert!(t.done_ns.is_some() && t.data_ok);
    let ok = sim.run(sim.now + 120 * SEC, &mut |s, _| s[0].is_closed() && s[1].is_closed());
    assert!(ok, "no idle close");
    for s in &sim.s {
        assert_eq!(s.state(), SessionState::Closed(CloseReason::IdleTimeout));
    }
    // No keepalive: the later of the two closes is exactly 30 s after its last authenticated packet.
    assert_eq!(sim.now, sim.last_ok_rx.iter().copied().max().unwrap() + 30 * SEC);
    assert!(sim.s[0].next_deadline().is_none() && sim.s[1].next_deadline().is_none());

    // Reopen on demand: a new session (new cid) between the same identities.
    let old = (sim.s[0].cid(), sim.now);
    let mut sim2 = Sim::new(14, CLEAN, 6);
    sim2.now = old.1;
    sim2.net.free_at = [old.1; 2];
    let t = transfer(&mut sim2, 64 * 1024, old.1 + 10 * SEC);
    assert!(t.done_ns.is_some() && t.data_ok, "reopen after idle failed");
    assert_ne!(sim2.s[0].cid(), old.0);
}

#[test]
fn no_datagram_over_1200_and_no_burst_over_the_initial_window() {
    for (seed, cfg) in [(21, CLEAN), (22, LOSSY), (23, LOSSY)] {
        let mut sim = Sim::new(seed, cfg, 8);
        let t = transfer(&mut sim, 200 * 1024, 60 * SEC);
        assert!(t.done_ns.is_some() && t.data_ok);
        assert!(sim.max_datagram <= MAX_DATAGRAM, "datagram {} B", sim.max_datagram);
        for b in sim.max_burst {
            assert!(b <= INITIAL_WINDOW, "burst {b} B");
        }
    }
}

#[test]
fn bounds_are_asserted() {
    assert_eq!(SEND_BUFFER, 64 * 1024);
    assert_eq!(RECV_WINDOW, 64 * 1024);
    assert_eq!(MAX_CWND, 64 * 1024);
    assert_eq!(REORDER_SEGMENTS, 32);
    assert_eq!(MAX_ACK_RANGES, 8);
    assert_eq!(REPLAY_WINDOW, 64);
    assert_eq!(MAX_DATAGRAM, 1200);
    assert_eq!(INITIAL_WINDOW, 12_000);
    assert_eq!(MIN_WINDOW, 2_400);
    // The send buffer degrades by backpressure, never by refusal or growth.
    let (ia, _) = identities();
    let mut s = Session::connect(ConnectionId(1), &ia);
    let big = vec![1u8; 100 * 1024];
    assert_eq!(s.write(&big), SEND_BUFFER);
    assert_eq!(s.send_room(), 0);
    assert_eq!(s.write(&big), 0);
    assert_eq!(s.stats().send_full, 2);
}
