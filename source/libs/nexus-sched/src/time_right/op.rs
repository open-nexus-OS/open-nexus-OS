// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the sched syscall's time-right operation (RFC-0120 §The syscall) — one definition on
//! both sides of the ABI: registers `(TIME_RIGHT_OP, op, a, b, c, d)` in, one register out.
//! OWNERS: @kernel-team
//! PUBLIC API: TIME_RIGHT_OP, TimeRightOp
//! DEPENDS_ON: core
//! INVARIANTS: an op's number never changes
//! TEST_COVERAGE: the kernel's `KSELFTEST: test_reject_time_right_*` lines (through the table)

/// The sched syscall's time-right operation (RFC-0120 §Syscall surface): registers
/// `(TIME_RIGHT_OP, op, a, b, c, d)` in, one register out; `a` is a capability slot holding a
/// `TimeRight` for every op but [`TimeRightOp::ClaimRoot`].
pub const TIME_RIGHT_OP: usize = 8;

/// What a time-right call does (the second register).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum TimeRightOp {
    /// The root right into a new slot — once, for init. Returns the slot.
    ClaimRoot = 0,
    /// What right `a` was given and still holds: `(total << 32) | own`, in ppm.
    Held = 1,
    /// A right of `b` ppm derived from right `a` into a new slot, with grain `c` ppm (0: the
    /// parent's). Returns the slot.
    Derive = 2,
    /// `c` ppm of right `a` with period `d` ns bound to task `b` (0: the caller). Returns the
    /// hart it is admitted on.
    Bind = 3,
    /// Ends task `b`'s reservation if right `a` bound it.
    Unbind = 4,
    /// Revokes right `a` and everything derived from it.
    Revoke = 5,
    /// Binds the endpoint in slot `b` to right `a`: a budget that runs out below `a` is an
    /// event there (`OP_BUDGET_EXHAUSTED`). Slot `usize::MAX` ends the watch.
    Watch = 6,
}

impl TimeRightOp {
    /// The op a register names; `None` for one no op has.
    #[must_use]
    pub const fn from_raw(raw: usize) -> Option<Self> {
        Some(match raw {
            0 => Self::ClaimRoot,
            1 => Self::Held,
            2 => Self::Derive,
            3 => Self::Bind,
            4 => Self::Unbind,
            5 => Self::Revoke,
            6 => Self::Watch,
            _ => return None,
        })
    }
}
