// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `svc.vault.*` and `svc.session.login` (RFC-0138 part 2): app-host is the one process
//! that carries a typed password to the vault. This file is what the host tests reach — the
//! error codes a page sees, the class a line names, and the two deadlines behind
//! `VaultEvent { WaitOver, ShownExpired }`. The calls themselves are `effect_vault/call.rs` (a
//! chain of legs: prove, then use the grant) and `effect_vault/host.rs` (the effect host's side).
//!
//! The rules:
//! - a password, a grant and a shown secret are in buffers that are overwritten when dropped,
//!   on every way out; `copy` hands the secret to the clipboard's secret slot and never makes it
//!   a DSL value;
//! - a line names a method and a class, and a count for `list` — nothing a person typed;
//! - one deadline per case, armed from an answer's seconds; the newer arm replaces the older,
//!   zero seconds ends it. No tick, no poll.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file (host: codes, lines, deadlines); the order of legs
//!   `svc_calls_chain_tests.rs` (host); the pages `tests/dsl_apps_conformance` (`greeter_login`);
//!   QEMU `apphost: dsl svc vault.<method> …`, `apphost: dsl svc session.login …`

extern crate alloc;

use alloc::string::String;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod call;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod host;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(crate) use call::Method;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(crate) use host::Side;

/// The password is not the user's.
pub(crate) const ERR_WRONG: u32 = 1;
/// Too many wrong ones: the next attempt is taken after the wait.
pub(crate) const ERR_WAIT: u32 = 2;
/// No password is set.
pub(crate) const ERR_NO_PASSWORD: u32 = 3;
/// The password's record opens in no copy.
pub(crate) const ERR_DAMAGED: u32 = 4;
/// The vault (or the session service) does not answer.
pub(crate) const ERR_UNAVAILABLE: u32 = 5;
/// Refused: not this app's to ask, not this item, not this state.
pub(crate) const ERR_DENIED: u32 = 6;
/// A length no password or user has.
pub(crate) const ERR_LENGTH: u32 = 7;

/// How long a shown secret stays before `VaultEvent::ShownExpired`.
pub(crate) const SHOWN_SECONDS: u32 = 30;

/// The class a line names for a call's end: `None` = it went well.
pub(crate) const fn class(err: Option<u32>) -> &'static str {
    match err {
        None => "ok",
        Some(ERR_WRONG) => "wrong",
        Some(ERR_WAIT) => "wait",
        Some(ERR_DAMAGED) => "damaged",
        Some(ERR_UNAVAILABLE) => "unavailable",
        // No password to prove, a length that is none, and every refusal.
        Some(_) => "denied",
    }
}

/// The line of a call's end: `apphost: dsl svc <service>.<method> <class>`, with ` (n=…)` for a
/// count. It is built from names of this file and numbers only.
pub(crate) fn line(name: &str, err: Option<u32>, count: Option<usize>) -> String {
    let mut line = String::from("apphost: dsl svc ");
    line.push_str(name);
    line.push(' ');
    line.push_str(class(err));
    if let Some(n) = count {
        line.push_str(&alloc::format!(" (n={n})"));
    }
    line
}

/// A case of the host event `VaultEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Case {
    /// The wait after wrong passwords is over.
    WaitOver,
    /// A shown secret's time is over.
    ShownExpired,
}

impl Case {
    /// The case as a program declares it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::WaitOver => "WaitOver",
            Self::ShownExpired => "ShownExpired",
        }
    }

    const fn at(self) -> usize {
        match self {
            Self::WaitOver => 0,
            Self::ShownExpired => 1,
        }
    }
}

/// The two deadlines, on the clock of the app's one timer (nanoseconds).
pub(crate) struct Deadlines([Option<u64>; 2]);

impl Deadlines {
    pub(crate) const fn new() -> Self {
        Self([None; 2])
    }

    /// `case` is due `seconds` after `now_ns`; this replaces what was armed for it. Zero
    /// seconds: nothing is awaited any more.
    pub(crate) fn arm(&mut self, case: Case, now_ns: u64, seconds: u32) {
        self.0[case.at()] = (seconds > 0)
            .then(|| now_ns.saturating_add(u64::from(seconds).saturating_mul(1_000_000_000)));
    }

    /// The earliest deadline armed, for the timer.
    pub(crate) fn next(&self) -> Option<u64> {
        self.0.iter().flatten().copied().min()
    }

    /// The cases due at `now_ns`, each handed out once.
    pub(crate) fn due(&mut self, now_ns: u64) -> impl Iterator<Item = Case> {
        let mut due = [None; 2];
        for case in [Case::WaitOver, Case::ShownExpired] {
            if self.0[case.at()].is_some_and(|at| now_ns >= at) {
                self.0[case.at()] = None;
                due[case.at()] = Some(case);
            }
        }
        due.into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const S: u64 = 1_000_000_000;

    fn due(deadlines: &mut Deadlines, now: u64) -> Vec<Case> {
        deadlines.due(now).collect()
    }

    #[test]
    fn a_deadline_is_due_once_at_its_time() {
        let mut deadlines = Deadlines::new();
        assert_eq!(deadlines.next(), None, "nothing armed: no timer");
        deadlines.arm(Case::WaitOver, 10 * S, 30);
        assert_eq!(deadlines.next(), Some(40 * S));
        assert!(due(&mut deadlines, 40 * S - 1).is_empty());
        assert_eq!(due(&mut deadlines, 40 * S), [Case::WaitOver]);
        assert!(due(&mut deadlines, 90 * S).is_empty(), "handed out once");
        assert_eq!(deadlines.next(), None);
    }

    #[test]
    fn the_newer_arm_replaces_the_older() {
        let mut deadlines = Deadlines::new();
        deadlines.arm(Case::WaitOver, 0, 30);
        deadlines.arm(Case::WaitOver, 5 * S, 120);
        assert_eq!(deadlines.next(), Some(125 * S));
        assert!(due(&mut deadlines, 31 * S).is_empty(), "the older one is gone");
        deadlines.arm(Case::WaitOver, 6 * S, 0);
        assert_eq!(deadlines.next(), None, "an answer without a wait ends it");
    }

    #[test]
    fn the_two_cases_keep_their_own_deadline() {
        let mut deadlines = Deadlines::new();
        deadlines.arm(Case::WaitOver, 0, 60);
        deadlines.arm(Case::ShownExpired, 0, SHOWN_SECONDS);
        assert_eq!(deadlines.next(), Some(30 * S), "the timer takes the earlier");
        assert_eq!(due(&mut deadlines, 30 * S), [Case::ShownExpired]);
        assert_eq!(deadlines.next(), Some(60 * S));
        deadlines.arm(Case::ShownExpired, 59 * S, SHOWN_SECONDS);
        assert_eq!(due(&mut deadlines, 100 * S), [Case::WaitOver, Case::ShownExpired]);
        assert_eq!(Case::WaitOver.name(), "WaitOver");
        assert_eq!(Case::ShownExpired.name(), "ShownExpired");
    }

    #[test]
    fn a_wait_beyond_the_clock_does_not_wrap() {
        let mut deadlines = Deadlines::new();
        deadlines.arm(Case::WaitOver, u64::MAX - 5, u32::MAX);
        assert_eq!(deadlines.next(), Some(u64::MAX));
    }

    #[test]
    fn a_line_names_a_method_a_class_and_a_count() {
        assert_eq!(line("vault.reveal", None, None), "apphost: dsl svc vault.reveal ok");
        assert_eq!(line("vault.list", None, Some(3)), "apphost: dsl svc vault.list ok (n=3)");
        assert_eq!(
            line("session.login", Some(ERR_WRONG), None),
            "apphost: dsl svc session.login wrong"
        );
        let classes: Vec<&str> = (1..=8).map(|code| class(Some(code))).collect();
        assert_eq!(
            classes,
            ["wrong", "wait", "denied", "damaged", "unavailable", "denied", "denied", "denied"]
        );
        assert_eq!([ERR_NO_PASSWORD, ERR_DENIED, ERR_LENGTH], [3, 6, 7]);
    }
}
