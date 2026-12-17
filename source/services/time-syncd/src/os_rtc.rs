// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's RTC on the OS (TASK-0299 P2, RFC-0131): which one this machine has —
//! an MMIO window init granted (QEMU's), else the power chip's RTC function the tree names
//! (the board's, read and written through i2cd, which admits only the function's register
//! windows to a holder of `i2c.rtc`), else none. One read at start (the latch rule: two reads
//! agreeing on the second); one write per boot, at the next whole second after the first
//! admitted network time: stop the counter (bit 2 of the control byte only), write the six
//! time bytes in one burst, start it, read back. A reading below timed's floor is the chip's
//! reset value after a power loss: reported `unset`, never offered as time. No line carries a
//! time value.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the pure halves in tests/rtc.rs and pmic-rtc's tests; QEMU `timesync: rtc read
//!   (source=mmio)`; board `timesync: rtc read (source=i2c)`, `timesync: rtc written (readback ok)`

use alloc::string::String;

use nexus_abi::CapQuery;
use nexus_fdt::Fdt;
use nexus_ipc::i2c::{self, I2cError};
use nexus_service_topology::slots::time_syncd as topo;
use pmic_rtc::{ReadFail, CTRL_REG, TIME_LEN, TIME_REG};
use timed::wall::WALL_FLOOR_NS;

use crate::rtc::{i2c_rtc_path, next_second, readback_ok, WritePlan};

/// The capability kind of a device window (`CapQuery::kind_tag`).
const KIND_DEVICE_MMIO: u32 = 2;
/// A readback may run this far past what was written (the write, the start, the reads).
const READBACK_SLACK_S: u64 = 2;
const NS: u64 = 1_000_000_000;

/// The RTC this machine has.
pub(crate) enum Rtc {
    Mmio,
    /// The power chip's function, by its tree path.
    I2c(String),
    None,
}

/// What a read found.
pub(crate) enum Reading {
    /// Unix ns, past the floor.
    Time(u64),
    /// Below the floor: the chip's reset value.
    Unset,
    Unavailable,
}

impl Rtc {
    /// The granted MMIO window wins (it is the machine's RTC); else the tree's I2C function.
    pub(crate) fn find() -> Self {
        let mut info = CapQuery::default();
        let window = nexus_abi::cap_query(nexus_service_topology::DEVICE_MMIO_SLOT, &mut info)
            .is_ok()
            && info.kind_tag == KIND_DEVICE_MMIO;
        if window {
            return Rtc::Mmio;
        }
        let Some(tree) = nexus_abi::device_tree::map_read_only(topo::DEVICE_TREE)
            .and_then(|bytes| Fdt::new(bytes).ok())
        else {
            return Rtc::None;
        };
        let mut buf = [0u8; 96];
        match i2c_rtc_path(&tree, &mut buf) {
            Some(path) => Rtc::I2c(String::from(path)),
            None => Rtc::None,
        }
    }

    /// The source label of its lines.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Rtc::Mmio => "mmio",
            Rtc::I2c(_) => "i2c",
            Rtc::None => "none",
        }
    }

    /// Only the I2C function is written back (QEMU's MMIO RTC is the host's clock).
    pub(crate) fn writable(&self) -> bool {
        matches!(self, Rtc::I2c(_))
    }

    pub(crate) fn read(&self, nonce: &mut u32) -> Reading {
        let epoch_ns = match self {
            Rtc::Mmio => rtc_goldfish::read_epoch_ns(nexus_service_topology::DEVICE_MMIO_SLOT).ok(),
            Rtc::I2c(path) => read_i2c(path, nonce).ok().map(|s| s.saturating_mul(NS)),
            Rtc::None => None,
        };
        match epoch_ns {
            Some(ns) if ns >= WALL_FLOOR_NS => Reading::Time(ns),
            Some(_) => Reading::Unset,
            None => Reading::Unavailable,
        }
    }

    /// Writes the plan's whole second (the caller runs it at `plan.at_mono_ns`) and reads it
    /// back; `Err` names the step that failed.
    pub(crate) fn write(&self, plan: WritePlan, nonce: &mut u32) -> Result<(), &'static str> {
        let Rtc::I2c(path) = self else { return Err("no i2c rtc") };
        let regs = pmic_rtc::encode(plan.epoch_s).map_err(|_| "range")?;
        let mut ctrl = [0u8; 1];
        call(nonce, |n| {
            i2c::read(topo::I2CD.send, topo::REPLY, path, CTRL_REG.into(), &mut ctrl, n)
        })
        .map_err(|_| "ctrl read")?;
        let stopped = [pmic_rtc::stopped(ctrl[0])];
        call(nonce, |n| {
            i2c::write(topo::I2CD.send, topo::REPLY, path, CTRL_REG.into(), &stopped, n)
        })
        .map_err(|_| "stop")?;
        let wrote = call(nonce, |n| {
            i2c::write(topo::I2CD.send, topo::REPLY, path, TIME_REG.into(), &regs, n)
        });
        // Start the counter again whatever the time write did: a stopped RTC loses time.
        let running = [pmic_rtc::running(ctrl[0])];
        let started = call(nonce, |n| {
            i2c::write(topo::I2CD.send, topo::REPLY, path, CTRL_REG.into(), &running, n)
        });
        wrote.map_err(|_| "time write")?;
        started.map_err(|_| "start")?;
        let back = read_i2c(path, nonce).map_err(|_| "readback")?;
        if readback_ok(plan.epoch_s, back, READBACK_SLACK_S) {
            Ok(())
        } else {
            Err("readback differs")
        }
    }
}

/// One i2cd exchange under the next nonce.
fn call<T>(nonce: &mut u32, f: impl FnOnce(u32) -> Result<T, I2cError>) -> Result<T, I2cError> {
    *nonce = nonce.wrapping_add(1);
    f(*nonce)
}

/// The function's time in Unix seconds (latch rule; a calendar-invalid reading is unavailable).
fn read_i2c(path: &str, nonce: &mut u32) -> Result<u64, ()> {
    let regs = pmic_rtc::read_stable(|| {
        let mut regs = [0u8; TIME_LEN];
        call(nonce, |n| {
            i2c::read(topo::I2CD.send, topo::REPLY, path, TIME_REG.into(), &mut regs, n)
        })
        .map(|()| regs)
    })
    .map_err(|_: ReadFail<I2cError>| ())?;
    pmic_rtc::decode(regs).map_err(|_| ())
}

/// The write plan for a sample `epoch_ns` taken at `mono_ns`, seen at `now` (the sample's clock
/// carried forward to now, then the next whole second).
pub(crate) fn plan_from(epoch_ns: u64, mono_ns: u64, now: u64) -> WritePlan {
    let epoch_now = epoch_ns.saturating_add(now.saturating_sub(mono_ns));
    next_second(epoch_now, now)
}
