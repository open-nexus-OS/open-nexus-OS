// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's RTC facts that need no hardware (TASK-0299 P2, RFC-0131): which I2C
//! RTC function the tree names (the power chip's child, everything above it enabled — i2cd
//! checks again and asks policyd for `i2c.rtc`), and when the network time is written back:
//! at the next whole second of the confirming sample's clock, so the chip's counter starts
//! where the second does. The bus calls are the OS loop's (`os_lite`).
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/rtc.rs (synthetic trees: one function, disabled function/chip/
//!   controller, none; the write's second boundary)

use nexus_fdt::Fdt;

/// The I2C controllers whose chips may hold the function: i2cd's list.
const CONTROLLERS: &[&str] = nexus_service_topology::slots::i2cd::COMPATIBLES;

/// The tree path of the first RTC function whose chip and controller are enabled, written into
/// `buf`; `None` when the board names none.
pub fn i2c_rtc_path<'b>(fdt: &Fdt<'_>, buf: &'b mut [u8]) -> Option<&'b str> {
    let function = fdt.find_compatible(pmic_rtc::COMPATIBLES).find(|f| {
        let chip = f.parent();
        let controller = chip.as_ref().and_then(|c| c.parent());
        match (chip, controller) {
            (Some(chip), Some(controller)) => {
                f.is_enabled()
                    && chip.is_enabled()
                    && controller.is_enabled()
                    && CONTROLLERS.iter().any(|c| controller.is_compatible(c))
            }
            _ => false,
        }
    })?;
    function.path_into(buf)
}

/// When and what to write: at monotonic `at_mono_ns` the wall clock reads whole `epoch_s`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritePlan {
    pub at_mono_ns: u64,
    pub epoch_s: u64,
}

const NS: u64 = 1_000_000_000;

/// The next whole second (or this one, if the pair lies on it) of a clock that read `epoch_ns`
/// at monotonic `mono_ns`.
pub fn next_second(epoch_ns: u64, mono_ns: u64) -> WritePlan {
    let wait = (NS - epoch_ns % NS) % NS;
    WritePlan { at_mono_ns: mono_ns.saturating_add(wait), epoch_s: (epoch_ns + wait) / NS }
}

/// A readback agrees with what was written: the counter ran at most `slack_s` seconds since.
pub fn readback_ok(written_s: u64, read_s: u64, slack_s: u64) -> bool {
    read_s >= written_s && read_s - written_s <= slack_s
}
