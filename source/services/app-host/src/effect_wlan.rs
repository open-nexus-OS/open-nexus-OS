// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `svc.wlan.*` (RFC-0136, TASK-0378): what a page asks of the machine's WiFi. The user's
//! wishes — keep a network with its passphrase, want it, join it by itself, forget it — are
//! settingsd's ops, which asks policyd for this app's `net.configure`; a look around is the
//! driver's. The page names a network by the id of its row (`wlan_record`), never by its text.
//! What came of a wish is not answered here: it is the radio's record (`WlanEvent::RadioChanged`).
//!
//! No line carries a name, an id or a passphrase.
//! OWNERS: @ui @runtime
//! STATUS: Experimental (TASK-0378)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the ids on the host (`wlan_record.rs`); QEMU `apphost: dsl svc wlan ok`,
//!   `SELFTEST: wlan sim join ok`

use core::sync::atomic::{AtomicU32, Ordering};

use nexus_abi::settingsd::networks as wire;
use nexus_dsl_runtime::Value;
use nexus_ipc::exchange;
use nexus_service_topology::slots::app_child::RADIO;
use nexus_wlan::app;

use crate::effect_args::{bool_of, str_of};
use crate::effect_host::{
    AppEffectHost, ERR_SVC_DENIED, ERR_SVC_SHAPE, ERR_SVC_UNAVAILABLE, ERR_SVC_UNKNOWN,
};
use crate::proof_line::raw_marker;
use crate::wlan_record::which;

/// No passphrase has this length or one of its characters.
const ERR_PASSPHRASE: u32 = 5;
/// As many networks are known as may be.
const ERR_FULL: u32 = 6;
/// The vault or the store did not answer: nothing changed.
const ERR_STORE: u32 = 7;
/// A kind of security this version does not join.
const ERR_SECURITY: u32 = 8;

/// The request endpoint of the radio's driver, 0 = none: `probe/net/wlan.rs` holds the capability
/// and says here which it is. One UI thread reads and writes it.
static DRIVER: AtomicU32 = AtomicU32::new(0);

/// The driver this app holds now.
pub(crate) fn note_driver(driver: Option<u32>) {
    DRIVER.store(driver.unwrap_or(0), Ordering::Relaxed);
}

/// Sends `request` to the driver with a SEND half of the radio pair to answer on. It never waits:
/// the driver faces the air and may not hold up a frame.
pub(crate) fn ask_driver(driver: u32, request: app::Request) -> bool {
    let Ok(half) = nexus_abi::cap_clone(RADIO.send) else { return false };
    let sent = exchange::send_with_cap_nonblocking(driver, &request.encode(), half).is_ok();
    if !sent {
        let _ = nexus_abi::cap_close(half);
    }
    sent
}

impl AppEffectHost {
    /// `svc.wlan.<method>`.
    pub(crate) fn wlan(&mut self, method: &str, args: &[Value]) -> Result<Value, u32> {
        if method == "scan" {
            let driver = DRIVER.load(Ordering::Relaxed);
            let asked = driver != 0 && ask_driver(driver, app::Request::Scan);
            return if asked { Ok(Value::Bool(true)) } else { Err(ERR_SVC_UNAVAILABLE) };
        }
        let id = args.first().and_then(str_of).ok_or(ERR_SVC_SHAPE)?;
        let (security, name) = which(id).ok_or(ERR_SVC_SHAPE)?;
        let which = wire::Which { security, name: &name };
        let request = match method {
            "save" => {
                let passphrase = args.get(1).and_then(str_of).ok_or(ERR_SVC_SHAPE)?;
                if passphrase.len() > wire::PASSPHRASE_MAX {
                    return Err(ERR_PASSPHRASE);
                }
                wire::Request::Save(which, passphrase.as_bytes())
            }
            "join" => wire::Request::Join(which),
            "auto" => {
                let auto = args.get(1).and_then(bool_of).ok_or(ERR_SVC_SHAPE)?;
                wire::Request::Auto(which, auto)
            }
            "forget" => wire::Request::Forget(which),
            _ => return Err(ERR_SVC_UNKNOWN),
        };
        self.wlan_wish(&request)
    }

    /// One wish to settingsd: `Bool` = it is kept (false: known until the next start only).
    fn wlan_wish(&self, wish: &wire::Request<'_>) -> Result<Value, u32> {
        let slot = Self::svc_send_slot("settings").ok_or(ERR_SVC_UNKNOWN)?;
        let mut request = [0u8; wire::REQ_MAX_LEN];
        let len = wish.encode(&mut request).ok_or(ERR_SVC_SHAPE)?;
        let mut answer = [0u8; wire::RSP_LEN];
        let answered = self.call_reply(slot, request.get(..len).unwrap_or(&[]), &mut answer)?;
        let Some(len) = answered else {
            raw_marker("apphost: dsl svc wlan FAIL (settingsd unreachable)");
            return Err(ERR_SVC_UNAVAILABLE);
        };
        let (status, kept) =
            wire::decode_rsp(wish.op(), answer.get(..len).unwrap_or(&[])).ok_or(ERR_SVC_SHAPE)?;
        use nexus_abi::settingsd::{STATUS_DENIED, STATUS_OK};
        let error = match status {
            STATUS_OK => {
                raw_marker("apphost: dsl svc wlan ok");
                return Ok(Value::Bool(kept));
            }
            STATUS_DENIED => ERR_SVC_DENIED,
            wire::STATUS_BAD_PASSPHRASE => ERR_PASSPHRASE,
            wire::STATUS_FULL => ERR_FULL,
            wire::STATUS_UNAVAILABLE => ERR_STORE,
            wire::STATUS_UNSUPPORTED => ERR_SECURITY,
            _ => ERR_SVC_SHAPE,
        };
        raw_marker("apphost: dsl svc wlan refused");
        Err(error)
    }
}
