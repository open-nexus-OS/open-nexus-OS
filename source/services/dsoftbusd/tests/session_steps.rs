// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Unit tests for dsoftbusd session orchestration steps and FSM interaction.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 5 tests
//!
//! TEST_SCOPE:
//!   - Reconnect path (session close + epoch bump)
//!   - Identity binding mismatch rejection
//!   - Absent identity binding (non-fatal)
//!   - Discovery step event rules (who announces on which event, when the initiator dials)
//!   - FSM phase setter coverage
//!
//! TEST_SCENARIOS:
//!   - test_reconnect_path_closes_old_session_and_advances_retry_state(): Handshake failure triggers reconnect with SID close and epoch advance
//!   - test_reject_identity_binding_mismatch(): Mismatched Noise static keys are rejected
//!   - test_identity_binding_absent_mapping_is_nonfatal(): Missing discovery mapping passes through
//!   - test_discovery_step_event_rules(): announce/dial triggers are events, never a clock tick
//!   - test_fsm_phase_setters_are_exercised(): SessionFsm phase transitions work end-to-end
//!
//! DEPENDENCIES:
//!   - ../src/os/session/fsm.rs (via #[path])
//!   - ../src/os/session/steps.rs (via #[path])
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md
#[path = "../src/os/session/fsm.rs"]
mod fsm;
#[path = "../src/os/session/steps.rs"]
mod steps;

#[test]
fn test_reconnect_path_closes_old_session_and_advances_retry_state() {
    let mut f: fsm::SessionFsm<u32> = fsm::SessionFsm::new();
    f.set_connected(99);
    assert_eq!(f.epoch_raw(), 1);

    let action = steps::on_handshake_failure(&mut f);
    assert_eq!(action.close_sid, Some(99));
    assert!(action.retry);
    assert_eq!(f.sid(), None);
    assert_eq!(f.phase(), fsm::SessionPhase::Reconnect);
    assert_eq!(f.epoch_raw(), 2);
}

#[test]
fn test_reject_identity_binding_mismatch() {
    let expected = [0x11; 32];
    let discovered = Some([0x22; 32]);
    assert!(!steps::identity_binding_matches(discovered, expected));
}

#[test]
fn test_identity_binding_absent_mapping_is_nonfatal() {
    let expected = [0x11; 32];
    assert!(steps::identity_binding_matches(None, expected));
}

/// Event form of the former clock-cadence test (announce every 64 ms tick, poll every 32): a
/// node announces at a setup round's start; the responder answers its peer, the initiator asks
/// again after a failed dial; nobody answers an answer. Discovery is the socket's `READABLE`.
#[test]
fn test_discovery_step_event_rules() {
    use steps::AnnounceCause::{DialFailed, PeerAnnounced, SetupStart};
    for initiator in [true, false] {
        assert!(steps::should_send_announce(initiator, SetupStart));
    }
    assert!(steps::should_send_announce(false, PeerAnnounced));
    assert!(!steps::should_send_announce(true, PeerAnnounced), "the initiator never answers");
    assert!(steps::should_send_announce(true, DialFailed));
    assert!(!steps::should_send_announce(false, DialFailed), "the responder never dials");

    assert!(steps::should_dial(true, false, true, false));
    assert!(steps::should_dial(true, false, false, true));
    assert!(!steps::should_dial(true, false, false, false), "no trigger, no dial");
    assert!(!steps::should_dial(true, true, true, true), "one dial out at a time");
    assert!(!steps::should_dial(false, false, true, true), "the responder accepts");
}

#[test]
fn test_fsm_phase_setters_are_exercised() {
    let mut f: fsm::SessionFsm<u32> = fsm::SessionFsm::new();
    f.set_listening();
    f.set_dialing();
    f.set_accepting();
    f.set_connected(1);
    f.set_handshaking();
    f.set_ready();
    assert_eq!(f.phase(), fsm::SessionPhase::Ready);
}
