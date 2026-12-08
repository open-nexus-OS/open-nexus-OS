// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a thread's start may ask (RFC-0124 §4) as a pure rule — host-tested here,
//! applied by `syscall::api::thread` (which compiles for the target only). The kernel makes a
//! thread's stack, so it bounds what the caller sizes (ADR-0091): the bytes asked for are
//! rounded up to pages and lie between a floor and a ceiling — refused outside, never clamped,
//! so a caller that asked for more than it gets does not find out by overflowing. One guard
//! page lies below the stack. No flag is defined: a set bit is a caller built for a later
//! kernel, and it is refused rather than ignored.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (`test_reject_thread_stack_out_of_bounds`); `SELFTEST: thread
//!   stack bounds ok` at boot (the syscall)

const PAGE: usize = 4096;

/// The smallest stack a thread is started on.
pub const STACK_MIN: usize = 4 * PAGE;
/// The largest. The pages are committed when they are touched, so this bounds the address
/// range one thread takes and the object's page table, not memory.
pub const STACK_MAX: usize = 8 * 1024 * 1024;
/// The guard below a stack: one page, recorded and never committed.
pub const GUARD: usize = PAGE;

/// Why a start is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// A flag bit is set (none is defined).
    Flags,
    /// The stack asked for is below the floor or above the ceiling.
    Stack,
}

/// The stack's bytes for a start that asks for `stack_bytes` with `flags`: page-rounded, within
/// the bounds. The region the kernel records is [`GUARD`] more, the guard being its lowest page.
pub fn stack_len(stack_bytes: usize, flags: usize) -> Result<usize, Refused> {
    if flags != 0 {
        return Err(Refused::Flags);
    }
    let len = stack_bytes.checked_add(PAGE - 1).ok_or(Refused::Stack)? & !(PAGE - 1);
    if !(STACK_MIN..=STACK_MAX).contains(&len) {
        return Err(Refused::Stack);
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_is_rounded_up_to_pages_inside_the_bounds() {
        assert_eq!(stack_len(STACK_MIN, 0), Ok(STACK_MIN));
        assert_eq!(stack_len(STACK_MIN + 1, 0), Ok(STACK_MIN + PAGE));
        assert_eq!(stack_len(64 * 1024, 0), Ok(64 * 1024));
        assert_eq!(stack_len(STACK_MAX, 0), Ok(STACK_MAX));
        assert_eq!(stack_len(STACK_MAX - 1, 0), Ok(STACK_MAX));
    }

    #[test]
    fn test_reject_thread_stack_out_of_bounds() {
        assert_eq!(stack_len(0, 0), Err(Refused::Stack));
        assert_eq!(stack_len(STACK_MIN - PAGE, 0), Err(Refused::Stack), "below the floor");
        assert_eq!(stack_len(STACK_MIN - PAGE + 1, 0), Ok(STACK_MIN), "rounded up, not refused");
        assert_eq!(stack_len(STACK_MAX + 1, 0), Err(Refused::Stack), "above the ceiling");
        assert_eq!(stack_len(usize::MAX, 0), Err(Refused::Stack), "no wrap into the bounds");
        assert_eq!(stack_len(usize::MAX - PAGE, 0), Err(Refused::Stack));
    }

    #[test]
    fn test_reject_thread_start_with_an_unknown_flag() {
        assert_eq!(stack_len(STACK_MIN, 1), Err(Refused::Flags));
        assert_eq!(stack_len(STACK_MIN, 1 << 63), Err(Refused::Flags));
        // The flag is judged first: a caller built for a later kernel learns that, not a size.
        assert_eq!(stack_len(0, 2), Err(Refused::Flags));
    }
}
