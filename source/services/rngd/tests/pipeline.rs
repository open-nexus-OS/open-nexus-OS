// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's pipeline end to end (ADR-0108): a model of the SoC TRNG block (the fact
//! sheet's register protocol, a stale word latched before start) through the source, health,
//! conditioner and generator to a `GET_ENTROPY` reply; the rejects — nothing before the seed,
//! a block that never becomes ready, a biased source — and the virtio-rng stand-in (8 claimed
//! bits per byte, 256-byte blocks) answering the unchanged wire.
//! OWNERS: @runtime @security

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use nexus_hal::Bus;
use rngd::conditioner::{Conditioner, OUTPUT_CLAIMED_BITS};
use rngd::health::{Test, STARTUP_BYTES};
use rngd::pipeline::{Event, Next, Pipeline, Unavailable, RESEED_REQUESTS};
use rngd::protocol::*;
use rngd::serve;
use rngd::source::{Pull, Source, SourceFailure, TrngSource, RAW_BLOCK};
use rngd::MAX_ENTROPY_BYTES;
use trng_mmio::{CONTROL, CONTROL_DATA_VALID, CONTROL_ENABLE, CONTROL_SEEDING, CONTROL_SEED_VALID};
use trng_mmio::{DATA, SEED, SQU_CONTROL, SQU_FLUSH};

const STALE: u32 = 0x6aeb_5bef;
const TRNG_SEED: u32 = 0xdead_beef;
/// Steps after which a test calls a pipeline hung.
const STEP_BOUND: usize = 200_000;

/// The TRNG block: valid bits after a few polls, a fresh word after each flush.
struct Block {
    regs: RefCell<HashMap<usize, u32>>,
    polls: Cell<u32>,
    x: Cell<u64>,
    dead: bool,
    /// Every word read so far (to prove the seed and the stale word never come out).
    words: RefCell<Vec<u32>>,
}

impl Block {
    fn new(dead: bool) -> Self {
        let b = Block {
            regs: RefCell::new(HashMap::new()),
            polls: Cell::new(0),
            x: Cell::new(0x9e37_79b9_7f4a_7c15),
            dead,
            words: RefCell::new(Vec::new()),
        };
        b.regs.borrow_mut().insert(DATA, STALE);
        b
    }

    fn word(&self, a: usize) -> u32 {
        self.regs.borrow().get(&a).copied().unwrap_or(0)
    }
}

impl Bus for &Block {
    fn read(&self, addr: usize) -> u32 {
        if addr == CONTROL && !self.dead {
            let n = self.polls.get() + 1;
            self.polls.set(n);
            let mut c = self.word(CONTROL);
            if n >= 2 {
                if c & CONTROL_SEEDING != 0 {
                    c |= CONTROL_SEED_VALID;
                }
                if c & CONTROL_ENABLE != 0 {
                    c |= CONTROL_DATA_VALID;
                }
            }
            return c;
        }
        if addr == DATA {
            self.words.borrow_mut().push(self.word(DATA));
        }
        self.word(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        if addr == SQU_CONTROL && value & SQU_FLUSH != 0 {
            self.polls.set(0);
            let mut x = self.x.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.x.set(x);
            self.regs.borrow_mut().insert(DATA, (x >> 16) as u32);
            return;
        }
        self.regs.borrow_mut().insert(addr, value);
        if addr == CONTROL {
            self.polls.set(0);
        }
    }
}

/// A byte source: 8 claimed bits, 256-byte blocks (the virtio-rng stand-in); from poll
/// `constant_from` on its output is one constant byte (a device gone bad).
#[derive(Debug)]
struct Bytes {
    x: u64,
    constant_from: usize,
    polls: usize,
}

impl Bytes {
    fn good() -> Self {
        Bytes { x: 0x0123_4567_89ab_cdef, constant_from: usize::MAX, polls: 0 }
    }
}

impl Source for Bytes {
    fn claimed_bits_per_byte(&self) -> u32 {
        8
    }

    fn poll(&mut self, out: &mut [u8; RAW_BLOCK]) -> Pull {
        let constant = self.polls >= self.constant_from;
        self.polls += 1;
        for b in out.iter_mut() {
            *b = match constant {
                true => 0x5a,
                false => {
                    self.x ^= self.x << 13;
                    self.x ^= self.x >> 7;
                    self.x ^= self.x << 17;
                    (self.x >> 24) as u8
                }
            };
        }
        Pull::Raw(RAW_BLOCK)
    }
}

/// Step until idle (or `stop` says so); every event, in order.
fn run<S: Source>(p: &mut Pipeline<S>) -> Vec<Event> {
    let mut events = Vec::new();
    for _ in 0..STEP_BOUND {
        let (next, event) = p.step();
        events.extend(event);
        if next == Next::Idle {
            return events;
        }
    }
    panic!("the pipeline never went idle");
}

fn frame(n: u16, nonce: u32) -> Vec<u8> {
    let mut f = vec![MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY];
    f.extend_from_slice(&nonce.to_le_bytes());
    f.extend_from_slice(&n.to_le_bytes());
    f
}

fn allow(_: u64, _: &[u8]) -> bool {
    true
}

#[test]
fn conditioner_takes_512_claimed_bits_per_output() {
    for (bits, per_output) in [(4u32, 128usize), (8, 64)] {
        let mut c = Conditioner::new(bits);
        assert_eq!(c.bytes_per_output(), per_output);
        assert_eq!(per_output as u32 * bits, OUTPUT_CLAIMED_BITS);
        let raw: Vec<u8> = (0..per_output * 2 + 5).map(|i| (i * 37 + 11) as u8).collect();
        // One byte short of the claim: nothing.
        let (out, rest) = c.absorb(&raw[..per_output - 1]);
        assert!(out.is_none() && rest.is_empty());
        // The claim's last byte: one output; the rest of the block stays for the next one.
        let (out, rest) = c.absorb(&raw[per_output - 1..]);
        assert_eq!(rest.len(), per_output + 5, "the block is split exactly at the claim");
        let out = out.map(|s| format!("{s:?}"));
        assert_eq!(out.as_deref(), Some("Secret32(..)"), "an output exists, its Debug has no byte");
        // The next output needs a whole claim again (fresh state, nothing carried over).
        let (second, rest2) = c.absorb(rest);
        assert!(second.is_some());
        assert_eq!(rest2.len(), 5);
        let (third, _) = c.absorb(rest2);
        assert!(third.is_none(), "5 bytes are not 512 claimed bits");
    }
}

#[test]
fn secret_debug_names_no_byte() {
    let mut p = Pipeline::new(Bytes::good());
    let _ = run(&mut p);
    let shown = format!("{p:?}");
    assert!(shown.contains("Secret32(..)"));
    // The key bytes never print: no 32-byte array shows up in the pipeline's Debug.
    assert!(!shown.contains("key: Some(Secret32(["));
}

/// TRNG model → source → health → conditioner → generator → a `GET_ENTROPY` reply.
#[test]
fn trng_model_through_the_pipeline_to_a_get_entropy_reply() {
    let block = Block::new(false);
    let mut p = Pipeline::new(TrngSource::new(&block, TRNG_SEED));
    // Before the seed: unavailable, never a zero buffer.
    let early = serve::get_entropy(7, &frame(32, 0x11), allow, Some(&mut p));
    assert_eq!(
        &early[..],
        &[MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_UNAVAILABLE, 0x11, 0, 0, 0]
    );
    let events = run(&mut p);
    assert_eq!(events, vec![Event::StartupPassed, Event::Seeded], "one line each, in order");
    assert!(p.ready());
    // The startup test took 1024 bytes, the seed 128 more (4 claimed bits per byte), each word
    // 4 bytes; every run's first word and the stale word were discarded by the step machine.
    let words = block.words.borrow().clone();
    assert!(words.len() >= (STARTUP_BYTES + 128) / 4);
    assert_eq!(block.word(SEED), TRNG_SEED, "the seed went to its register");
    let rsp = serve::get_entropy(7, &frame(32, 0x22), allow, Some(&mut p));
    assert_eq!(
        &rsp[..9],
        &[MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_OK, 0x22, 0, 0, 0]
    );
    let value = &rsp[9..];
    assert_eq!(value.len(), 32);
    assert!(value.iter().any(|&b| b != 0), "not a zero buffer");
    // No raw word of the device appears in the answer (it went through the conditioner).
    for w in &words {
        let le = w.to_le_bytes();
        assert!(!value.windows(4).any(|x| x == le), "a raw device word leaked into a reply");
    }
    assert!(!value.windows(4).any(|x| x == TRNG_SEED.to_le_bytes()));
    let again = serve::get_entropy(7, &frame(32, 0x23), allow, Some(&mut p));
    assert_ne!(&again[9..], value, "two outputs differ");
}

#[test]
fn test_reject_entropy_before_seed() {
    // No pipeline at all (window not granted yet).
    let none: Option<&mut Pipeline<Bytes>> = None;
    let rsp = serve::get_entropy(7, &frame(16, 5), allow, none);
    assert_eq!(rsp.len(), 9);
    assert_eq!(rsp[4], STATUS_UNAVAILABLE);
    // A pipeline in its startup test: unavailable at every step until the seed, never a byte.
    let mut p = Pipeline::new(Bytes::good());
    let mut steps = 0;
    while !p.ready() {
        let mut out = [0xAAu8; 16];
        assert_eq!(p.fill(&mut out), Err(Unavailable::NotSeeded));
        assert_eq!(out, [0xAA; 16], "nothing written before the seed");
        let rsp = serve::get_entropy(7, &frame(16, 5), allow, Some(&mut p));
        assert_eq!((rsp.len(), rsp[4]), (9, STATUS_UNAVAILABLE));
        let _ = p.step();
        steps += 1;
        assert!(steps < STEP_BOUND);
    }
    // 1024 startup bytes in 256-byte blocks, then one block that seeds: five polls.
    assert_eq!(steps, STARTUP_BYTES / RAW_BLOCK + 1);
}

#[test]
fn test_reject_trng_never_ready() {
    let block = Block::new(true);
    let mut p = Pipeline::new(TrngSource::new(&block, TRNG_SEED));
    let events = run(&mut p);
    assert_eq!(events, vec![Event::SourceFailed(SourceFailure::NeverReady)], "one line");
    assert!(p.failed() && !p.ready() && !p.wants_device());
    // It stays failed: no further step, no further line, every request unavailable.
    assert_eq!(p.step(), (Next::Idle, None));
    let rsp = serve::get_entropy(7, &frame(32, 9), allow, Some(&mut p));
    assert_eq!((rsp.len(), rsp[4]), (9, STATUS_UNAVAILABLE));
    assert!(block.words.borrow().is_empty(), "no data word was ever read");
}

#[test]
fn test_reject_biased_source_latches_once_and_erases_the_key() {
    // A good source seeds (4 startup blocks + 1); from its sixth poll the device is constant.
    let mut p = Pipeline::new(Bytes { constant_from: 5, ..Bytes::good() });
    assert_eq!(run(&mut p), vec![Event::StartupPassed, Event::Seeded]);
    assert!(p.ready());
    let mut out = [0u8; 32];
    for _ in 0..RESEED_REQUESTS {
        assert_eq!(p.fill(&mut out), Ok(()));
    }
    assert!(p.wants_device(), "a reseed block is due after RESEED_REQUESTS outputs");
    // The reseed gathering meets the bad output: discarded once, latched on the second.
    let events = run(&mut p);
    assert_eq!(events, vec![Event::HealthFailed(Test::Rct)], "latched, named once");
    assert!(p.failed() && !p.ready() && !p.wants_device());
    out = [0xAA; 32];
    assert_eq!(p.fill(&mut out), Err(Unavailable::Failed), "the seeded key is erased");
    assert_eq!(out, [0xAA; 32]);
    assert_eq!(p.step(), (Next::Idle, None), "no second line");
}

#[test]
fn reseed_gathers_after_use_and_serving_goes_on() {
    let mut p = Pipeline::new(Bytes::good());
    let _ = run(&mut p);
    assert!(!p.wants_device(), "seeded: the device rests (no periodic wake)");
    let mut first = [0u8; 32];
    for _ in 0..RESEED_REQUESTS {
        assert_eq!(p.fill(&mut first), Ok(()));
    }
    assert!(p.wants_device());
    // Serving goes on while the block is gathered (requests never wait for it).
    assert_eq!(p.fill(&mut first), Ok(()));
    assert_eq!(run(&mut p), vec![], "a reseed is no line");
    assert!(!p.wants_device(), "reseeded: the device rests again");
    assert_eq!(p.fill(&mut first), Ok(()));
}

#[test]
fn requests_never_step_the_source() {
    let block = Block::new(false);
    let mut p = Pipeline::new(TrngSource::new(&block, TRNG_SEED));
    let _ = run(&mut p);
    let reads = block.words.borrow().len();
    let mut out = [0u8; MAX_ENTROPY_BYTES];
    for _ in 0..(RESEED_REQUESTS * 3) {
        assert_eq!(p.fill(&mut out), Ok(()));
    }
    assert_eq!(block.words.borrow().len(), reads, "a request never touched the device");
    // Fills past the reseed point only make the device wanted; `step` alone polls it.
    assert!(p.wants_device());
}

/// virtio-rng's place in the pipeline: 8 claimed bits per byte, the same wire as before —
/// oversized, zero, denied and malformed answers byte for byte as the v1 handler gave them.
#[test]
fn virtio_path_unchanged_in_behavior() {
    let mut p = Pipeline::new(Bytes::good());
    let _ = run(&mut p);
    let ok = serve::get_entropy(1, &frame(MAX_ENTROPY_BYTES as u16, 3), allow, Some(&mut p));
    assert_eq!(ok.len(), 9 + MAX_ENTROPY_BYTES);
    assert_eq!(ok[4], STATUS_OK);
    let over = serve::get_entropy(1, &frame(MAX_ENTROPY_BYTES as u16 + 1, 3), allow, Some(&mut p));
    assert_eq!(
        &over[..],
        &[MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_OVERSIZED, 3, 0, 0, 0]
    );
    let zero = serve::get_entropy(1, &frame(0, 3), allow, Some(&mut p));
    assert_eq!(zero[4], STATUS_OVERSIZED);
    let mut asked = None;
    let denied = serve::get_entropy(
        0xDEAD_BEEF,
        &frame(32, 3),
        |sid, cap| {
            asked = Some((sid, cap.to_vec()));
            false
        },
        Some(&mut p),
    );
    assert_eq!(
        &denied[..],
        &[MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_DENIED, 3, 0, 0, 0]
    );
    assert_eq!(
        asked,
        Some((0xDEAD_BEEF, CAP_RNG_ENTROPY.to_vec())),
        "policy sees the kernel's sid"
    );
    let short = serve::get_entropy(1, &frame(32, 3)[..9], allow, Some(&mut p));
    assert_eq!(
        &short[..],
        &[MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_MALFORMED]
    );
    assert_eq!(
        serve::classify(&[b'X', b'Y', VERSION, 1]),
        serve::Frame::Malformed { op: OP_GET_ENTROPY }
    );
    assert_eq!(serve::classify(&[MAGIC0, MAGIC1, 9, 2]), serve::Frame::Malformed { op: 2 });
    assert_eq!(serve::classify(&[MAGIC0, MAGIC1, VERSION, 7]), serve::Frame::Malformed { op: 7 });
    assert_eq!(serve::classify(&frame(1, 0)), serve::Frame::GetEntropy);
}
