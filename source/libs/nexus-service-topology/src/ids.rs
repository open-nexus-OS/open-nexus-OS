// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Service identity — the compact id every declaration and every route keys on.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: `nexus-init` topology tests (name round-trip) + the crate tests in lib.rs

/// Compact service identifier — maps 1:1 to the canonical service name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u8)]
pub enum ServiceId {
    /// Virtual file system daemon.
    Vfsd = 1,
    /// Package file system daemon.
    Packagefsd = 2,
    /// Policy enforcement daemon.
    Policyd = 3,
    /// Bundle manager daemon.
    Bundlemgrd = 4,
    /// Update daemon.
    Updated = 5,
    /// System ability manager daemon.
    Samgrd = 6,
    /// Exec daemon.
    Execd = 7,
    /// Key store daemon.
    Keystored = 8,
    /// State file system daemon.
    Statefsd = 9,
    /// Random number generator daemon.
    Rngd = 10,
    /// Timer daemon.
    Timed = 11,
    /// Window manager / compositor daemon.
    Windowd = 12,
    /// Input routing daemon.
    Inputd = 13,
    /// Ability lifecycle manager daemon (RFC-0065).
    Abilitymgr = 14,
    /// GPU driver daemon.
    Gpud = 15,
    /// Network stack daemon.
    Netstackd = 16,
    /// Metrics daemon.
    Metricsd = 17,
    /// Log daemon.
    Logd = 18,
    /// Distributed soft bus daemon.
    Dsoftbusd = 19,
    /// HID raw input daemon.
    Hidrawd = 20,
    /// Touch input daemon.
    Touchd = 21,
    /// Selftest client.
    SelftestClient = 22,
    /// Session manager daemon (RFC-0069 §4 — owns the `session-start` stage).
    Sessiond = 23,
    /// Typed settings registry daemon (TASK-0072 Phase 8 — persists prefs via statefsd).
    Settingsd = 24,
    /// System-internal compute broker (batch parallel work on nexus-workpool;
    /// invisible to apps — no app-facing route, system clients only).
    Pinched = 25,
    /// Input method editor daemon (RFC-0075 — composes keys for the focused
    /// surface; inputd forwards resolved keys, windowd relays focus).
    Imed = 26,
    /// ROUTE-ONLY pseudo id (no process): imed's dedicated OSK-injection
    /// endpoint (RFC-0075 Phase 2). Possession of this route's SEND cap IS
    /// the injection authorization — execd provisions it only to
    /// `nexus.permission.IME` bundles; the selftest harness probes it.
    ImedOsk = 27,
    /// Single boot-state authority (TASK-0050, ADR-0055): A/B slot record +
    /// boot targets + one-shot next_boot; `updated` is a client.
    Bootctld = 28,
    /// THE virtio-blk owner (ADR-0044 end state, TASK-0315): parses the one
    /// GPT disk and serves partition-scoped block IO; statefsd/nxfsd are
    /// its blockproto clients.
    Blkd = 29,
    /// Inbound gateway (RFC-0092 / TASK-0052): the ONE service that binds
    /// NIC-facing ports; fronts declared `[[expose]]` intents.
    Ingressd = 30,
    /// SoC glue owner (RFC-0106 / TASK-0245B): the ONE writer of the syscon and
    /// pinctrl windows; consumers ask for their node by path.
    Socd = 31,
    /// USB host controller owner (RFC-0099 / TASK-0328): the ONE holder of an xHCI
    /// controller; USB class services are its clients.
    Xhcid = 32,
    /// Clipboard authority (RFC-0094 / TASK-0067): text items in a bounded history;
    /// writes held by the route, reads gated by the focus truth windowd pushes.
    Clipboardd = 33,
    /// Screen-capture facade (RFC-0095 / TASK-0068): freezes the screen through windowd,
    /// crops, encodes PNG and saves it through vfsd; the shell's screenshot UI calls it.
    Screencapd = 34,
    /// The one memory authority (RFC-0100 §3 / ADR-0086 / TASK-0333 6e-2): hears the kernel's
    /// pressure sink, learns the bands from the lifecycle authority, orders a kill through it.
    Memd = 35,
    /// The network device's driver process (RFC-0105 §1, ADR-0106 / TASK-0375): the ONE holder
    /// of a NIC's window and line; it speaks the device ring to the stack, never a socket.
    Virtionetd = 36,
    /// The board Ethernet MAC's driver process (RFC-0105 §1 / TASK-0138 P1): a Net plane
    /// driver beside virtionetd, bound when the tree names its MAC.
    Emacd = 37,
    /// The I2C controller owner (RFC-0130 / TASK-0138 P2): devices named by tree path, each
    /// request admitted by the device's class.
    I2cd = 38,
    /// Every time source (RFC-0131 / ADR-0110 / TASK-0299): the RTC the tree names and SNTP over
    /// the stack; time enters timed only through it (`time.set`).
    TimeSyncd = 39,
    /// Outbound HTTPS for callers without a connection of their own (ADR-0112 / RFC-0129 /
    /// TASK-0194 P2): one GET of a pinned host for a holder of `net.fetch`.
    Fetchd = 40,
    /// The SD host service (ADR-0114 / RFC-0135 / TASK-0248 P2): the one owner of the page the SDIO
    /// host lies in; an SDIO function's driver is its client.
    Sdhostd = 41,
    /// The WiFi chip's driver process (ADR-0115 / TASK-0248 P2): a Net plane driver that reaches
    /// its chip through sdhostd and holds no window.
    Wifid = 42,
    /// The simulated radio (ADR-0115 / RFC-0136 / TASK-0249 P3): the 802.11 station and a WiFi
    /// driver's half against a modelled access point. It runs on a proof machine that asks for it
    /// (`/chosen/nexus,boot-profile`), and on no other.
    Wlansimd = 43,
}

impl ServiceId {
    /// Number of entries needed to index a per-service array by `id as usize`
    /// (discriminants are `1..=43`, so the array spans `0..=43`; index 0 is unused).
    pub const COUNT: usize = 44;

    /// Every service identifier, for iterating a per-service routing array.
    pub const ALL: [ServiceId; 43] = [
        Self::Vfsd,
        Self::Packagefsd,
        Self::Policyd,
        Self::Bundlemgrd,
        Self::Updated,
        Self::Samgrd,
        Self::Execd,
        Self::Keystored,
        Self::Statefsd,
        Self::Rngd,
        Self::Timed,
        Self::Windowd,
        Self::Inputd,
        Self::Abilitymgr,
        Self::Gpud,
        Self::Netstackd,
        Self::Metricsd,
        Self::Logd,
        Self::Dsoftbusd,
        Self::Hidrawd,
        Self::Touchd,
        Self::SelftestClient,
        Self::Sessiond,
        Self::Settingsd,
        Self::Pinched,
        Self::Imed,
        Self::ImedOsk,
        Self::Bootctld,
        Self::Blkd,
        Self::Ingressd,
        Self::Socd,
        Self::Xhcid,
        Self::Clipboardd,
        Self::Screencapd,
        Self::Memd,
        Self::Virtionetd,
        Self::Emacd,
        Self::I2cd,
        Self::TimeSyncd,
        Self::Fetchd,
        Self::Sdhostd,
        Self::Wifid,
        Self::Wlansimd,
    ];

    /// Look up a service by its canonical name. Returns None for unknown names.
    pub fn from_name(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"vfsd" => Self::Vfsd,
            b"packagefsd" => Self::Packagefsd,
            b"policyd" => Self::Policyd,
            b"bundlemgrd" => Self::Bundlemgrd,
            b"updated" => Self::Updated,
            b"samgrd" => Self::Samgrd,
            b"execd" => Self::Execd,
            b"keystored" => Self::Keystored,
            b"statefsd" => Self::Statefsd,
            b"rngd" => Self::Rngd,
            b"timed" => Self::Timed,
            b"windowd" => Self::Windowd,
            b"inputd" => Self::Inputd,
            b"abilitymgr" => Self::Abilitymgr,
            b"gpud" => Self::Gpud,
            b"netstackd" => Self::Netstackd,
            b"metricsd" => Self::Metricsd,
            b"logd" => Self::Logd,
            b"dsoftbusd" => Self::Dsoftbusd,
            b"hidrawd" => Self::Hidrawd,
            b"touchd" => Self::Touchd,
            b"selftest-client" => Self::SelftestClient,
            b"sessiond" => Self::Sessiond,
            b"settingsd" => Self::Settingsd,
            b"pinched" => Self::Pinched,
            b"imed" => Self::Imed,
            b"imed-osk" => Self::ImedOsk,
            b"bootctld" => Self::Bootctld,
            b"blkd" => Self::Blkd,
            b"ingressd" => Self::Ingressd,
            b"socd" => Self::Socd,
            b"xhcid" => Self::Xhcid,
            b"clipboardd" => Self::Clipboardd,
            b"screencapd" => Self::Screencapd,
            b"memd" => Self::Memd,
            b"virtionetd" => Self::Virtionetd,
            b"emacd" => Self::Emacd,
            b"i2cd" => Self::I2cd,
            b"time-syncd" => Self::TimeSyncd,
            b"fetchd" => Self::Fetchd,
            b"sdhostd" => Self::Sdhostd,
            b"wifid" => Self::Wifid,
            b"wlansimd" => Self::Wlansimd,
            _ => return None,
        })
    }

    /// Returns the canonical service name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vfsd => "vfsd",
            Self::Packagefsd => "packagefsd",
            Self::Policyd => "policyd",
            Self::Bundlemgrd => "bundlemgrd",
            Self::Updated => "updated",
            Self::Samgrd => "samgrd",
            Self::Execd => "execd",
            Self::Keystored => "keystored",
            Self::Statefsd => "statefsd",
            Self::Rngd => "rngd",
            Self::Timed => "timed",
            Self::Windowd => "windowd",
            Self::Inputd => "inputd",
            Self::Abilitymgr => "abilitymgr",
            Self::Gpud => "gpud",
            Self::Netstackd => "netstackd",
            Self::Metricsd => "metricsd",
            Self::Logd => "logd",
            Self::Dsoftbusd => "dsoftbusd",
            Self::Hidrawd => "hidrawd",
            Self::Touchd => "touchd",
            Self::SelftestClient => "selftest-client",
            Self::Sessiond => "sessiond",
            Self::Settingsd => "settingsd",
            Self::Pinched => "pinched",
            Self::Imed => "imed",
            Self::ImedOsk => "imed-osk",
            Self::Bootctld => "bootctld",
            Self::Blkd => "blkd",
            Self::Ingressd => "ingressd",
            Self::Socd => "socd",
            Self::Xhcid => "xhcid",
            Self::Clipboardd => "clipboardd",
            Self::Screencapd => "screencapd",
            Self::Memd => "memd",
            Self::Virtionetd => "virtionetd",
            Self::Emacd => "emacd",
            Self::I2cd => "i2cd",
            Self::TimeSyncd => "time-syncd",
            Self::Fetchd => "fetchd",
            Self::Sdhostd => "sdhostd",
            Self::Wifid => "wifid",
            Self::Wlansimd => "wlansimd",
        }
    }
}
