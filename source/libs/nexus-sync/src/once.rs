// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Something that is done once per process, whichever thread comes first
//! (TASK-0366 P1). The others sleep until it is done; afterwards a call is one atomic load.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (eight host threads, one run)

use core::sync::atomic::{AtomicU32, Ordering};

use crate::park;

const NEW: u32 = 0;
const RUNNING: u32 = 1;
/// Running, and a thread sleeps until it is done.
const AWAITED: u32 = 2;
const DONE: u32 = 3;

/// Runs its closure once.
pub struct Once {
    state: AtomicU32,
}

impl Once {
    /// Nothing ran yet.
    pub const fn new() -> Self {
        Self { state: AtomicU32::new(NEW) }
    }

    /// Whether the one run is over.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.state.load(Ordering::Acquire) == DONE
    }

    /// Runs `f` if no call ran it yet; returns once the one run is over.
    pub fn call_once(&self, f: impl FnOnce()) {
        if self.is_done() {
            return;
        }
        if self.state.compare_exchange(NEW, RUNNING, Ordering::Acquire, Ordering::Acquire).is_ok() {
            f();
            if self.state.swap(DONE, Ordering::Release) == AWAITED {
                park::wake(&self.state, usize::MAX);
            }
            return;
        }
        loop {
            match self.state.load(Ordering::Acquire) {
                DONE => return,
                RUNNING => {
                    let _ = self.state.compare_exchange(
                        RUNNING,
                        AWAITED,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                }
                _ => {
                    let _ = park::wait(&self.state, AWAITED, 0, false);
                }
            }
        }
    }
}

impl Default for Once {
    fn default() -> Self {
        Self::new()
    }
}
