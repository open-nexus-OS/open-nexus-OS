// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a value on a 64-byte cache line of its own (TASK-0330 P4). Without Zacas a CAS is an
//! LR/SC loop, and a hart's LR takes the whole line: the walk sequence `CAP_WALKS` shared a line
//! with the kernel lock, every kernel-lock waiter's CAS broke the timer table holder's
//! reservation, and its begin never got through (board, cycle 5: a 150 ms kernel-lock hold, then
//! a hang). A hot global word that other harts write or spin on lives in a [`CacheLine`], so no
//! other symbol shares its line.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: const asserts (each wrapped type: alignment and size exactly [`LINE`]); host
//!   `tests` (two neighbours on distinct lines; the boot check's verdict)
//! PUBLIC API: LINE, CacheLine::new(), Deref, wider_than_line(), check_platform()
//! INVARIANTS: a `CacheLine<T>` starts on a line and fills it exactly — a `T` wider than a line
//!   does not compile; the platform's cache block wider than [`LINE`] is named at boot and the
//!   boot goes on (degrade, never refuse: the padding then halves the sharing, it does not end it).
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use core::ops::Deref;

/// The line the padding assumes, in bytes (the `repr(align)` below spells it as a literal).
pub const LINE: usize = 64;

/// `T` alone on a line: aligned to [`LINE`] and exactly one line long. A `static` of it carries
/// `#[used]`: LLVM's global optimizer splits a static whose only uses are loads and stores into
/// the fields it touches, and the split keeps the alignment but not the size — the linker then
/// packed other symbols behind the word (release build: `LOCK_HOLDER` 8 bytes, `CPU0_WAITING`
/// one byte with `UART0` in its line). A static the used-list names is never split. It also goes
/// into the link section `.data.cache_line`: the link fails if that section is not one line per
/// word (`kernel.ld`), and `scripts/check-cache-lines.sh` fails for a word outside it.
#[repr(align(64))]
pub struct CacheLine<T>(T);

impl<T> CacheLine<T> {
    /// Checked where a `CacheLine<T>` is built: the value fits the line, the line is [`LINE`].
    const ONE_LINE: () = assert!(
        core::mem::align_of::<Self>() == LINE && core::mem::size_of::<Self>() == LINE,
        "a CacheLine is one line: the value fits 64 bytes"
    );

    pub const fn new(value: T) -> Self {
        let () = Self::ONE_LINE;
        Self(value)
    }
}

impl<T> Deref for CacheLine<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Whether a cache block of `block` bytes (0: the platform names none) is wider than the line
/// the padding assumes — then two padded neighbours can share a block again.
#[must_use]
pub const fn wider_than_line(block: usize) -> bool {
    block > LINE
}

/// The boot's look at the harts' cache block (the tree's `riscv,cbom-block-size`, known only
/// where the tree lists Zicbom): one `KINIT:` line when it is wider than [`LINE`], and the boot
/// goes on. On the boot hart, after the platform is parsed.
#[cfg(target_os = "none")]
pub fn check_platform() {
    let block = crate::hal::platform::cbom_block();
    if wider_than_line(block) {
        log_warn!(
            target: "smp",
            "KINIT: cache block {}B wider than the {}B line padding: hot words may share a block",
            block,
            LINE
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{wider_than_line, CacheLine, LINE};
    use core::sync::atomic::{AtomicBool, AtomicU64};

    #[test]
    fn two_neighbours_sit_on_distinct_lines() {
        struct Pair {
            a: CacheLine<AtomicBool>,
            b: CacheLine<AtomicU64>,
        }
        let pair = Pair {
            a: CacheLine::new(AtomicBool::new(false)),
            b: CacheLine::new(AtomicU64::new(0)),
        };
        let (a, b) =
            (&*pair.a as *const AtomicBool as usize, &*pair.b as *const AtomicU64 as usize);
        assert_eq!(a % LINE, 0);
        assert_eq!(b % LINE, 0);
        assert_ne!(a / LINE, b / LINE);
        assert_eq!(core::mem::size_of::<Pair>(), 2 * LINE);
    }

    #[test]
    fn test_reject_a_block_wider_than_the_line() {
        assert!(wider_than_line(128));
        assert!(!wider_than_line(LINE));
        assert!(!wider_than_line(32));
        assert!(!wider_than_line(0), "no block named: nothing to say");
    }
}
