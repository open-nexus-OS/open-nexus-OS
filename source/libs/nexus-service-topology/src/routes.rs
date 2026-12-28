// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The route graph — which `(from → to)` service links the system provisions and how
//! replies travel on each. Split out of `specs.rs` under the module-size ratchet
//! (TASK-0324 P4f-1b, when the third delivery kind `PrivateInbox` arrived).
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: crate tests in lib.rs + `nexus-init` route/policy cross-checks

use crate::{ServiceId, SlotPair};

/// Declarative capability-route SSOT: the `(from → to)` service links the system
/// is expected to provision. Adding a service that needs a route without listing
/// it here (or vice versa) is caught by the host tests below.
pub const REQUIRED_ROUTES: &[(ServiceId, ServiceId)] = &[
    // App lifecycle / registry chain (RFC-0065).
    (ServiceId::Abilitymgr, ServiceId::Bundlemgrd), // resolve installed apps
    (ServiceId::Abilitymgr, ServiceId::Execd),      // spawn app processes
    (ServiceId::Abilitymgr, ServiceId::Sessiond),   // launch gate: session must be active
    (ServiceId::Abilitymgr, ServiceId::Policyd),    // the app's grants (RFC-0111 §6, ADR-0084)
    // App-child service routing (TASK-0080C): execd resolves these BY NAME on
    // behalf of the app-hosts it spawns — one SEND clone per declared manifest
    // cap into the child's fixed SDK slot (`nexus-sdk-routes`).
    (ServiceId::Execd, ServiceId::Abilitymgr), // svc.ability.* (launcher e2e)
    (ServiceId::Execd, ServiceId::Bundlemgrd), // svc.bundle.* (app enumeration)
    (ServiceId::Execd, ServiceId::Sessiond),   // svc.session.* (DSL greeter login)
    (ServiceId::Execd, ServiceId::Settingsd),  // svc.settings.* (DSL settings app)
    (ServiceId::Execd, ServiceId::Vfsd),       // svc.files.* (filemanager, RFC-0073/TASK-0291)
    (ServiceId::Execd, ServiceId::Statefsd),   // minidump child grant + own dump writes (TASK-0049)
    (ServiceId::Execd, ServiceId::Policyd),    // crash attach-level gate (TASK-0051B, RFC-0087 §5)
    (ServiceId::Execd, ServiceId::Timed),      // svc.time.* / clock tick (RFC-0076)
    (ServiceId::Execd, ServiceId::ImedOsk),    // svc.ime.osk (RFC-0075 Phase 2)
    (ServiceId::Execd, ServiceId::Logd),       // crash-report appends (TASK-0049)
    (ServiceId::Execd, ServiceId::Clipboardd), // svc.clipboard.* (shell search, keyboard; TASK-0067)
    (ServiceId::Execd, ServiceId::Screencapd), // svc.screencap.* (the shell's screenshot UI; TASK-0068)
    // TASK-0324 P4e-2: execd is GRANTED a windowd client route it never calls itself — it
    // clones both halves into every app child (ADR-0042). Provisioned like any other route,
    // so it is declared like one; the delegation is noted on `slots::execd::WINDOWD`.
    (ServiceId::Execd, ServiceId::Windowd),
    // RFC-0122: delegated the same way — every app process submits what runs beside its frame.
    (ServiceId::Execd, ServiceId::Pinched),
    // ADR-0111: delegated to an app child that holds NETWORK — its app-host watches the level.
    (ServiceId::Execd, ServiceId::Netstackd),
    // RFC-0138: delegated to an app child that holds VAULT — a password goes to the vault alone.
    (ServiceId::Execd, ServiceId::Keystored),
    (ServiceId::Sessiond, ServiceId::Keystored), // whether a login's grant is this user's
    (ServiceId::Windowd, ServiceId::Bundlemgrd), // dynamic Apps menu (OP_LIST_APPS)
    (ServiceId::Windowd, ServiceId::Sessiond),   // greeter/login relay (TASK-0065B)
    (ServiceId::Windowd, ServiceId::Settingsd),  // theme GET/SET persistence (TASK-0072 P10)
    (ServiceId::Windowd, ServiceId::Gpud),       // present/attach/cursor handoff (ADR-0032)
    (ServiceId::Windowd, ServiceId::Abilitymgr), // OP_LAUNCH from the shell (TASK-0080D)
    (ServiceId::Windowd, ServiceId::Imed),       // focus relay OP_SET_FOCUS (RFC-0075)
    (ServiceId::Windowd, ServiceId::Clipboardd), // focus truth OP_FOCUS (RFC-0094)
    (ServiceId::Screencapd, ServiceId::Windowd), // capture verb OP_SURFACE_CAPTURE (RFC-0095)
    (ServiceId::Screencapd, ServiceId::Vfsd),    // the PNG: create, arm the VMO, write
    (ServiceId::Inputd, ServiceId::Windowd),     // visible-state push (pointer/keyboard)
    (ServiceId::Inputd, ServiceId::Imed),        // key-forward leg (RFC-0075)
    (ServiceId::Hidrawd, ServiceId::Inputd),     // normalized HID events (RFC-0053)
    // TASK-0253B (RFC-0099 §5): hidrawd subscribes to xhcid's HID boot class; xhcid admits a
    // subscriber by asking policyd for `usb.hid` of the kernel-attributed sender.
    (ServiceId::Hidrawd, ServiceId::Xhcid),
    (ServiceId::Xhcid, ServiceId::Policyd),
    // TASK-0328 U3: the USB host has socd bring the board's host node and hub up (RFC-0106).
    (ServiceId::Xhcid, ServiceId::Socd),
    // RFC-0069 batches 1+2 (regular services migrated onto the declarative arm).
    (ServiceId::Rngd, ServiceId::Logd), // log sink (optional target)
    (ServiceId::Rngd, ServiceId::Policyd), // delegated policy checks
    (ServiceId::Socd, ServiceId::Policyd), // `soc.glue` of the requester (RFC-0106)
    (ServiceId::Socd, ServiceId::Logd), // log sink (optional target)
    // TASK-0246 P4c: the block owner has socd bring its disk's node up (and, on the K1, name
    // the `io` clock's rate) before it touches the controller.
    (ServiceId::Blkd, ServiceId::Socd),
    // TASK-0251 P2: the display owner has socd bring the board's display nodes up (power
    // domain, reset, the demanded clock rate) before it touches the controller.
    (ServiceId::Gpud, ServiceId::Socd),
    (ServiceId::Vfsd, ServiceId::Packagefsd), // pkg:/ metadata + reads (reply inbox)
    (ServiceId::Packagefsd, ServiceId::Bundlemgrd), // slot/manifest queries via CAP_MOVE
    (ServiceId::Samgrd, ServiceId::Logd),     // structured logs via CAP_MOVE
    (ServiceId::Statefsd, ServiceId::Policyd), // policy checks via CAP_MOVE
    (ServiceId::Statefsd, ServiceId::Logd),   // audit trail (TASK-0324 P4f-6)
    (ServiceId::Statefsd, ServiceId::Metricsd), // refused writes, counted (cap-less)
    (ServiceId::Settingsd, ServiceId::Statefsd), // persist prefs (TASK-0072 Phase 8)
    (ServiceId::Settingsd, ServiceId::Policyd), // a key's write capability (RFC-0078, TASK-0139)
    (ServiceId::Settingsd, ServiceId::Keystored), // a known network's secret (RFC-0136, RFC-0138)
    (ServiceId::Settingsd, ServiceId::Rngd),  // the station's address in it (RFC-0136)
    (ServiceId::Logd, ServiceId::Statefsd),   // evidence spill (TASK-0049C, RFC-0087 §5)
    // TASK-0324 P4f-1b: bootctld's legs are DECLARED routes on fixed slots. bootctld never
    // resolves them (init's boot-attempt handshake runs before the responder serves) — a
    // declared route is a provisioned edge, not a promise to route through the responder.
    (ServiceId::Bootctld, ServiceId::Statefsd), // boot record persistence
    (ServiceId::Bootctld, ServiceId::Policyd),  // boot.target / boot.reset gates
    // TASK-0324 P4f-2: the key store and the policy authority, off their bespoke arms.
    (ServiceId::Keystored, ServiceId::Statefsd), // sealed key store
    (ServiceId::Keystored, ServiceId::Logd),     // structured logs
    (ServiceId::Keystored, ServiceId::Policyd),  // delegated capability checks
    (ServiceId::Keystored, ServiceId::Rngd),     // key-generation entropy
    (ServiceId::Keystored, ServiceId::Sessiond), // the active user, watched (RFC-0138)
    (ServiceId::Policyd, ServiceId::Logd),       // audit records
    (ServiceId::Policyd, ServiceId::Metricsd),   // denied network calls, counted (cap-less)
    // imed (RFC-0075 / TASK-0204): pushes to windowd, persists the keymap and its ranking blob.
    (ServiceId::Imed, ServiceId::Windowd),
    (ServiceId::Imed, ServiceId::Settingsd),
    (ServiceId::Imed, ServiceId::Statefsd),
    (ServiceId::Updated, ServiceId::Bundlemgrd), // active-slot publication (TASK-0324 P4f-3)
    (ServiceId::Updated, ServiceId::Keystored),  // signature verification
    (ServiceId::Updated, ServiceId::Statefsd),   // persistence
    (ServiceId::Updated, ServiceId::Logd),       // structured logs
    (ServiceId::Bundlemgrd, ServiceId::Logd),    // structured logs (a late grant)
    (ServiceId::Bundlemgrd, ServiceId::Metricsd), // counters (declared, TASK-0324 P7-b)
    (ServiceId::Bundlemgrd, ServiceId::Policyd), // publish the apps' grants (RFC-0111 §6)
    (ServiceId::Updated, ServiceId::Bootctld),   // slot mutations delegate (PR-2)
    (ServiceId::Updated, ServiceId::Vfsd),       // staging-source splice reads (TASK-0179)
    (ServiceId::Updated, ServiceId::Policyd),    // updates.manage gate on mutating ops (TASK-0140)
    (ServiceId::Execd, ServiceId::Updated), // svc.updates.* (DSL settings Updates page, TASK-0140)
    (ServiceId::SelftestClient, ServiceId::Bootctld), // reset-lane proof (PR-3)
    // TASK-0324 P4f-5: the proof harness's legs, provisioned for years, declared at last.
    (ServiceId::SelftestClient, ServiceId::Vfsd),
    (ServiceId::SelftestClient, ServiceId::Packagefsd),
    (ServiceId::SelftestClient, ServiceId::Policyd),
    (ServiceId::SelftestClient, ServiceId::Bundlemgrd),
    (ServiceId::SelftestClient, ServiceId::Updated),
    (ServiceId::SelftestClient, ServiceId::Samgrd),
    (ServiceId::SelftestClient, ServiceId::Execd),
    (ServiceId::SelftestClient, ServiceId::Keystored),
    (ServiceId::SelftestClient, ServiceId::Statefsd),
    (ServiceId::SelftestClient, ServiceId::Logd),
    (ServiceId::SelftestClient, ServiceId::Inputd),
    (ServiceId::SelftestClient, ServiceId::Netstackd),
    (ServiceId::SelftestClient, ServiceId::Dsoftbusd),
    (ServiceId::SelftestClient, ServiceId::Rngd),
    (ServiceId::SelftestClient, ServiceId::Socd), // NotNeeded on a tree without glue
    (ServiceId::SelftestClient, ServiceId::Timed),
    (ServiceId::SelftestClient, ServiceId::Metricsd),
    (ServiceId::SelftestClient, ServiceId::Pinched),
    (ServiceId::SelftestClient, ServiceId::Settingsd),
    (ServiceId::SelftestClient, ServiceId::Imed),
    (ServiceId::SelftestClient, ServiceId::ImedOsk),
    (ServiceId::SelftestClient, ServiceId::Blkd),
    (ServiceId::SelftestClient, ServiceId::Clipboardd), // the gate's deny side + the prefill
    (ServiceId::SelftestClient, ServiceId::Screencapd), // the non-black probe through the readback
    (ServiceId::SelftestClient, ServiceId::Memd), // the sink's state; the drill on a QEMU lane
    // RFC-0100 §3 (ADR-0086, TASK-0333 6e-2): the one memory authority — the lifecycle
    // authority pushes every app process's band to it, it orders a kill through that authority.
    (ServiceId::Abilitymgr, ServiceId::Memd),
    (ServiceId::Memd, ServiceId::Abilitymgr),
    (ServiceId::Memd, ServiceId::Gpud), // 6e-3: the level told to the GPU driver's caches
    (ServiceId::Memd, ServiceId::Windowd), // 6e-3: the level told to every app window
    (ServiceId::Gpud, ServiceId::Memd), // 6e-4: GPU memory charged to its client, told to memd
    (ServiceId::Memd, ServiceId::Rngd), // 6f-2: the pager asks for the kernel's swap key seed
    (ServiceId::Memd, ServiceId::Statefsd), // 6f-3: the kill journal
    // RFC-0092 (TASK-0052 P3): the ingress gateway asks policyd for the
    // declared subject's `net.expose` and drives netstackd (listen/accept/
    // connect/relay); the selftest registers its exposure intents.
    // TASK-0324 P4f-4: the network edge and telemetry, off their bespoke arms.
    (ServiceId::Netstackd, ServiceId::Policyd), // RFC-0091 seam
    (ServiceId::Netstackd, ServiceId::Settingsd), // the interface's switch (WATCH, TASK-0139)
    (ServiceId::Dsoftbusd, ServiceId::Netstackd), // facade client
    (ServiceId::Dsoftbusd, ServiceId::Samgrd),  // registry lookups
    (ServiceId::Dsoftbusd, ServiceId::Bundlemgrd), // bundle queries
    (ServiceId::Dsoftbusd, ServiceId::Packagefsd), // remote packagefs RO path (TASK-0016)
    (ServiceId::Dsoftbusd, ServiceId::Statefsd), // remote statefs proxy (TASK-0017)
    (ServiceId::Dsoftbusd, ServiceId::Logd),    // structured logs
    (ServiceId::Dsoftbusd, ServiceId::Policyd), // remote principals, OP_REMOTE_EVAL (ADR-0107)
    (ServiceId::Dsoftbusd, ServiceId::Metricsd), // obs/metrics snapshot + server spans (RFC-0128)
    (ServiceId::Metricsd, ServiceId::Statefsd), // retention writer
    (ServiceId::Metricsd, ServiceId::Logd),     // snapshot/span export
    (ServiceId::Ingressd, ServiceId::Policyd),
    (ServiceId::Ingressd, ServiceId::Netstackd),
    (ServiceId::Ingressd, ServiceId::Metricsd), // denied connections, counted (cap-less)
    (ServiceId::SelftestClient, ServiceId::Ingressd),
    // RFC-0105 §1 (TASK-0375): the network driver attaches its device ring to the stack and
    // moves its ring-notify SEND half after it; the stack's answer moves its device-notify one.
    (ServiceId::Virtionetd, ServiceId::Netstackd),
    // TASK-0138: the board MAC's driver — the same leg to the stack, its node and PHY through
    // socd (RFC-0106), its MAC address cell through i2cd (RFC-0130); i2cd asks policyd for the
    // requester's device class and has socd bring its controller up.
    (ServiceId::Emacd, ServiceId::Netstackd),
    (ServiceId::Emacd, ServiceId::Socd),
    (ServiceId::Emacd, ServiceId::I2cd),
    (ServiceId::I2cd, ServiceId::Policyd),
    (ServiceId::I2cd, ServiceId::Socd),
    // TASK-0194 P1 (ADR-0108): rngd has socd bring the SoC TRNG's node up.
    (ServiceId::Rngd, ServiceId::Socd),
    // RFC-0131 (TASK-0299): timed asks policyd whether a setter holds `time.set`; time-syncd
    // speaks to the stack, timed, settingsd and (for a board's RTC function) i2cd.
    (ServiceId::Timed, ServiceId::Policyd),
    (ServiceId::TimeSyncd, ServiceId::Netstackd),
    (ServiceId::TimeSyncd, ServiceId::Timed),
    (ServiceId::TimeSyncd, ServiceId::Settingsd),
    (ServiceId::TimeSyncd, ServiceId::I2cd),
    // ADR-0112 (TASK-0194 P2): fetchd speaks to the stack, timed (certificate dates), rngd (the
    // handshake's entropy), policyd (`net.fetch` of a request's sender) and vfsd (the image's
    // trust set); the harness is its one caller in the base policy.
    (ServiceId::Fetchd, ServiceId::Netstackd),
    (ServiceId::Fetchd, ServiceId::Timed),
    (ServiceId::Fetchd, ServiceId::Rngd),
    (ServiceId::Fetchd, ServiceId::Policyd),
    (ServiceId::Fetchd, ServiceId::Vfsd),
    (ServiceId::SelftestClient, ServiceId::Fetchd),
    // RFC-0134: the harness ends the machine's net driver with its device running, and the next
    // instance claims it (`netring::control::OP_SELFTEST_CRASH`, bound to the harness's id).
    (ServiceId::SelftestClient, ServiceId::Virtionetd),
    (ServiceId::SelftestClient, ServiceId::Emacd),
    // ADR-0114, RFC-0135 (TASK-0248 P2): the SD host's owner has socd bring its nodes up and tells
    // the function's driver when its object is void; that driver is its one client on the
    // transport and a net driver to the stack; the harness ends each of the two.
    (ServiceId::Sdhostd, ServiceId::Socd),
    (ServiceId::Sdhostd, ServiceId::Wifid),
    (ServiceId::Wifid, ServiceId::Sdhostd),
    (ServiceId::Wifid, ServiceId::Netstackd),
    (ServiceId::SelftestClient, ServiceId::Sdhostd),
    (ServiceId::SelftestClient, ServiceId::Wifid),
    // RFC-0136, RFC-0138 (TASK-0249 P3): a WiFi driver follows the user's settings, takes a known
    // network's key from the vault and its seed from the entropy authority; on a proof machine the
    // simulated radio does the same, and the harness ends it too.
    (ServiceId::Wifid, ServiceId::Settingsd),
    (ServiceId::Wifid, ServiceId::Keystored),
    (ServiceId::Wifid, ServiceId::Rngd),
    (ServiceId::Wlansimd, ServiceId::Netstackd),
    (ServiceId::Wlansimd, ServiceId::Settingsd),
    (ServiceId::Wlansimd, ServiceId::Keystored),
    (ServiceId::Wlansimd, ServiceId::Rngd),
    (ServiceId::SelftestClient, ServiceId::Wlansimd),
];

/// How a service receives the target's replies on a declared route (RFC-0069).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// Send on the target's request endpoint; replies arrive on the caller's
    /// CAP_MOVE reply inbox (requires `reply_inbox`).
    ReplyInbox,
    /// Send on the target's request endpoint; replies arrive on the target's
    /// pre-minted RESPONSE endpoint, shared directly (no reply inbox).
    SharedResponse,
    /// Send on the target's request endpoint; replies arrive on an inbox PRIVATE to this
    /// route — `slots.recv` is its RECV half, `inbox_send` the SEND half the caller moves
    /// with each request (TASK-0324 P4f-1b). Used where two outbound legs of one service must
    /// never share a reply queue (imed's settingsd and statefsd legs: a slow statefs PUT must
    /// not swallow a settings reply). It was provisioned by hand before it had a name.
    PrivateInbox {
        /// Slot of the private inbox's SEND half.
        inbox_send: u32,
    },
}

/// One declared outbound route (must appear in [`REQUIRED_ROUTES`]).
#[derive(Clone, Copy, Debug)]
pub struct Route {
    /// The callee.
    pub to: ServiceId,
    /// How replies come back.
    pub kind: RouteKind,
    /// Capability slots the requester receives for this route; every route of a spec declares
    /// them (`test_reject_partial_slot_declaration`, TASK-0324 P4).
    pub slots: SlotPair,
}
