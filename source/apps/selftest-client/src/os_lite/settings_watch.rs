// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0078/0077 settings-watch probes: subscribe with a freshly minted
//! push channel (`@mint-pair`), flip `input.keymap`, and require the pushed
//! `OP_EVENT` to arrive — proving the OP_WATCH spine end-to-end. Restores
//! the default afterwards (the second event is verified too).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder via `just test-os`.
//! RFC: docs/rfcs/RFC-0078-settings-region-keys-watch.md

use nexus_abi::settingsd as wire;
use nexus_ipc::route::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::timer::{NotifyTimer, Waitset};
use nexus_ipc::{Client, Wait as IpcWait};
use nexus_wire::settingsd::networks;

use super::ipc::routing::route_with_retry;

fn mint_pair() -> Option<(u32, u32)> {
    match route::route_with_nonce(b"@mint-pair", NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

pub(crate) fn set_key(client: &nexus_ipc::KernelClient, key: &str, value: &str) -> Result<(), ()> {
    let mut req = [0u8; 300];
    let n = wire::encode_set_req(key, value, &mut req).ok_or(())?;
    client.send(&req[..n], IpcWait::Blocking).map_err(|_| ())?;
    let rsp = client.recv(IpcWait::Blocking).map_err(|_| ())?;
    let (status, _v) = wire::decode_response(wire::OP_SET, &rsp).ok_or(())?;
    if status == wire::STATUS_OK {
        Ok(())
    } else {
        Err(())
    }
}

/// A write of the interface's switch from a process without `net.configure` is refused by name
/// (RFC-0078 amendment 2026-12-17: settingsd asks policyd about the kernel's sender id), and so is
/// every op on the known WiFi networks, reading them included (RFC-0136). The value sent is the
/// key's default and the network is made up, so a gate that failed open would switch nothing off.
pub(crate) fn net_config_denied_probe() -> Result<(), ()> {
    let client = route_with_retry("settingsd").map_err(|_| ())?;
    let mut req = [0u8; 300];
    let n = wire::encode_set_req("net.ethernet", "on", &mut req).ok_or(())?;
    client.send(&req[..n], IpcWait::Blocking).map_err(|_| ())?;
    let rsp = client.recv(IpcWait::Blocking).map_err(|_| ())?;
    let Some((wire::STATUS_DENIED, _)) = wire::decode_response(wire::OP_SET, &rsp) else {
        return Err(());
    };
    let which = networks::Which { security: 2, name: b"made-up" };
    for request in [
        networks::Request::Save(which, b"made-up phrase"),
        networks::Request::Join(which),
        networks::Request::Auto(which, false),
        networks::Request::Forget(which),
        networks::Request::ForgetItem(u32::MAX),
        networks::Request::List,
    ] {
        let n = request.encode(&mut req).ok_or(())?;
        client.send(&req[..n], IpcWait::Blocking).map_err(|_| ())?;
        let rsp = client.recv(IpcWait::Blocking).map_err(|_| ())?;
        let status = match request {
            networks::Request::List => networks::decode_list(&rsp, |_| {}),
            _ => networks::decode_rsp(request.op(), &rsp).map(|(status, _)| status),
        };
        if status != Some(wire::STATUS_DENIED) {
            return Err(());
        }
    }
    Ok(())
}

/// The harness's timer on its declared notify pair (TASK-0054C P2-b): the FAIL witness for
/// an event that must arrive, and the settle before a verdict. Never a receive deadline. The
/// ONE bind site of the harness's probes (the net probes borrow it, `net::Net`).
pub(crate) fn probe_timer() -> Result<NotifyTimer, ()> {
    NotifyTimer::bind(nexus_service_topology::slots::selftest_client::TIMER).map_err(|_| ())
}

fn recv_event(recv_slot: u32, want_key: &str, want_value: &str) -> Result<(), ()> {
    // The event, or the timer (800 ms): a waitset over both — never a yield spin (that
    // disturbs the kernel tick-budget proof running in the same window).
    let mut timer = probe_timer()?;
    let ws = Waitset::over(&[recv_slot, timer.recv_slot()]).map_err(|_| ())?;
    timer.arm_in(800_000_000);
    let mut buf = [0u8; 600];
    let result = loop {
        match ws.wait() {
            Ok(0) => {
                let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
                let mut sid: u64 = 0;
                match nexus_abi::ipc_recv_v2(
                    recv_slot,
                    &mut hdr,
                    &mut buf,
                    &mut sid,
                    nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_NONBLOCK,
                    0,
                ) {
                    Ok(len) => {
                        let len = (len as usize).min(buf.len());
                        let Some((_flags, key, value)) = wire::decode_event(&buf[..len]) else {
                            break Err(());
                        };
                        if key == want_key && value == want_value {
                            break Ok(());
                        }
                        // A different key under the prefix — keep draining.
                    }
                    Err(nexus_abi::IpcError::QueueEmpty) => {}
                    Err(_) => break Err(()),
                }
            }
            Ok(_) => {
                // The timer member: a fire (the bound), or the kernel's EOF latch (spurious).
                if timer.drain() {
                    break Err(());
                }
            }
            Err(_) => break Err(()),
        }
    };
    timer.close();
    ws.close();
    result
}

fn fail(prefix: &str, code: u32) -> Result<(), ()> {
    let mut msg = [0u8; 48];
    let text = prefix.as_bytes();
    msg[..text.len()].copy_from_slice(text);
    let hex = b"0123456789abcdef";
    msg[text.len()] = hex[((code >> 4) & 0xF) as usize];
    msg[text.len() + 1] = hex[(code & 0xF) as usize];
    if let Ok(m) = core::str::from_utf8(&msg[..text.len() + 2]) {
        let _ = nexus_abi::debug_println(m);
    }
    Err(())
}

// Rule 3 (ADR-0027): marker literals live in the manifest-generated SSOT only.
// These two step-prefixes are declared in `proof-manifest/markers/bringup.toml`;
// reference the generated constants instead of re-spelling the strings here.
const WATCH_STEP: &str = crate::markers::M_SELFTEST_SETTINGS_WATCH_STEP_0X;
const I18N_STEP: &str = crate::markers::M_SELFTEST_I18N_SWITCH_STEP_0X;

/// Settle: concurrent services receive the same OP_EVENTs and print their
/// own UART lines — give those time to complete before the verdict marker
/// (interleaved lines hard-fail evidence assembly). A deadline-blocked recv
/// on the now-idle event channel sleeps without yield-spinning (which would
/// disturb the kernel tick-budget proof).
fn settle(_ev_recv: u32) {
    // 150 ms on the kernel timer: one frame, no deadline on any receive.
    if let Ok(mut timer) = probe_timer() {
        timer.arm_in(150_000_000);
        let _ = timer.wait_fired();
        timer.close();
    }
}

pub(crate) fn settings_watch_probe() -> Result<(), ()> {
    let Ok(client) = route_with_retry("settingsd") else {
        return fail(WATCH_STEP, 0x01);
    };
    let Some((ev_send, ev_recv)) = mint_pair() else {
        return fail(WATCH_STEP, 0x02);
    };
    // Subscribe: OP_WATCH with the cap-moved push SEND half.
    let mut req = [0u8; 72];
    let Some(n) = wire::encode_watch_req("input.", &mut req) else {
        return fail(WATCH_STEP, 0x03);
    };
    // The moved cap is the minted PUSH channel settingsd writes events to — data, not a reply
    // inbox (TASK-0054C P2-d). Best-effort, as the registration always was.
    let (send_slot, _) = client.slots();
    if nexus_ipc::exchange::send_with_cap_nonblocking(send_slot, &req[..n], ev_send).is_err() {
        return fail(WATCH_STEP, 0x04);
    }
    // Flip the keymap and require the pushed event; then restore the default
    // (and require that push too — end state = shipped default).
    if set_key(&client, "input.keymap", "us").is_err() {
        return fail(WATCH_STEP, 0x05);
    }
    if recv_event(ev_recv, "input.keymap", "us").is_err() {
        return fail(WATCH_STEP, 0x06);
    }
    if set_key(&client, "input.keymap", "de").is_err() {
        return fail(WATCH_STEP, 0x07);
    }
    if recv_event(ev_recv, "input.keymap", "de").is_err() {
        return fail(WATCH_STEP, 0x08);
    }
    settle(ev_recv);
    Ok(())
}

/// RFC-0077: flip `ui.locale` and require both pushed `OP_EVENT`s — proving
/// the settings leg of the runtime language switch (windowd subscribes the
/// same key and relays `OP_SURFACE_REGION`; the app re-render is proven by
/// `apphost: locale <tag> applied` in visible boots). End state = the
/// shipped default (`de-DE`).
pub(crate) fn i18n_switch_probe() -> Result<(), ()> {
    let Ok(client) = route_with_retry("settingsd") else {
        return fail(I18N_STEP, 0x01);
    };
    let Some((ev_send, ev_recv)) = mint_pair() else {
        return fail(I18N_STEP, 0x02);
    };
    let mut req = [0u8; 72];
    let Some(n) = wire::encode_watch_req("ui.locale", &mut req) else {
        return fail(I18N_STEP, 0x03);
    };
    // The moved cap is the minted PUSH channel settingsd writes events to — data, not a reply
    // inbox (TASK-0054C P2-d). Best-effort, as the registration always was.
    let (send_slot, _) = client.slots();
    if nexus_ipc::exchange::send_with_cap_nonblocking(send_slot, &req[..n], ev_send).is_err() {
        return fail(I18N_STEP, 0x04);
    }
    if set_key(&client, "ui.locale", "en-US").is_err() {
        return fail(I18N_STEP, 0x05);
    }
    if recv_event(ev_recv, "ui.locale", "en-US").is_err() {
        return fail(I18N_STEP, 0x06);
    }
    if set_key(&client, "ui.locale", "de-DE").is_err() {
        return fail(I18N_STEP, 0x07);
    }
    if recv_event(ev_recv, "ui.locale", "de-DE").is_err() {
        return fail(I18N_STEP, 0x08);
    }
    settle(ev_recv);
    Ok(())
}

/// RFC-0076: tz-lite conversion proof in the OS build — a fixed epoch must
/// convert correctly for two zones (Berlin CEST +2, Tokyo +9).
pub(crate) fn clock_tz_probe() -> Result<(), ()> {
    const T_2026_07_21_1200Z: u64 = 1_784_635_200 * 1_000_000_000;
    let berlin = tz_lite::zone("Europe/Berlin").ok_or(())?;
    let tokyo = tz_lite::zone("Asia/Tokyo").ok_or(())?;
    let b = tz_lite::to_civil(T_2026_07_21_1200Z, berlin);
    let t = tz_lite::to_civil(T_2026_07_21_1200Z, tokyo);
    if (b.hour, b.minute, b.day) == (14, 0, 21) && (t.hour, t.day) == (21, 21) {
        Ok(())
    } else {
        Err(())
    }
}
