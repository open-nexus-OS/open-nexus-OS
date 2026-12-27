// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Bootstrap endpoint caps — the bag of IPC request/response endpoint
//! capabilities init-lite mints before the per-service cap-distribution phase
//! (`wiring::wire_services`). One named, `Copy` struct replacing ~49 bare locals.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! RFC: docs/rfcs/RFC-0061-selftest-observer-init-refactoring.md

/// The IPC endpoint capabilities init-lite mints up front (one pair per service,
/// plus reply inboxes and the policyd control request endpoints). All handles are
/// raw cap slots in init-lite's own table; the wiring phase `cap_transfer`s them
/// into each service. `Copy` so the wiring phase can destructure it back into the
/// original local names without moving any caps.
#[derive(Clone, Copy)]
pub(crate) struct Endpoints {
    /// vfsd server request endpoint.
    pub vfs_req: u32,
    /// vfsd server response endpoint (owned by selftest-client).
    pub vfs_rsp: u32,
    /// packagefsd server request endpoint.
    pub pkg_req: u32,
    /// packagefsd server response endpoint.
    pub pkg_rsp: u32,
    /// packagefsd CAP_MOVE reply inbox.
    pub pkg_reply_ep: u32,
    /// policyd server request endpoint.
    pub pol_req: u32,
    /// policyd server response endpoint.
    pub pol_rsp: u32,
    /// bundlemgrd server request endpoint.
    pub bnd_req: u32,
    /// bundlemgrd server response endpoint.
    pub bnd_rsp: u32,
    /// updated server request endpoint.
    pub upd_req: u32,
    /// updated server response endpoint.
    pub upd_rsp: u32,
    /// samgrd server request endpoint.
    pub sam_req: u32,
    /// samgrd server response endpoint.
    pub sam_rsp: u32,
    /// execd server request endpoint.
    pub exe_req: u32,
    /// execd server response endpoint.
    pub exe_rsp: u32,
    /// keystored server request endpoint (init-owned).
    pub key_req: u32,
    /// keystored server response endpoint.
    pub key_rsp: u32,
    /// statefsd server request endpoint (init-owned).
    pub state_req: u32,
    /// blkd blockproto request endpoint (TASK-0315 block plane).
    pub blk_req: u32,
    /// blkd response endpoint (server pair convention).
    pub blk_rsp: u32,
    /// statefsd server response endpoint.
    pub state_rsp: u32,
    /// rngd server request endpoint.
    pub rng_req: u32,
    /// rngd server response endpoint.
    pub rng_rsp: u32,
    /// socd server request endpoint (RFC-0106).
    pub soc_req: u32,
    /// socd server response endpoint (owned by the harness, the direct-reply peer).
    pub soc_rsp: u32,
    /// timed server request endpoint.
    pub timed_req: u32,
    /// timed server response endpoint.
    pub timed_rsp: u32,
    /// imed server request endpoint (RFC-0075).
    pub imed_req: u32,
    /// imed server response endpoint (owned by inputd, the direct-reply peer).
    pub imed_rsp: u32,
    /// imed OSK-injection endpoint (RFC-0075 Phase 2): RECV → imed; SEND → execd (app
    /// provisioning) and the selftest (probe), pinned from this one endpoint.
    pub imed_osk: u32,
    /// windowd server request endpoint.
    pub window_req: u32,
    /// windowd server response endpoint.
    pub window_rsp: u32,
    /// inputd server request endpoint.
    pub input_req: u32,
    /// inputd server response endpoint (owned by hidrawd).
    pub input_rsp: u32,
    /// xhcid server request endpoint (TASK-0253B: a class client's SUBSCRIBE).
    pub usb_req: u32,
    /// xhcid server response endpoint (owned by hidrawd, its one class client).
    pub usb_rsp: u32,
    /// gpud server request endpoint.
    pub gpud_req: u32,
    /// gpud server response endpoint.
    pub gpud_rsp: u32,
    /// netstackd server request endpoint.
    pub net_req: u32,
    /// netstackd server response endpoint.
    pub net_rsp: u32,
    /// dsoftbusd server request endpoint.
    pub dsoft_req: u32,
    /// dsoftbusd server response endpoint.
    pub dsoft_rsp: u32,
    /// execd CAP_MOVE reply inbox.
    pub execd_reply_ep: u32,
    /// selftest-client CAP_MOVE reply inbox.
    pub reply_ep: u32,
    /// logd server request endpoint (high fan-in; present only if logd is in the image set).
    pub log_req: Option<u32>,
    /// logd server response endpoint.
    pub log_rsp: Option<u32>,
    /// metricsd server request endpoint (present only if metricsd is in the image set).
    pub metrics_req: Option<u32>,
    /// metricsd server response endpoint.
    pub metrics_rsp: Option<u32>,
    /// sessiond server request endpoint (present only if sessiond is in the
    /// image set). Pre-minted so windowd's session route can be granted long
    /// before sessiond spawns (TASK-0065B ordering).
    pub sess_req: Option<u32>,
    /// sessiond server response endpoint.
    pub sess_rsp: Option<u32>,
    /// abilitymgr server request endpoint (pre-minted so windowd's
    /// launch-request route can be granted — TASK-0080D launch path).
    pub abil_req: Option<u32>,
    /// abilitymgr server response endpoint.
    pub abil_rsp: Option<u32>,
    /// settingsd server request endpoint (pre-minted so the windowd theme
    /// route AND execd's per-app `svc.settings` grants clone the SAME pair
    /// settingsd actually serves — a fresh per-arm pair orphaned both).
    pub sett_req: Option<u32>,
    /// settingsd server response endpoint.
    pub sett_rsp: Option<u32>,
    /// bootctld server request endpoint (pre-minted, init-owned v2: init
    /// itself is a client for the boot-attempt handshake — TASK-0050 PR-2).
    pub boot_req: Option<u32>,
    /// bootctld server response endpoint (init-owned; non-CAP_MOVE fallback).
    pub boot_rsp: Option<u32>,
    /// pinched (compute broker) server request endpoint (pre-minted so the
    /// selftest client route clones the SAME pair pinched serves).
    pub pinch_req: Option<u32>,
    /// pinched server response endpoint (owned by selftest-client).
    pub pinch_rsp: Option<u32>,
    /// ingressd server request endpoint (pre-minted so the selftest's intent
    /// route clones the SAME pair the gateway serves — RFC-0092 / TASK-0052).
    pub ingress_req: Option<u32>,
    /// ingressd server response endpoint (nominal: the gateway replies via
    /// CAP_MOVE; kept so the pair shape matches every other declared server).
    pub ingress_rsp: Option<u32>,
    /// The app-plane facades' server pairs (clipboardd, screencapd, memd) and the network
    /// driver's.
    pub facades: FacadePairs,
}

/// The app-plane facades' pre-minted server pairs (request, response): every leg granted
/// before the facade runs — windowd's, execd's `svc.*` grants, the harness's — clones the pair
/// the facade serves. `None` when the image does not carry the facade. Replies ride the
/// callers' CAP_MOVE caps; the response endpoint is nominal.
#[derive(Clone, Copy, Default)]
pub(crate) struct FacadePairs {
    /// The clipboard authority (TASK-0067).
    pub clipboardd: Option<(u32, u32)>,
    /// The screen-capture facade (TASK-0068).
    pub screencapd: Option<(u32, u32)>,
    /// The one memory authority (TASK-0333 6e-2, ADR-0086): the lifecycle authority's band
    /// pushes and the harness's status/drill legs clone this pair.
    pub memd: Option<(u32, u32)>,
    /// The network driver process (RFC-0105 §1, TASK-0375): not a facade, but minted by the same
    /// body — the generic wiring arm transfers only a pre-minted pair, and its request endpoint
    /// is the driver loop's first member.
    pub virtionetd: Option<(u32, u32)>,
    /// The board MAC's driver (TASK-0138): the same body as virtionetd's.
    pub emacd: Option<(u32, u32)>,
    /// The I2C controller's owner (RFC-0130): emacd's MAC-cell leg clones this pair.
    pub i2cd: Option<(u32, u32)>,
    /// Every time source (RFC-0131): its loop serves the pair (it serves no time).
    pub time_syncd: Option<(u32, u32)>,
    /// Outbound HTTPS for holders of `net.fetch` (ADR-0112): the harness holds a leg.
    pub fetchd: Option<(u32, u32)>,
    /// The SD host's owner (RFC-0135) and the driver of the function behind it: each holds a leg
    /// to the other, the harness one to both.
    pub sdhostd: Option<(u32, u32)>,
    pub wifid: Option<(u32, u32)>,
    /// The simulated radio of a proof machine: the harness holds a leg.
    pub wlansimd: Option<(u32, u32)>,
}

/// Pre-mints every facade's pair and the network driver's (one body per service would grow the
/// orchestrator).
pub(crate) fn mint_facade_pairs(
    ctrl_channels: &[crate::bootstrap::CtrlChannel],
) -> crate::os_payload::Result<FacadePairs> {
    let pair = |name| mint_server_pair(ctrl_channels, name).map(|(req, rsp)| req.zip(rsp));
    Ok(FacadePairs {
        clipboardd: pair("clipboardd")?,
        screencapd: pair("screencapd")?,
        memd: pair("memd")?,
        virtionetd: pair("virtionetd")?,
        emacd: pair("emacd")?,
        i2cd: pair("i2cd")?,
        time_syncd: pair("time-syncd")?,
        fetchd: pair("fetchd")?,
        sdhostd: pair("sdhostd")?,
        wifid: pair("wifid")?,
        wlansimd: pair("wlansimd")?,
    })
}

impl Endpoints {
    /// Pre-minted server endpoint pair (request, response) for a service, when
    /// bootstrap minted one. The declarative wire path (RFC-0069) transfers THIS
    /// pair — its client side is already distributed to the service's callers —
    /// instead of creating a fresh endpoint that would orphan those clients.
    /// Grows one entry per migrated service; a service without a minted pair
    /// falls back to a freshly provisioned endpoint.
    pub(crate) fn server_pair(&self, id: crate::service_topology::ServiceId) -> Option<(u32, u32)> {
        use crate::service_topology::ServiceId;
        match id {
            // TASK-0324 P4f-2: policyd's pair (core plane). It was missing, so every leg that
            // looked a policyd target up here was silently skipped — execd's crash attach-level
            // route (`crash.attach.*`) had never been provisioned.
            ServiceId::Policyd => Some((self.pol_req, self.pol_rsp)),
            ServiceId::Rngd => Some((self.rng_req, self.rng_rsp)),
            ServiceId::Socd => Some((self.soc_req, self.soc_rsp)),
            ServiceId::Xhcid => Some((self.usb_req, self.usb_rsp)),
            ServiceId::Timed => Some((self.timed_req, self.timed_rsp)),
            ServiceId::Imed => Some((self.imed_req, self.imed_rsp)),
            ServiceId::Vfsd => Some((self.vfs_req, self.vfs_rsp)),
            ServiceId::Packagefsd => Some((self.pkg_req, self.pkg_rsp)),
            ServiceId::Samgrd => Some((self.sam_req, self.sam_rsp)),
            ServiceId::Statefsd => Some((self.state_req, self.state_rsp)),
            ServiceId::Blkd => Some((self.blk_req, self.blk_rsp)),
            // Optional service: pair exists only when logd is in the image set.
            // (When absent, the generic arm falls back to provisioning a fresh —
            // unused — pair; every current image profile includes logd.)
            ServiceId::Logd => self.log_req.zip(self.log_rsp),
            // Drivers (windowd/inputd) are priority-wired before this table is read; gpud's
            // pair is here too (TASK-0333 6e-3): the memory authority, spawned before the
            // display driver, holds a declared leg to it — without the pair the leg stayed
            // unpinned, and the first CAP_MOVE reply into memd landed in that very slot (run
            // 2026-10-27T16-32-13: the level "told to gpud" went into the harness's inbox).
            ServiceId::Gpud => Some((self.gpud_req, self.gpud_rsp)),
            ServiceId::Bundlemgrd => Some((self.bnd_req, self.bnd_rsp)),
            ServiceId::Updated => Some((self.upd_req, self.upd_rsp)),
            ServiceId::Keystored => Some((self.key_req, self.key_rsp)),
            ServiceId::Execd => Some((self.exe_req, self.exe_rsp)),
            ServiceId::Netstackd => Some((self.net_req, self.net_rsp)),
            // TASK-0324 P4f-4: dsoftbusd's pair was minted but served from whatever slots transfer
            // order left after its netstackd leg took the fleet's server slots.
            ServiceId::Dsoftbusd => Some((self.dsoft_req, self.dsoft_rsp)),
            ServiceId::Metricsd => self.metrics_req.zip(self.metrics_rsp),
            // Session authority (TASK-0065B): pre-minted so windowd/abilitymgr
            // client routes exist long before sessiond (spawned last) binds.
            ServiceId::Sessiond => self.sess_req.zip(self.sess_rsp),
            ServiceId::Bootctld => self.boot_req.zip(self.boot_rsp),
            // Launch authority (TASK-0080D): pre-minted so windowd's
            // OP_LAUNCH route targets the pair abilitymgr actually serves.
            ServiceId::Abilitymgr => self.abil_req.zip(self.abil_rsp),
            // Settings authority (TASK-0072 P10 / svc.settings): pre-minted so
            // windowd's theme route and execd's app grants share the served pair.
            ServiceId::Settingsd => self.sett_req.zip(self.sett_rsp),
            // Compute broker (SMP track Phase D): pre-minted so the selftest
            // client route targets the pair pinched actually serves.
            ServiceId::Pinched => self.pinch_req.zip(self.pinch_rsp),
            // Inbound gateway (RFC-0092): pre-minted for the selftest route.
            ServiceId::Ingressd => self.ingress_req.zip(self.ingress_rsp),
            // The app-plane facades: windowd, execd and the harness hold legs.
            ServiceId::Clipboardd => self.facades.clipboardd,
            ServiceId::Screencapd => self.facades.screencapd,
            // The one memory authority (TASK-0333 6e-2): abilitymgr and the harness hold legs.
            ServiceId::Memd => self.facades.memd,
            // The network driver (RFC-0105 §1): no client leg yet; its loop serves the pair.
            ServiceId::Virtionetd => self.facades.virtionetd,
            // The board's net and I2C drivers (TASK-0138): emacd's leg to i2cd clones i2cd's pair.
            ServiceId::Emacd => self.facades.emacd,
            ServiceId::I2cd => self.facades.i2cd,
            ServiceId::TimeSyncd => self.facades.time_syncd,
            ServiceId::Fetchd => self.facades.fetchd,
            ServiceId::Sdhostd => self.facades.sdhostd,
            ServiceId::Wifid => self.facades.wifid,
            ServiceId::Wlansimd => self.facades.wlansimd,
            _ => None,
        }
    }

    /// Pre-minted CAP_MOVE reply-inbox endpoint for a service, when bootstrap
    /// minted a dedicated one. The declarative arm transfers RECV+SEND from it
    /// and closes the init-side slot — the same lifecycle as a freshly created
    /// inbox, just on the endpoint bring-up already made.
    pub(crate) fn minted_reply_ep(&self, id: crate::service_topology::ServiceId) -> Option<u32> {
        use crate::service_topology::ServiceId;
        match id {
            ServiceId::Packagefsd => Some(self.pkg_reply_ep),
            // Pinned before wave 1 (TASK-0324 P4f-5): no fresh endpoint in init's fullest table.
            ServiceId::SelftestClient => Some(self.reply_ep),
            _ => None,
        }
    }

    /// The request endpoint `from` sends on over a `ReplyInbox` route to `to`: the target's
    /// minted server pair, with two exceptions (TASK-0324 P4f-5). The on-screen-keyboard endpoint
    /// is imed's second server endpoint, and the priority-wired inputd is not in the distribution
    /// table.
    pub(crate) fn request_ep(
        &self,
        from: crate::service_topology::ServiceId,
        to: crate::service_topology::ServiceId,
    ) -> Option<u32> {
        use crate::service_topology::ServiceId;
        match (from, to) {
            (_, ServiceId::ImedOsk) => Some(self.imed_osk),
            (_, ServiceId::Inputd) => Some(self.input_req),
            // windowd's own server is priority-wired (never in `server_pair`); a declared client
            // leg — screencapd's capture verb (TASK-0068) — sends on its request endpoint.
            (_, ServiceId::Windowd) => Some(self.window_req),
            _ => self.server_pair(to).map(|(req, _)| req),
        }
    }
}

/// Closes init's already-wired endpoint slots post-`wire_services` (every
/// leg was granted; a parked full cap table broke runtime `@mint-pair`). imed's request
/// endpoint stays: windowd's respawn pins its imed leg from it (RFC-0112).
pub(crate) fn close_wired_eps(eps: &Endpoints) {
    for cap in [eps.imed_rsp, eps.imed_osk] {
        if cap != 0 {
            let _ = nexus_abi::cap_close(cap);
        }
    }
}

/// Pre-mints a declared server's (request, response) pair inside the service's own process,
/// so every client leg granted before the service runs targets the endpoints it serves (a
/// fresh per-arm pair would orphan them). `(None, None)` when the image does not carry the
/// service. One body for sessiond, abilitymgr, settingsd, ingressd and clipboardd — the
/// orchestrator used to spell it out four times (TASK-0067, module-size ratchet).
pub(crate) fn mint_server_pair(
    ctrl_channels: &[crate::bootstrap::CtrlChannel],
    name: &str,
) -> crate::os_payload::Result<(Option<u32>, Option<u32>)> {
    use crate::os_payload::{InitError, ENDPOINT_FACTORY_CAP_SLOT};
    let Some(pid) = ctrl_channels.iter().find(|c| c.svc_name == name).map(|c| c.pid) else {
        return Ok((None, None));
    };
    let req = nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, 8)
        .map_err(InitError::Abi)?;
    let rsp = nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, 8)
        .map_err(InitError::Abi)?;
    Ok((Some(req), Some(rsp)))
}

/// Compute broker (SMP track Phase D): pre-mint pinched's server pair so the
/// selftest client route clones the SAME endpoints pinched serves. The
/// response endpoint is minted for the selftest client (the primary
/// frame-reply reader — job completion itself rides the VMO header). Moved
/// out of the orchestrator (module-size ratchet), body verbatim.
pub(crate) fn mint_pinched_pair(
    ctrl_channels: &[crate::bootstrap::CtrlChannel],
    selftest_pid: u32,
) -> crate::os_payload::Result<(Option<u32>, Option<u32>)> {
    use crate::os_payload::{InitError, ENDPOINT_FACTORY_CAP_SLOT};
    let pinched_pid =
        ctrl_channels.iter().find(|chan| chan.svc_name == "pinched").map(|chan| chan.pid);
    if let Some(pid) = pinched_pid {
        let req = nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, 8)
            .map_err(InitError::Abi)?;
        let rsp = nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, selftest_pid, 8)
            .map_err(InitError::Abi)?;
        Ok((Some(req), Some(rsp)))
    } else {
        Ok((None, None))
    }
}
