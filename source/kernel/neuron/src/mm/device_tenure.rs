// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: device tenure (ADR-0109, RFC-0134, TASK-0377) as a pure rule: memory a device was
//! told (`vmo_runs`) belongs to the device until its next driver claims it. A device has at most
//! one steward — the process that claimed it after its own reset — and is born without one:
//! whoever drove it before (the loader, a dead driver) is the same case. An object named to a
//! device that has no steward when the object dies is parked, its frames outside the pool; the
//! claim gives back exactly what waited for that device alone. There is no IOMMU on the machines
//! this kernel runs on, so a dead driver's device may still write the frames it was told.
//! Pure — `mm::devices` holds the live table, `mm::vmo` the parked objects, the exit funnel ends
//! a tenure. NOT target-gated (`mod mm` is riscv/none-only), hence the `#[path]` in `lib.rs`.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests` below: the reject matrix, a model with interleaved claims and
//!   deaths); QEMU `KSELFTEST: device tenure ok (`
//! INVARIANTS: a byte named to a device enters the pool only once that device had a steward at or
//!   after the object's end — a living one let go of it, a new one reset the device first; a
//!   claim ends the device's unclaimed state BEFORE the parked objects are walked, so an object
//!   that dies during the walk is never left waiting for a device that has a steward; the
//!   steward is a process, never one of its threads; a process whose exit passed
//!   `steward_gone` is no steward afterwards, whatever its threads still call.

use crate::dma_reach::{DeviceId, MAX_DEVICES};

/// A set of device records, one bit each: what an object was named to, what has no steward.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceMask(u64);

const _: () = assert!(MAX_DEVICES <= u64::BITS as usize, "one bit per device record");

impl DeviceMask {
    /// No device.
    pub const NONE: Self = Self(0);

    /// The set of `dev` alone; empty for an id no record can have.
    #[must_use]
    pub const fn of(dev: DeviceId) -> Self {
        match dev {
            1.. if dev as usize <= MAX_DEVICES => Self(1 << (dev - 1)),
            _ => Self::NONE,
        }
    }

    /// The set as one word (an atomic's value).
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// The set [`DeviceMask::bits`] gave.
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// Whether no device is in the set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The set with `dev` in it.
    #[must_use]
    pub const fn with(self, dev: DeviceId) -> Self {
        Self(self.0 | Self::of(dev).0)
    }

    /// The set without `dev`.
    #[must_use]
    pub const fn without(self, dev: DeviceId) -> Self {
        Self(self.0 & !Self::of(dev).0)
    }

    /// The devices in both sets.
    #[must_use]
    pub const fn both(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Whether `dev` is in the set.
    #[must_use]
    pub const fn contains(self, dev: DeviceId) -> bool {
        !self.both(Self::of(dev)).is_empty()
    }
}

/// What becomes of an object nobody names and nobody maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Disposal {
    /// Its frames go back to the pool.
    Free,
    /// Its frames stay out of the pool until each of these devices was claimed.
    Park(DeviceMask),
}

impl Disposal {
    const fn waiting_for(devices: DeviceMask) -> Self {
        if devices.is_empty() {
            Self::Free
        } else {
            Self::Park(devices)
        }
    }
}

/// The end of an object that was `named` to these devices while those in `unclaimed` have no
/// steward. An object no device was told of is freed at once, whoever died (RFC-0100 §1).
pub const fn dispose(named: DeviceMask, unclaimed: DeviceMask) -> Disposal {
    Disposal::waiting_for(named.both(unclaimed))
}

/// What a parked object `waiting` for these devices becomes once `dev` was claimed.
pub const fn after_claim(waiting: DeviceMask, dev: DeviceId) -> Disposal {
    Disposal::waiting_for(waiting.without(dev))
}

/// Why a claim is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimRefusal {
    /// The slot holds no device capability of the caller's.
    NoDevice,
    /// A flag bit nobody defined.
    Flags,
    /// Another process is the device's steward, and it lives.
    Held,
}

/// The door of the claim, before the table is asked: the caller holds the `device` capability,
/// and no undefined flag is set (none is defined).
pub const fn admit_claim(device: bool, flags: usize) -> Result<(), ClaimRefusal> {
    if !device {
        return Err(ClaimRefusal::NoDevice);
    }
    if flags != 0 {
        return Err(ClaimRefusal::Flags);
    }
    Ok(())
}

/// The process named a device it is not the steward of: it may not learn a bus address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotSteward;

/// What the commit of a claim found (`Tenures::commit_claim`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    /// The process is the steward; `changed`: it was not before this claim.
    Steward { changed: bool },
    /// An exit passed since the claim read `exits`: its look at its own process's life is
    /// void. Nothing was written.
    LookAgain,
}

/// Who drives each device: the process (its leader's pid, never reused) that claimed the record.
pub struct Tenures {
    stewards: [Option<u32>; MAX_DEVICES],
    /// The exits that passed `steward_gone`, counted: what dates a claimant's look at its life.
    exits: u64,
}

impl Tenures {
    /// Every device unclaimed.
    pub const fn new() -> Self {
        Self { stewards: [None; MAX_DEVICES], exits: 0 }
    }

    fn slot(dev: DeviceId) -> Option<usize> {
        usize::from(dev).checked_sub(1).filter(|&i| i < MAX_DEVICES)
    }

    /// `process` becomes the steward of `dev`. Its own claim again changes nothing; a device
    /// whose steward lives is refused to everyone else.
    pub fn claim(&mut self, dev: DeviceId, process: u32) -> Result<(), ClaimRefusal> {
        let i = Self::slot(dev).ok_or(ClaimRefusal::NoDevice)?;
        match self.stewards[i] {
            Some(steward) if steward != process => Err(ClaimRefusal::Held),
            _ => {
                self.stewards[i] = Some(process);
                Ok(())
            }
        }
    }

    /// Whether `process` may name memory to `dev`: only its steward.
    pub fn may_name(&self, dev: DeviceId, process: u32) -> Result<(), NotSteward> {
        match Self::slot(dev).and_then(|i| self.stewards[i]) {
            Some(steward) if steward == process => Ok(()),
            _ => Err(NotSteward),
        }
    }

    /// How many exits passed `steward_gone` so far. A claim reads it BEFORE it looks whether
    /// its process still lives, and commits with what it read (`commit_claim`).
    #[must_use]
    pub fn exits(&self) -> u64 {
        self.exits
    }

    /// The commit of a claim by a process that was seen alive AFTER `exits` answered `seen`.
    /// The look and the commit are two holds of the table, and the claimant may be a thread
    /// whose process's exit passed `steward_gone` between them: a claim written then would make
    /// a dead process the steward for good. So an exit since `seen` voids the look
    /// (`LookAgain`); else as `claim`.
    pub fn commit_claim(
        &mut self,
        seen: u64,
        dev: DeviceId,
        process: u32,
    ) -> Result<Commit, ClaimRefusal> {
        if self.exits != seen {
            return Ok(Commit::LookAgain);
        }
        let changed = self.may_name(dev, process).is_err();
        self.claim(dev, process)?;
        Ok(Commit::Steward { changed })
    }

    /// The task `process` ended: every device it was the steward of has none from here on.
    /// Returns them. Every exit counts, a thread's too: it voids the claims in flight.
    pub fn steward_gone(&mut self, process: u32) -> DeviceMask {
        self.exits = self.exits.wrapping_add(1);
        let mut left = DeviceMask::NONE;
        for (i, steward) in self.stewards.iter_mut().enumerate() {
            if *steward == Some(process) {
                *steward = None;
                left = left.with(i as DeviceId + 1);
            }
        }
        left
    }

    /// The record of `dev` was retired: the next device of that id is born unclaimed.
    pub fn retired(&mut self, dev: DeviceId) {
        if let Some(i) = Self::slot(dev) {
            self.stewards[i] = None;
        }
    }

    /// The devices without a steward.
    #[must_use]
    pub fn unclaimed(&self) -> DeviceMask {
        let ids = (0..MAX_DEVICES).filter(|&i| self.stewards[i].is_none());
        ids.fold(DeviceMask::NONE, |set, i| set.with(i as DeviceId + 1))
    }
}

impl Default for Tenures {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "device_tenure_tests.rs"]
mod tests;
