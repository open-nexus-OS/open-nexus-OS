// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0086 sender-identity gates for window verbs — pure decisions,
//! host-tested (`compositor/` is OS-glue). Identity = `sender_service_id`
//! from the kernel IPC recv, NEVER a payload byte; sid 0 (an unnamed spawn,
//! or a slot whose owner was never captured) is ALWAYS refused — deny by
//! default, presentation stays fail-closed.
//!
//! Two gates, one shape:
//!   * `own_window_gate` — an app's `CONTROL_WIN_*` may act on its OWN
//!     window only; `own_window` resolves the window the verb NAMES among
//!     the windows the sender owns. The name selects, it never authorizes:
//!     two processes of one app carry one kernel identity (execd names both
//!     `app:<bundle>`), so the sender alone cannot say which of its windows
//!     is meant — resolved from the sender alone, the second instance's
//!     dialog made the FIRST window modal and its own refused every press
//!     (board, 2026-12-07). The id is the surface's full `u32` (board cycle
//!     58: a 4-bit id in the value byte broke every control once surface
//!     ids passed 15).
//!   * `taskbar_gate` — `OP_SURFACE_TASKBAR` verbs are accepted from the
//!     DESKTOP-surface owner (the shell) only.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: reject-table tests below (`test_reject_*`).

/// Verdict of an identity gate. `Allow` is the only actionable outcome; the
/// reject variants exist so call sites can emit DISTINCT markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    /// The sender (or the gated owner slot) carries no identity (sid 0).
    RejectSidZero,
    /// Real identities that do not match — a foreign caller.
    RejectForeign,
}

/// May `sender_sid` act on a window owned by `owner_sid`?
#[must_use]
pub fn own_window_gate(owner_sid: u64, sender_sid: u64) -> GateVerdict {
    if sender_sid == 0 || owner_sid == 0 {
        GateVerdict::RejectSidZero
    } else if sender_sid != owner_sid {
        GateVerdict::RejectForeign
    } else {
        GateVerdict::Allow
    }
}

/// The app window a `CONTROL_WIN_*` verb acts on: `slots[i]` is slot `i`'s `(surface id, captured
/// owner)` while it holds a surface (`None` otherwise). The window is the one the verb names
/// (`surface_id`) AND `sender_sid` owns — a named window of another owner, a name no slot holds
/// and surface 0 resolve nothing.
#[must_use]
pub fn own_window(
    slots: impl IntoIterator<Item = Option<(u32, u64)>>,
    sender_sid: u64,
    surface_id: u32,
) -> Option<usize> {
    if surface_id == 0 {
        return None;
    }
    slots.into_iter().position(|slot| {
        slot.is_some_and(|(id, owner)| {
            id == surface_id && own_window_gate(owner, sender_sid) == GateVerdict::Allow
        })
    })
}

/// May `sender_sid` send taskbar verbs, given the captured desktop owner?
/// Same law: both identities must be real AND equal.
#[must_use]
pub fn taskbar_gate(desktop_owner_sid: u64, sender_sid: u64) -> GateVerdict {
    own_window_gate(desktop_owner_sid, sender_sid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL: u64 = 0xA11C_E555;
    const APP_A: u64 = 0xB0B0_0001;
    const APP_B: u64 = 0xB0B0_0002;

    #[test]
    fn own_window_allows_the_owner() {
        assert_eq!(own_window_gate(APP_A, APP_A), GateVerdict::Allow);
    }

    #[test]
    fn test_reject_win_control_foreign_surface() {
        // App B naming app A's surface id in the value byte: the sid gate
        // refuses regardless of what the payload claims.
        assert_eq!(own_window_gate(APP_A, APP_B), GateVerdict::RejectForeign);
    }

    #[test]
    fn test_reject_win_control_sid_zero() {
        // Unnamed sender (pre-identity spawn) — refused.
        assert_eq!(own_window_gate(APP_A, 0), GateVerdict::RejectSidZero);
        // Owner never captured — refused even for a named sender: a slot
        // without identity must not be actionable by anyone.
        assert_eq!(own_window_gate(0, APP_A), GateVerdict::RejectSidZero);
        assert_eq!(own_window_gate(0, 0), GateVerdict::RejectSidZero);
    }

    #[test]
    fn test_reject_taskbar_verb_from_non_desktop_owner() {
        // An ordinary app-host forging ACTIVATE: refused.
        assert_eq!(taskbar_gate(SHELL, APP_A), GateVerdict::RejectForeign);
    }

    #[test]
    fn test_reject_taskbar_verb_sid_zero() {
        assert_eq!(taskbar_gate(SHELL, 0), GateVerdict::RejectSidZero);
        // No desktop surface ever bound (owner 0): everything refused.
        assert_eq!(taskbar_gate(0, SHELL), GateVerdict::RejectSidZero);
    }

    #[test]
    fn taskbar_allows_the_desktop_owner() {
        assert_eq!(taskbar_gate(SHELL, SHELL), GateVerdict::Allow);
    }

    /// A control acts on the window it names among the sender's own, whatever the id's size.
    #[test]
    fn a_control_resolves_the_window_it_names_among_the_senders_own() {
        let slots = [Some((3877, 0x51)), None, Some((70_000, 0x77))];
        assert_eq!(own_window(slots, 0x77, 70_000), Some(2));
        assert_eq!(own_window(slots, 0x51, 3877), Some(0));
    }

    /// Two processes of one app: one kernel identity, two windows — each verb reaches the
    /// window its process named, never the first window of the identity.
    #[test]
    fn two_instances_of_one_app_each_reach_their_own_window() {
        let slots = [Some((3877, APP_A)), Some((3878, APP_A))];
        assert_eq!(own_window(slots, APP_A, 3878), Some(1), "the second instance's dialog");
        assert_eq!(own_window(slots, APP_A, 3877), Some(0));
    }

    #[test]
    fn test_reject_a_control_naming_another_owners_window() {
        let slots = [Some((3877, APP_A)), Some((3878, APP_B))];
        assert_eq!(own_window(slots, APP_B, 3877), None, "app B names app A's window");
        assert_eq!(own_window(slots, 0x99, 3878), None, "a sender owning no window");
    }

    #[test]
    fn test_reject_a_control_naming_no_window_or_from_no_identity() {
        let slots = [Some((3877, APP_A)), None, Some((9, 0))];
        assert_eq!(own_window(slots, APP_A, 0), None, "surface 0 names nothing");
        assert_eq!(own_window(slots, APP_A, 4000), None, "a name no slot holds");
        assert_eq!(own_window(slots, 0, 3877), None, "sid 0");
        assert_eq!(own_window(slots, 0, 9), None, "an uncaptured owner owns nothing");
    }
}
