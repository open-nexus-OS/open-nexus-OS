// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the health stage of rngd's pipeline (ADR-0108 §3: source → **health** → conditioner →
//! generator). The two continuous tests of SP 800-90B §4.4 on the RAW bytes of a source:
//! the repetition count test (a run of one byte value as long as the cutoff fails) and the
//! adaptive proportion test (one value too often in a window of 512 bytes fails). Both cutoffs
//! are COMPUTED from the source's claimed min-entropy per byte at a false-positive rate of
//! 2^-20 — `rct_cutoff` / `apt_cutoff` are const fns, the host test proves the binomial bound
//! they claim — never typed from a table. `Admission` adds the startup rule: 1024 bytes through
//! both tests before any byte is used; a failure discards the block and restarts the startup
//! test once; two in a row latch the source failed until reboot. Bytes pass through by
//! reference and are never stored, formatted or returned in an error.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/health.rs

/// The false-positive rate of both tests: 2^-`ALPHA_LOG2`.
pub const ALPHA_LOG2: u32 = 20;
/// The adaptive proportion test's window for non-binary samples (SP 800-90B §4.4.2).
pub const APT_WINDOW: u32 = 512;
/// Bytes through both tests before any byte of a source is used.
pub const STARTUP_BYTES: usize = 1024;

/// The repetition count cutoff for a claimed min-entropy of `bits` per byte (1..=8):
/// `1 + ceil(20 / H)` — a run of this many equal bytes fails.
pub const fn rct_cutoff(bits: u32) -> u32 {
    1 + ALPHA_LOG2.div_ceil(bits)
}

/// `P(X >= c)` for `X ~ Binomial(n, 2^-bits)`, in f64 (the pmf walked from `(1 - p)^n`).
pub const fn binomial_tail(n: u32, bits: u32, c: u32) -> f64 {
    let p = 1.0 / (1u64 << bits) as f64;
    let q = 1.0 - p;
    let mut pmf = 1.0;
    let mut i = 0;
    while i < n {
        pmf *= q;
        i += 1;
    }
    // pmf = P(X = 0); sum P(X = k) for k < c and take the complement.
    let mut below = 0.0;
    let mut k = 0;
    while k < c && k <= n {
        below += pmf;
        pmf = pmf * (n - k) as f64 / (k + 1) as f64 * p / q;
        k += 1;
    }
    let tail = 1.0 - below;
    if tail < 0.0 {
        0.0
    } else {
        tail
    }
}

/// The adaptive proportion cutoff for a claimed min-entropy of `bits` per byte (1..=8):
/// `1 + CRITBINOM(W, 2^-H, 1 - 2^-20)` — the smallest count `c` with `P(X >= c) <= 2^-20`
/// for `X ~ Binomial(512, 2^-H)`. A window in which the first byte's value occurs `c` times fails.
pub const fn apt_cutoff(bits: u32) -> u32 {
    let alpha = 1.0 / (1u64 << ALPHA_LOG2) as f64;
    let mut c = 1;
    while c <= APT_WINDOW {
        if binomial_tail(APT_WINDOW, bits, c) <= alpha {
            return c;
        }
        c += 1;
    }
    APT_WINDOW
}

/// Which test failed (named once by rngd: `test=rct|apt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Test {
    Rct,
    Apt,
}

impl Test {
    /// The name in rngd's failure line.
    pub const fn name(self) -> &'static str {
        match self {
            Test::Rct => "rct",
            Test::Apt => "apt",
        }
    }
}

/// The two continuous tests over one source's raw byte stream.
#[derive(Debug)]
pub struct Health {
    rct_cutoff: u32,
    apt_cutoff: u32,
    rct_value: Option<u8>,
    rct_run: u32,
    apt_value: u8,
    apt_count: u32,
    apt_seen: u32,
}

impl Health {
    /// The tests for a source that claims `bits` (1..=8, clamped) of min-entropy per byte.
    pub const fn new(bits: u32) -> Self {
        let bits = if bits == 0 {
            1
        } else if bits > 8 {
            8
        } else {
            bits
        };
        Health {
            rct_cutoff: rct_cutoff(bits),
            apt_cutoff: apt_cutoff(bits),
            rct_value: None,
            rct_run: 0,
            apt_value: 0,
            apt_count: 0,
            apt_seen: 0,
        }
    }

    /// The cutoffs in use: (repetition count, adaptive proportion).
    pub const fn cutoffs(&self) -> (u32, u32) {
        (self.rct_cutoff, self.apt_cutoff)
    }

    /// Forget every run and window (after a failure: the next byte starts both tests afresh).
    pub fn reset(&mut self) {
        self.rct_value = None;
        self.rct_run = 0;
        self.apt_seen = 0;
        self.apt_count = 0;
    }

    /// One raw byte through both tests.
    pub fn feed(&mut self, byte: u8) -> Result<(), Test> {
        if self.rct_value == Some(byte) {
            self.rct_run += 1;
            if self.rct_run >= self.rct_cutoff {
                return Err(Test::Rct);
            }
        } else {
            self.rct_value = Some(byte);
            self.rct_run = 1;
        }
        if self.apt_seen == 0 {
            self.apt_value = byte;
            self.apt_count = 1;
        } else if byte == self.apt_value {
            self.apt_count += 1;
            if self.apt_count >= self.apt_cutoff {
                return Err(Test::Apt);
            }
        }
        self.apt_seen += 1;
        if self.apt_seen >= APT_WINDOW {
            self.apt_seen = 0;
        }
        Ok(())
    }
}

/// What became of a block of raw bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    /// The block went into the startup test (passed so far); none of it is used.
    Startup,
    /// The block passed: it may go to the conditioner.
    Use,
    /// The block failed `Test` and is discarded; the startup test restarts.
    Discarded(Test),
    /// The source failed twice in a row (or earlier): nothing of it is used until reboot.
    Failed(Test),
}

/// The startup rule over [`Health`].
#[derive(Debug)]
pub struct Admission {
    health: Health,
    startup_left: usize,
    failed_once: bool,
    latched: Option<Test>,
}

impl Admission {
    pub const fn new(bits: u32) -> Self {
        Admission {
            health: Health::new(bits),
            startup_left: STARTUP_BYTES,
            failed_once: false,
            latched: None,
        }
    }

    /// `true` once the startup test passed and the source is not failed.
    pub const fn started(&self) -> bool {
        self.startup_left == 0 && self.latched.is_none()
    }

    /// The test that latched the source failed, if any.
    pub const fn failed(&self) -> Option<Test> {
        self.latched
    }

    /// The cutoffs in use (for the one start line).
    pub const fn cutoffs(&self) -> (u32, u32) {
        self.health.cutoffs()
    }

    /// One block of raw bytes through the tests.
    pub fn push(&mut self, block: &[u8]) -> Admit {
        if let Some(t) = self.latched {
            return Admit::Failed(t);
        }
        for &b in block {
            if let Err(t) = self.health.feed(b) {
                return self.fail(t);
            }
        }
        if self.startup_left > 0 {
            self.startup_left = self.startup_left.saturating_sub(block.len());
            if self.startup_left == 0 {
                self.failed_once = false;
            }
            return Admit::Startup;
        }
        self.failed_once = false;
        Admit::Use
    }

    fn fail(&mut self, t: Test) -> Admit {
        self.health.reset();
        if self.failed_once {
            self.latched = Some(t);
            return Admit::Failed(t);
        }
        self.failed_once = true;
        self.startup_left = STARTUP_BYTES;
        Admit::Discarded(t)
    }
}
