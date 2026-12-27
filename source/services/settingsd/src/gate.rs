// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The write gate of a registered key (RFC-0078 amendment 2026-12-17, TASK-0139): a
//! key that names a write capability (`net.ethernet` → `net.configure`) is set only by a
//! sender policyd allows it for. The DECISION is here, pure and host-tested; the service loop
//! supplies the kernel's sender id and the ask (`policy_os.rs`). Deny by default: a sender the
//! kernel did not attribute never even asks, and anything but Allow — a deny, or a policyd
//! that cannot be asked — refuses. A key without a capability takes the path it always took.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (`test_reject_*`)

/// What policyd said about `(sender, capability)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyAnswer {
    Allow,
    Deny,
    /// policyd could not be asked or did not answer the question.
    Unreachable,
}

/// Why a write was refused — said in the service's line, so a refusal names its cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The kernel attributed no sender: nobody was asked.
    Unattributed,
    /// policyd does not allow the capability for the sender.
    Deny,
    /// policyd could not be asked (fail closed).
    Unreachable,
}

impl Refusal {
    /// The word the line carries (`policy=<word>`).
    pub fn word(self) -> &'static str {
        match self {
            Self::Unattributed => "unattributed",
            Self::Deny => "deny",
            Self::Unreachable => "unreachable",
        }
    }
}

/// Whether `sender` (the kernel's `sender_service_id`) may set a key whose write capability is
/// `cap`. `ask` is called at most once, and only for a key that names a capability and a
/// sender the kernel attributed.
pub fn may_set(
    cap: Option<&str>,
    sender: u64,
    ask: impl FnOnce(u64, &str) -> PolicyAnswer,
) -> Result<(), Refusal> {
    let Some(cap) = cap else { return Ok(()) };
    if sender == 0 {
        return Err(Refusal::Unattributed);
    }
    match ask(sender, cap) {
        PolicyAnswer::Allow => Ok(()),
        PolicyAnswer::Deny => Err(Refusal::Deny),
        PolicyAnswer::Unreachable => Err(Refusal::Unreachable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::SettingsRegistry;

    const APP: u64 = 0x5e77_1465;

    fn net_cap() -> Option<&'static str> {
        SettingsRegistry::write_cap("net.ethernet")
    }

    #[test]
    fn every_network_key_names_its_capability_and_no_other_key_does() {
        assert_eq!(net_cap(), Some("net.configure"));
        for key in SettingsRegistry::keys() {
            let cap = key.starts_with("net.").then_some("net.configure");
            assert_eq!(SettingsRegistry::write_cap(key), cap, "{key}");
        }
        assert_eq!(SettingsRegistry::write_cap("no.such.key"), None);
    }

    #[test]
    fn a_holder_of_the_capability_sets_the_key_and_is_asked_about_exactly_that() {
        let mut asked = None;
        let ok = may_set(net_cap(), APP, |sender, cap| {
            asked = Some((sender, alloc::string::String::from(cap)));
            PolicyAnswer::Allow
        });
        assert_eq!(ok, Ok(()));
        assert_eq!(asked, Some((APP, alloc::string::String::from("net.configure"))));
    }

    #[test]
    fn test_reject_unprivileged_net_config() {
        let mut registry = SettingsRegistry::new();
        let allowed = may_set(net_cap(), APP, |_, _| PolicyAnswer::Deny);
        assert_eq!(allowed, Err(Refusal::Deny), "no net.configure, no switch");
        // The service sets only after the gate: the value is the default it was.
        if allowed.is_ok() {
            let _ = registry.set("net.ethernet", "off");
        }
        assert_eq!(registry.get("net.ethernet"), Some("on"));
    }

    #[test]
    fn test_reject_unattributed_sender_is_never_asked_about() {
        let mut asked = false;
        let ok = may_set(net_cap(), 0, |_, _| {
            asked = true;
            PolicyAnswer::Allow
        });
        assert_eq!(ok, Err(Refusal::Unattributed));
        assert!(!asked, "identity is the kernel's sender id; without one nothing asks");
    }

    #[test]
    fn test_reject_a_policy_that_cannot_be_asked_denies() {
        let refused = may_set(net_cap(), APP, |_, _| PolicyAnswer::Unreachable);
        assert_eq!(refused, Err(Refusal::Unreachable));
        assert_eq!(refused.map_err(Refusal::word), Err("unreachable"), "the line names the cause");
    }

    #[test]
    fn a_key_without_a_capability_asks_nobody() {
        let mut asked = false;
        let ok = may_set(SettingsRegistry::write_cap("ui.theme.mode"), 0, |_, _| {
            asked = true;
            PolicyAnswer::Deny
        });
        assert!(ok.is_ok() && !asked, "ungated keys take the path they always took");
    }
}
