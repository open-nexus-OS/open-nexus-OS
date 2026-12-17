// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the wall clock's state — anchor, slew ramp, bounds and the in-boot ratchet
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/wall.rs (state table, rejects, generated set/read sequences)
//! RFC: docs/rfcs/RFC-0131-time-enters-timed-through-one-door-sources-in-time-syncd-bounds-in-timed.md
//!
//! SECURITY INVARIANTS:
//! - a denied or refused set changes nothing (every check returns before the first write)
//! - no accepted time outside the floor and ceiling, no stale or future pair
//! - between two sets a read never goes backward; a slew set is continuous at its instant
//! - after `BACKWARD_STEPS` accepted network sets no backward step beyond the slew window
//!
//! Pure: no clock is read here. The caller passes the monotonic instant.

/// 2026-12-01T00:00:00Z. Every RTC reset value lies below it; it only moves forward with releases.
pub const WALL_FLOOR_NS: u64 = 1_796_083_200 * NS_PER_S;
/// 2100-01-01T00:00:00Z.
pub const WALL_CEIL_NS: u64 = 4_102_444_800 * NS_PER_S;
/// The oldest pair accepted: `now − mono_ns` at most this.
pub const MAX_PAIR_AGE_NS: u64 = 2 * NS_PER_S;
/// The largest uncertainty a source may claim.
pub const MAX_UNCERTAINTY_NS: u32 = 1_000_000_000;
/// An offset within this window is slewed, beyond it stepped (or refused when backward).
pub const SLEW_WINDOW_NS: u64 = 500_000_000;
/// The slew rate in parts per million of elapsed monotonic time.
pub const SLEW_PPM: u64 = 500;
/// A backward step beyond the window is allowed only while fewer network sets were accepted.
pub const BACKWARD_STEPS: u32 = 3;

const NS_PER_S: u64 = 1_000_000_000;
const PPM: u64 = 1_000_000;

// The relations the rules below rest on.
const _: () = {
    assert!(WALL_FLOOR_NS < WALL_CEIL_NS);
    // Every accepted time and every offset between two of them fits an `i64`.
    assert!(WALL_CEIL_NS + MAX_PAIR_AGE_NS <= i64::MAX as u64);
    assert!(MAX_PAIR_AGE_NS > 0);
    // The slewed clock still advances: a read never goes backward.
    assert!(SLEW_PPM > 0 && SLEW_PPM < PPM);
    assert!(SLEW_WINDOW_NS > 0 && SLEW_WINDOW_NS <= i64::MAX as u64);
    // A full-window ramp ends before the steady 1024 s sample of RFC-0131 §SNTP.
    assert!(SLEW_WINDOW_NS / SLEW_PPM * PPM <= 1024 * NS_PER_S);
    // The first network set anchors or confirms; at least one more may heal it.
    assert!(BACKWARD_STEPS >= 2);
};

/// Who read the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Rtc,
    Network,
}

/// What an accepted set did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliedKind {
    /// The first time of the boot.
    Anchored,
    /// The clock jumped to the pair.
    Stepped,
    /// The clock ramps toward the pair at `SLEW_PPM`.
    Slewing,
}

/// An accepted set: what it did and the offset (pair − clock) it found, zero for an anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    pub kind: AppliedKind,
    pub offset_ns: i64,
}

/// A bound that refused a set. The state is unchanged.
#[must_use = "a refused set must be answered as refused"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Floor,
    Ceiling,
    Stale,
    Future,
    Uncertainty,
    RtcAnchored,
    Backward,
}

impl Refused {
    /// The word a log line names the refusal by. Never carries a time.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Ceiling => "ceiling",
            Self::Stale => "stale",
            Self::Future => "future",
            Self::Uncertainty => "uncertainty",
            Self::RtcAnchored => "rtc-anchored",
            Self::Backward => "backward",
        }
    }
}

/// Why a set call changed nothing.
#[must_use = "a denied or refused set must be answered as such"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetError {
    /// The caller does not hold `time.set`.
    Denied,
    Refused(Refused),
}

/// What `OP_CLOCK_STATE` reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockState {
    /// `None` while unset; `Network` from the first accepted network set on.
    pub source: Option<Source>,
    /// An RTC reading anchored this boot.
    pub rtc_anchored: bool,
    /// At least one network set was accepted.
    pub network_confirmed: bool,
    /// A slew ramp has not reached its target yet.
    pub slewing: bool,
    /// The uncertainty of the last accepted set; `u32::MAX` while unset.
    pub uncertainty_ns: u32,
}

/// UTC `epoch_ns` at the monotonic instant `mono_ns`, plus the ramp still to apply from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    epoch_ns: u64,
    mono_ns: u64,
    /// The slew target: added (or removed) at `SLEW_PPM` of the time elapsed since `mono_ns`.
    slew_ns: i64,
}

impl Anchor {
    /// The part of the ramp applied after `elapsed_ns`: at most the target, at most the rate.
    fn ramp(&self, elapsed_ns: u64) -> u64 {
        let by_rate = u128::from(elapsed_ns) * u128::from(SLEW_PPM) / u128::from(PPM);
        let target = u128::from(self.slew_ns.unsigned_abs());
        // `by_rate ≤ elapsed_ns`, so the minimum fits a `u64`.
        u64::try_from(by_rate.min(target)).unwrap_or(u64::MAX)
    }

    fn read(&self, mono_ns: u64) -> u64 {
        let elapsed = mono_ns.saturating_sub(self.mono_ns);
        let base = self.epoch_ns.saturating_add(elapsed);
        let ramp = self.ramp(elapsed);
        if self.slew_ns >= 0 {
            base.saturating_add(ramp)
        } else {
            // `ramp ≤ elapsed`: the read stays at or above `epoch_ns` and never decreases.
            base.saturating_sub(ramp)
        }
    }
}

/// The one wall clock (UTC). Unset until the first accepted set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallClock {
    anchor: Option<Anchor>,
    rtc_anchored: bool,
    /// Accepted network sets this boot (the ratchet's count), saturating.
    network_sets: u32,
    uncertainty_ns: u32,
}

impl WallClock {
    /// An unset clock.
    pub const fn new() -> Self {
        Self { anchor: None, rtc_anchored: false, network_sets: 0, uncertainty_ns: u32::MAX }
    }

    /// UTC at the monotonic instant `mono_ns`, `None` while unset.
    pub fn now(&self, mono_ns: u64) -> Option<u64> {
        self.anchor.as_ref().map(|a| a.read(mono_ns))
    }

    /// The state as of the monotonic instant `now_mono_ns` (the instant decides `slewing`).
    pub fn state(&self, now_mono_ns: u64) -> ClockState {
        let source = match (&self.anchor, self.network_sets) {
            (None, _) => None,
            (Some(_), 0) => Some(Source::Rtc),
            (Some(_), _) => Some(Source::Network),
        };
        let slewing = self.anchor.as_ref().is_some_and(|a| {
            a.ramp(now_mono_ns.saturating_sub(a.mono_ns)) < a.slew_ns.unsigned_abs()
        });
        ClockState {
            source,
            rtc_anchored: self.rtc_anchored,
            network_confirmed: self.network_sets > 0,
            slewing,
            uncertainty_ns: self.uncertainty_ns,
        }
    }

    /// The set as the service decides it: without the capability nothing is looked at and
    /// nothing changes.
    pub fn admit(
        &mut self,
        allowed: bool,
        source: Source,
        epoch_ns: u64,
        mono_ns: u64,
        uncertainty_ns: u32,
        now_mono_ns: u64,
    ) -> Result<Applied, SetError> {
        if !allowed {
            return Err(SetError::Denied);
        }
        self.set(source, epoch_ns, mono_ns, uncertainty_ns, now_mono_ns).map_err(SetError::Refused)
    }

    /// Offers the pair "UTC `epoch_ns` at monotonic `mono_ns`", judged at `now_mono_ns`.
    ///
    /// Every refusal returns before the first write (RFC-0131 §Bounds, §Step and slew).
    pub fn set(
        &mut self,
        source: Source,
        epoch_ns: u64,
        mono_ns: u64,
        uncertainty_ns: u32,
        now_mono_ns: u64,
    ) -> Result<Applied, Refused> {
        if epoch_ns < WALL_FLOOR_NS {
            return Err(Refused::Floor);
        }
        if epoch_ns > WALL_CEIL_NS {
            return Err(Refused::Ceiling);
        }
        let Some(age_ns) = now_mono_ns.checked_sub(mono_ns) else {
            return Err(Refused::Future);
        };
        if age_ns > MAX_PAIR_AGE_NS {
            return Err(Refused::Stale);
        }
        if uncertainty_ns > MAX_UNCERTAINTY_NS {
            return Err(Refused::Uncertainty);
        }
        // The pair carried to now. No overflow: both terms are bounded above.
        let target_ns = epoch_ns + age_ns;
        if target_ns > WALL_CEIL_NS {
            return Err(Refused::Ceiling);
        }

        let Some(anchor) = self.anchor else {
            self.accept(source, uncertainty_ns, Anchor::at(target_ns, now_mono_ns));
            return Ok(Applied { kind: AppliedKind::Anchored, offset_ns: 0 });
        };
        if source == Source::Rtc {
            // One RTC reading per boot, and never over a network time.
            return Err(Refused::RtcAnchored);
        }
        let current_ns = anchor.read(now_mono_ns);
        let offset_ns = offset(target_ns, current_ns);
        let within = offset_ns.unsigned_abs() <= SLEW_WINDOW_NS;
        let kind = if self.network_sets == 0 {
            // rtc → network: the network wins, either direction.
            AppliedKind::Stepped
        } else if within {
            AppliedKind::Slewing
        } else if offset_ns > 0 || self.network_sets < BACKWARD_STEPS {
            AppliedKind::Stepped
        } else {
            return Err(Refused::Backward);
        };
        let next = match kind {
            // Folds the ramp so far into the anchor: the read at this instant is unchanged.
            AppliedKind::Slewing => {
                Anchor { epoch_ns: current_ns, mono_ns: now_mono_ns, slew_ns: offset_ns }
            }
            AppliedKind::Anchored | AppliedKind::Stepped => Anchor::at(target_ns, now_mono_ns),
        };
        self.accept(source, uncertainty_ns, next);
        Ok(Applied { kind, offset_ns })
    }

    /// The one place the clock is written.
    fn accept(&mut self, source: Source, uncertainty_ns: u32, anchor: Anchor) {
        match source {
            Source::Rtc => self.rtc_anchored = true,
            Source::Network => self.network_sets = self.network_sets.saturating_add(1),
        }
        self.uncertainty_ns = uncertainty_ns;
        self.anchor = Some(anchor);
    }
}

impl Default for WallClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Anchor {
    const fn at(epoch_ns: u64, mono_ns: u64) -> Self {
        Self { epoch_ns, mono_ns, slew_ns: 0 }
    }
}

/// `target − current`, clamped into an `i64`.
fn offset(target_ns: u64, current_ns: u64) -> i64 {
    let diff = i128::from(target_ns) - i128::from(current_ns);
    i64::try_from(diff).unwrap_or(if diff < 0 { i64::MIN } else { i64::MAX })
}
