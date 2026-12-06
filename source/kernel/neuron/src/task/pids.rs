// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how pids are handed out (TASK-0330 P10, Decision 1: `PIDS`, class Registry). Pure:
//! the kernel holds it under its registry lock and takes nothing beneath. A pid goes to one task
//! for the life of the kernel — its record is that task's tombstone after its death. A spawn
//! that fails before its child is born gives its pid back: nobody ever had it. A pid given back
//! goes again only to a child of a parent below it: a child's pid is above its parent's and its
//! leader's, which is the order two process locks are taken in.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests` below (host): `test_reject_a_spare_pid_below_its_parent`,
//!   `test_reject_a_pid_handed_out_twice`
//! INVARIANTS: a pid is out (handed and not given back) at most once; every pid handed to a
//!   child of `parent` is above `parent`; the spares are below `next` and none of them is out

/// Pids given back and not handed out again, at most; past them a pid given back is spent.
pub const SPARES: usize = 8;

/// The next pid and the spares.
pub struct Pids {
    next: u32,
    spare: [u32; SPARES],
    spares: usize,
}

impl Pids {
    /// Pid 0 is the bootstrap task's: the first spawn gets 1.
    pub const fn new() -> Self {
        Self { next: 1, spare: [0; SPARES], spares: 0 }
    }

    /// A pid for a child of `parent`: the lowest spare above it, else the next. `None`: spent.
    pub fn take(&mut self, parent: u32) -> Option<u32> {
        let above = self.spare[..self.spares]
            .iter()
            .enumerate()
            .filter(|(_, pid)| **pid > parent)
            .min_by_key(|(_, pid)| **pid)
            .map(|(at, _)| at);
        if let Some(at) = above {
            let pid = self.spare[at];
            self.spares -= 1;
            self.spare[at] = self.spare[self.spares];
            return Some(pid);
        }
        let pid = self.next;
        self.next = pid.checked_add(1)?;
        Some(pid)
    }

    /// A spawn that failed before its child was born gives its pid back. The last one handed
    /// out is the next again (as if never taken); another waits among the spares.
    pub fn give_back(&mut self, pid: u32) {
        if pid.checked_add(1) == Some(self.next) {
            self.next = pid;
        } else if self.spares < SPARES {
            self.spare[self.spares] = pid;
            self.spares += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn a_failed_spawn_gives_its_pid_to_the_next_spawn() {
        let mut pids = Pids::new();
        assert_eq!(pids.take(0), Some(1));
        assert_eq!(pids.take(1), Some(2));
        pids.give_back(2);
        assert_eq!(pids.take(0), Some(2), "the last one is the next again");
        assert_eq!(pids.take(0), Some(3));
        pids.give_back(2);
        assert_eq!(pids.take(1), Some(2), "a spare above the parent");
        assert_eq!(pids.take(1), Some(4));
    }

    #[test]
    fn test_reject_a_spare_pid_below_its_parent() {
        let mut pids = Pids::new();
        for expect in 1..=6 {
            assert_eq!(pids.take(0), Some(expect));
        }
        pids.give_back(3);
        // Pid 5 asks: 3 is below it, so it gets a fresh pid; 3 stays for a parent below it.
        assert_eq!(pids.take(5), Some(7));
        assert_eq!(pids.take(2), Some(3));
        assert_eq!(pids.take(2), Some(8));
    }

    #[test]
    fn test_reject_a_pid_handed_out_twice() {
        // Random takes and gives: a pid is out once at most, and every pid taken for a parent —
        // the bootstrap task or one out now, as a parent is a task — is above it.
        let mut seed = 0x2545_f491_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for _ in 0..200 {
            let mut pids = Pids::new();
            let mut out: Vec<u32> = Vec::new();
            for _ in 0..64 {
                if next() % 3 != 0 || out.is_empty() {
                    let pick = next() as usize % (out.len() + 1);
                    let parent = out.get(pick).copied().unwrap_or(0);
                    let pid = pids.take(parent).expect("pids");
                    assert!(pid > parent, "pid {} for parent {}", pid, parent);
                    assert!(!out.contains(&pid), "pid {} out twice", pid);
                    out.push(pid);
                } else {
                    let at = next() as usize % out.len();
                    pids.give_back(out.swap_remove(at));
                }
            }
        }
    }

    #[test]
    fn a_full_spare_list_spends_the_pid() {
        let mut pids = Pids::new();
        let taken: Vec<u32> = (0..12).map(|_| pids.take(0).expect("pid")).collect();
        for pid in &taken[..SPARES + 1] {
            pids.give_back(*pid);
        }
        let again: Vec<u32> = (0..SPARES).map(|_| pids.take(0).expect("pid")).collect();
        assert!(again.iter().all(|pid| taken[..SPARES].contains(pid)));
        assert_eq!(pids.take(0), Some(13), "the ninth was spent");
    }
}
