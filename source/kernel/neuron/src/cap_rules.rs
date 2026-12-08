// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The capability-transfer rules of RFC-0112 (amendment 2026-11-02) as pure predicates
//! — host-tested here, applied by `syscall::api::caps` (which, like `cap` and `ipc`, compiles for
//! the target only). A capability goes only into the caller's own process or one of its child
//! processes: the parent that wires a child (init → its services, execd → its apps); into a
//! stranger it would take an empty slot the stranger's parent was about to pin a route into —
//! a forged route. Never into a thread (ADR-0105): a process has one table. `MANAGE` travels only with the kinds whose `MANAGE` is
//! the holder's to hand on (`manage_travels`). A REPLACE_DEAD transfer re-pins a slot that is empty or
//! holds a capability to a DEAD endpoint (a restarted server's route into its clients'
//! declared slots), never a live capability or one of another kind.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; `KSELFTEST: cap transfer rules ok (` at boot (the syscalls)

/// The task a transfer names: its pid, its parent, and the process it is a task of (its own
/// pid unless it is a thread).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub pid: u32,
    pub parent: Option<u32>,
    pub process: u32,
}

/// Whether the process `caller` may transfer a capability into `target`: itself or one of its
/// child processes. Never a thread (ADR-0105): a thread is not a principal and has no table —
/// the one it reaches is its process's, where the capability already is when it is the
/// caller's own thread.
#[must_use]
pub fn transfer_target_allowed(caller: u32, target: Target) -> bool {
    target.process == target.pid && (target.pid == caller || target.parent == Some(caller))
}

/// What kind of capability a transfer carries, as far as its `MANAGE` right is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    /// The authority to make endpoints (bootstrap → init only, checked separately).
    EndpointFactory,
    /// A fence: `MANAGE` is all it has, and signalling or awaiting it harms nobody.
    Fence,
    /// A time right (RFC-0120): `MANAGE` is the holding itself — a parent hands a child the
    /// right it derived for it, and the child can take from it only what it holds.
    TimeRight,
    /// Everything else — an endpoint above all, whose `MANAGE` closes it for every holder.
    Other,
}

/// Whether a transfer may carry `MANAGE` (RFC-0005 phase 2: never for an endpoint).
#[must_use]
pub fn manage_travels(kind: Carries) -> bool {
    !matches!(kind, Carries::Other)
}

/// What a REPLACE_DEAD transfer finds in its target slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotHolds {
    Empty,
    /// A capability to an endpoint, alive or dead.
    Endpoint {
        alive: bool,
    },
    /// A capability of any other kind.
    Other,
}

/// What a REPLACE_DEAD transfer does with that slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceVerdict {
    /// The slot is empty: an ordinary pin.
    Pin,
    /// The dead capability is dropped and replaced.
    ReplaceDead,
    /// Refused (`EPERM`): a live capability is never overwritten.
    Refuse,
}

/// REPLACE_DEAD's rule.
#[must_use]
pub fn replace_dead_verdict(slot: SlotHolds) -> ReplaceVerdict {
    match slot {
        SlotHolds::Empty => ReplaceVerdict::Pin,
        SlotHolds::Endpoint { alive: false } => ReplaceVerdict::ReplaceDead,
        SlotHolds::Endpoint { alive: true } | SlotHolds::Other => ReplaceVerdict::Refuse,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process: its own leader.
    fn process(pid: u32, parent: Option<u32>) -> Target {
        Target { pid, parent, process: pid }
    }

    #[test]
    fn a_transfer_goes_into_the_caller_or_its_child() {
        assert!(transfer_target_allowed(1, process(1, Some(0))), "itself");
        assert!(transfer_target_allowed(1, process(7, Some(1))), "its child");
        assert!(transfer_target_allowed(0, process(1, Some(0))), "the bootstrap task into init");
    }

    /// RFC-0112 (amendment 2026-11-02, point 1): no capability into a stranger — a sibling, a
    /// grandchild, the parent, a task without a parent.
    #[test]
    fn test_reject_cap_transfer_into_a_stranger() {
        assert!(!transfer_target_allowed(7, process(8, Some(1))), "a sibling");
        assert!(!transfer_target_allowed(1, process(9, Some(7))), "a grandchild");
        assert!(!transfer_target_allowed(7, process(1, Some(0))), "the parent");
        assert!(!transfer_target_allowed(7, process(0, None)), "the bootstrap task");
    }

    /// ADR-0105: a thread is not a principal — nothing is handed to one, not by its own
    /// process (whose child it is) and not by the parent of its process.
    #[test]
    fn test_reject_cap_transfer_into_a_thread() {
        let own = Target { pid: 9, parent: Some(7), process: 7 };
        assert!(!transfer_target_allowed(7, own), "a thread of the caller's own process");
        let childs = Target { pid: 12, parent: Some(8), process: 8 };
        assert!(!transfer_target_allowed(1, childs), "a thread of a child process");
        assert!(!transfer_target_allowed(8, childs));
    }

    /// `MANAGE` travels with the kinds whose `MANAGE` is theirs to hand on, never with an
    /// endpoint's (it would let a client close its server's endpoint).
    #[test]
    fn test_reject_manage_of_an_endpoint_in_a_transfer() {
        assert!(!manage_travels(Carries::Other));
        assert!(manage_travels(Carries::EndpointFactory));
        assert!(manage_travels(Carries::Fence));
        assert!(manage_travels(Carries::TimeRight), "a time right is handed down as a capability");
    }

    #[test]
    fn replace_dead_pins_an_empty_slot_and_replaces_a_dead_endpoint() {
        assert_eq!(replace_dead_verdict(SlotHolds::Empty), ReplaceVerdict::Pin);
        assert_eq!(
            replace_dead_verdict(SlotHolds::Endpoint { alive: false }),
            ReplaceVerdict::ReplaceDead
        );
    }

    /// A live capability is never overwritten (point 3).
    #[test]
    fn test_reject_replace_dead_over_live_cap() {
        assert_eq!(
            replace_dead_verdict(SlotHolds::Endpoint { alive: true }),
            ReplaceVerdict::Refuse
        );
    }

    #[test]
    fn test_reject_replace_dead_over_a_capability_of_another_kind() {
        assert_eq!(replace_dead_verdict(SlotHolds::Other), ReplaceVerdict::Refuse);
    }
}
