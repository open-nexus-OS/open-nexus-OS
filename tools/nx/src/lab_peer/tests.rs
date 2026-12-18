// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` on the host: two real nodes of one process over loopback UDP sockets
//! (each announces to the other's discovery socket — no group, ephemeral ports), once per dial
//! direction. One node runs the full desk plan; the other stands in for a device: it sends the
//! bulk to the desk's sink and serves its own — and, being a lab node, serves nothing else, so
//! the desk's resolve and its refused-right stream come back `unknown_service` (what a real
//! device answers there — status 0 and `acl` — is the board cycle's proof, not this file's).
//! OWNERS: @tools-team
//! TEST_COVERAGE: this file
//!
//! TEST_SCENARIOS:
//!   - the_ladder_runs_when_the_desk_dials()
//!   - the_ladder_runs_when_the_device_dials()
//!   - test_reject_stranger_msg1_gets_no_answer()
//!   - test_reject_announce_from_unpinned_id()
//!   - test_reject_pin_with_two_announcers()
//!   - test_reject_run_without_pin()
//!   - test_reject_run_on_loopback_without_test_flag()
//!   - test_reject_init_with_a_public_range()
//!   - the_lab_key_sorts_below_the_pin()
//!   - init_writes_a_private_key_and_the_lab_row()

use std::net::Ipv4Addr;
use std::sync::OnceLock;
use std::time::Duration;

use dsoftbus_core::discovery::{DeviceId, Discovery};
use nexus_noise_xk::StaticKeypair;

use super::io::{Cidr, Io};
use super::node::{Node, Seeds};
use super::summary::{Plan, Summary, BULK_BYTES};
use super::*;

/// The stand-in for a device: the bulk up, its own sink, nothing else; it serves to the end.
const DEVICE: Plan = Plan {
    ask_diag: Some(BULK_BYTES),
    ask_resolve: false,
    ask_refused: false,
    expect_served: true,
    stranger: false,
    stay: true,
};

fn loopback() -> Cidr {
    Cidr::parse("127.0.0.0/8").expect("range")
}

fn seeds(n: u8) -> Seeds {
    Seeds {
        trace: 0x1122_3344_5566_7700 + u64::from(n),
        span: 0x0a0b_0c0d_0e0f_1000 + u64::from(n),
        stranger: [0x50 + n; 32],
        stranger_eph: [0x60 + n; 32],
        eph: [0x70 + n; 32],
    }
}

/// Two synthetic secrets whose ids are ordered so that the desk dials (or the device does).
fn secrets(desk_dials: bool) -> ([u8; 32], [u8; 32]) {
    let (a, b) = ([0x11; 32], [0x22; 32]);
    if (id_of(a) < id_of(b)) == desk_dials {
        (a, b)
    } else {
        (b, a)
    }
}

fn announce_of(secret: [u8; 32]) -> Vec<u8> {
    let keys = StaticKeypair::from_secret(secret);
    let id = DeviceId::from_static_key(&keys.public);
    Discovery::new(id, 0).announce_packet(34_567, &keys.public, &[]).expect("announce")
}

/// One run of both nodes: `(desk, device)`.
fn ladder(desk_dials: bool, device_window_s: u64) -> (Summary, Summary) {
    let (desk_secret, device_secret) = secrets(desk_dials);
    let (desk_io, device_io) = Io::loopback_pair();
    let desk = Node::new(
        desk_io,
        desk_secret,
        id_of(device_secret),
        loopback(),
        Plan::LADDER,
        seeds(1),
        |_| {},
    );
    let device = Node::new(
        device_io,
        device_secret,
        id_of(desk_secret),
        loopback(),
        DEVICE,
        seeds(2),
        |_| {},
    );
    let other = std::thread::spawn(move || device.run(Duration::from_secs(device_window_s)));
    let desk = desk.run(Duration::from_secs(30));
    (desk, other.join().expect("device node"))
}

fn desk_dials_run() -> &'static (Summary, Summary) {
    static RUN: OnceLock<(Summary, Summary)> = OnceLock::new();
    RUN.get_or_init(|| ladder(true, 10))
}

/// What both directions must show; the two rungs only a real device can answer are named.
fn assert_ladder(desk: &Summary, device: &Summary, desk_dials: bool) {
    assert!(desk.established >= 1 && device.established >= 1, "session: {desk:?} {device:?}");
    assert_eq!((desk.dialed, device.dialed), (desk_dials, !desk_dials));
    assert_eq!((desk.link.as_str(), desk.host_to_board.as_str()), ("loopback", "unicast"));
    assert!(desk.board_announces_heard >= 1 && device.board_announces_heard >= 1);
    // 256 KiB each way, verified by the receiving sink and confirmed to the sender.
    for s in [desk, device] {
        assert_eq!((s.served.diag_bytes, s.served.diag_ok), (BULK_BYTES, true), "{s:?}");
        assert_eq!((s.asked.diag_bytes, s.asked.diag_ok), (BULK_BYTES, true), "{s:?}");
    }
    // The lab node serves no samgr and no statefs: both streams are reset by name.
    assert_eq!(device.served.refused_streams, 2);
    assert_eq!(desk.asked.call_refused.as_deref(), Some("unknown_service"));
    assert_eq!(desk.asked.right_refused.as_deref(), Some("unknown_service"));
    assert_eq!(desk.asked.resolve_status, None);
    assert_eq!(desk.asked.trace, seeds(1).trace.to_string());
    assert_eq!(desk.verdict, "fail");
    let rungs: Vec<&str> = desk.missing.iter().map(|m| &m[..2]).collect();
    assert_eq!(rungs, ["R7", "R8"], "{:?}", desk.missing);
    assert_eq!(device.verdict, "ok", "{:?}", device.missing);
}

#[test]
fn the_ladder_runs_when_the_desk_dials() {
    let (desk, device) = desk_dials_run();
    assert_ladder(desk, device, true);
}

#[test]
fn the_ladder_runs_when_the_device_dials() {
    let (desk, device) = ladder(false, 10);
    assert_ladder(&desk, &device, false);
}

#[test]
fn test_reject_stranger_msg1_gets_no_answer() {
    let (desk, device) = desk_dials_run();
    let s = &desk.stranger;
    assert!(s.ran && s.announces_sent == 2, "{s:?}");
    assert_eq!((s.msg1_sent, s.answers), (1, 0), "{s:?}");
    assert!(s.id != desk.peer_id && s.id != device.peer_id);
    // The other end saw both: the unlisted announces and the one MSG1 from no admitted endpoint.
    assert_eq!(device.msg1_refused, 1);
    assert!(device.refused_unpinned >= 1);
    assert_eq!(desk.refused_unpinned, 0);
}

#[test]
fn test_reject_announce_from_unpinned_id() {
    let (desk_secret, device_secret) = secrets(true);
    let (desk_io, device_io) = Io::loopback_pair();
    let desk = Node::new(
        desk_io,
        desk_secret,
        id_of(device_secret),
        loopback(),
        Plan::LADDER,
        seeds(3),
        |_| {},
    );
    // The device pins somebody else: the desk's announces are refused, its MSG1 too.
    let device = Node::new(
        device_io,
        device_secret,
        id_of([0x33; 32]),
        loopback(),
        DEVICE,
        seeds(4),
        |_| {},
    );
    let other = std::thread::spawn(move || device.run(Duration::from_secs(3)));
    let desk = desk.run(Duration::from_secs(3));
    let device = other.join().expect("device node");
    assert!(device.refused_unpinned >= 1 && device.board_announces_heard == 0, "{device:?}");
    assert!(device.msg1_refused >= 1, "{device:?}");
    assert_eq!((desk.established, device.established), (0, 0));
    assert_eq!(desk.verdict, "fail");
    assert!(desk.missing.iter().any(|m| m.starts_with("R3")), "{:?}", desk.missing);
    assert_eq!(desk.host_to_board, "none");
}

#[test]
fn test_reject_pin_with_two_announcers() {
    let (a, b, own) = ([0x11; 32], [0x22; 32], [0x44; 32]);
    let from = [192, 168, 7, 20];
    let mut heard = Heard::new(Some(id_of(own)));
    assert!(heard.pin().is_err(), "nobody announced");
    // This lab's own announce and a datagram that is no announce are not devices.
    heard.on_datagram(1, [192, 168, 7, 2], &announce_of(own));
    heard.on_datagram(2, from, b"not an announce");
    assert!(heard.pin().is_err());
    heard.on_datagram(3, from, &announce_of(a));
    heard.on_datagram(4, from, &announce_of(a));
    assert!(heard.pin().is_ok_and(|id| id == id_of(a)));
    assert_eq!((heard.announces, heard.sources.len(), heard.ids.len()), (2, 1, 1));
    heard.on_datagram(5, [192, 168, 7, 21], &announce_of(b));
    assert!(heard.pin().is_err(), "two devices: no pin");
    assert_eq!((heard.sources.len(), heard.ids.len()), (2, 2));
}

#[test]
fn test_reject_run_without_pin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let refusal = |dir: &Path| run_inputs(dir).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(refusal(dir.path()).contains("no pinned device"));
    std::fs::write(dir.path().join(PIN_FILE), format!("{}\n", id_of([0x22; 32]).as_str()))
        .expect("pin");
    assert!(refusal(dir.path()).contains("no lab key"));
    assert!(init(dir.path(), "192.168.7.0/24").is_ok());
    assert!(run_inputs(dir.path()).is_ok());
    // A pin that is no id is no pin.
    std::fs::write(dir.path().join(PIN_FILE), "not-an-id\n").expect("pin");
    assert!(refusal(dir.path()).contains("no pinned device"));
}

#[test]
fn test_reject_run_on_loopback_without_test_flag() {
    let lan = Cidr::parse("192.168.7.0/24").expect("range");
    assert!(lan_guard(Ipv4Addr::LOCALHOST, loopback()).is_err());
    assert!(lan_guard(Ipv4Addr::LOCALHOST, lan).is_err());
    assert!(lan_guard(Ipv4Addr::new(192, 168, 8, 5), lan).is_err());
    assert!(lan_guard(Ipv4Addr::new(192, 168, 7, 5), lan).is_ok());
}

#[test]
fn test_reject_init_with_a_public_range() {
    let dir = tempfile::tempdir().expect("tempdir");
    for cidr in ["8.8.8.0/24", "0.0.0.0/0", "192.168.7.0"] {
        assert!(init(dir.path(), cidr).is_err(), "{cidr}");
    }
    assert!(!dir.path().join(KEY_FILE).exists() && !dir.path().join(ROW_FILE).exists());
    assert!(env(dir.path()).is_err());
}

#[test]
fn the_lab_key_sorts_below_the_pin() {
    let mut n = 0u8;
    let mut draw = || {
        n += 1;
        Ok([n; 32])
    };
    let pin = id_of([0x22; 32]);
    let key = lab_key(None, Some(&pin), &mut draw).expect("a key");
    assert!(id_of(key) < pin);
    // A stored key that fits is kept; one that does not is replaced.
    assert!(lab_key(Some(key), Some(&pin), &mut draw).is_ok_and(|k| k == key));
    let above = (1..=255u8).map(|b| [b; 32]).find(|s| id_of(*s) > pin).expect("a key above");
    assert!(lab_key(Some(above), Some(&pin), &mut draw).is_ok_and(|k| id_of(k) < pin));
    // Without a pin any key stands.
    assert!(lab_key(Some(above), None, &mut draw).is_ok_and(|k| k == above));
}

#[test]
fn init_writes_a_private_key_and_the_lab_row() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(init(dir.path(), "192.168.7.99/24").is_ok());
    let key = dir.path().join(KEY_FILE);
    assert_eq!(std::fs::metadata(&key).expect("key").permissions().mode() & 0o777, 0o600);
    let secret = read_key(dir.path()).expect("key parses");
    let row = std::fs::read_to_string(dir.path().join(ROW_FILE)).expect("row");
    assert!(row.contains(&format!("[remote.\"{}\"]", id_of(secret).as_str())));
    assert!(row.contains("allow = [\"bus.peer\", \"remote.bus.diag\", \"remote.samgr.resolve\"]"));
    assert!(row.contains("cidr = \"192.168.7.0/24\""));
    assert!(read_range(dir.path()).is_some_and(|r| r.to_string() == "192.168.7.0/24"));
    // A second init keeps the key; the printed assignments carry the row's path and the lab id.
    assert!(init(dir.path(), "192.168.7.0/24").is_ok());
    assert!(read_key(dir.path()) == Some(secret));
    let (_, line, _, _) = env(dir.path()).expect("env");
    assert!(line.starts_with("NEXUS_REMOTE_OVERLAY=/") && line.contains(ROW_FILE));
    assert!(line.ends_with(&format!("NEXUS_LAB_BUS_PEER={}", id_of(secret).as_str())));
}
