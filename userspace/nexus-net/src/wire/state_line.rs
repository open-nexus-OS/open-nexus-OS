// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the stack's state line (RFC-0105 amendment 2026-12-17) — one interface's level as a
//! console line, `net: state if=… medium=… admin=… link=… mbit=… state=… addr=… prefix=… gw=…
//! dns=… ntp=… lease_s=…`. ONE writer (netstackd prints [`StateLine`]'s `Display`) and ONE
//! parser (`nx net status` reads a run log), both made from the same [`IfInfo`] the Settings
//! page shows. Classes and counts only: no address, no MAC, no server ever enters the line.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trip, the golden line, every reject)

use core::fmt;

use super::reply::{
    if_state, medium, IfInfo, IF_ADMIN_DOWN, IF_CONFIGURED, IF_GATEWAY, IF_LEASED, NO_TIME,
};

/// What every state line starts with.
pub const STATE_LINE_PREFIX: &str = "net: state ";

/// The user's switch as the stack holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admin {
    On,
    Off,
    /// The stack still waits for the preference (nothing was sent yet).
    Held,
}

/// Where the interface's address came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrSource {
    None,
    Dhcp,
    Declared,
}

/// One interface's level without a value that identifies the device or its network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateLine {
    pub ifindex: u8,
    /// One of [`medium`].
    pub medium: u8,
    pub admin: Admin,
    pub link_up: bool,
    pub mbit: u32,
    /// One of [`if_state`].
    pub state: u8,
    pub addr: AddrSource,
    pub prefix: u8,
    pub gateway: bool,
    pub dns: u8,
    pub ntp: u8,
    /// Seconds to the lease's end, when there is one.
    pub lease_s: Option<u32>,
}

impl IfInfo {
    /// This level as a state line. `held`: the admin-down flag stands for "still waiting for the
    /// preference", not for the user's "off".
    pub fn state_line(&self, held: bool) -> StateLine {
        let configured = self.flags & IF_CONFIGURED != 0;
        let set = |servers: &[[u8; 4]; 2]| servers.iter().filter(|s| **s != [0; 4]).count() as u8;
        StateLine {
            ifindex: self.ifindex,
            medium: self.medium,
            admin: match (self.flags & IF_ADMIN_DOWN != 0, held) {
                (false, _) => Admin::On,
                (true, false) => Admin::Off,
                (true, true) => Admin::Held,
            },
            link_up: self.link_up(),
            mbit: self.mbit(),
            state: self.state,
            addr: match (configured, self.flags & IF_LEASED != 0) {
                (false, _) => AddrSource::None,
                (true, true) => AddrSource::Dhcp,
                (true, false) => AddrSource::Declared,
            },
            prefix: if configured { self.prefix } else { 0 },
            gateway: configured && self.flags & IF_GATEWAY != 0,
            dns: set(&self.dns),
            ntp: set(&self.ntp),
            lease_s: (configured && self.expiry_s != NO_TIME).then_some(self.expiry_s),
        }
    }
}

/// The word a state is printed as; an unknown value prints as `absent`.
pub fn state_name(state: u8) -> &'static str {
    match state {
        if_state::DOWN => "down",
        if_state::ACQUIRING => "acquiring",
        if_state::UNVERIFIED => "unverified",
        if_state::BOUND => "bound",
        _ => "absent",
    }
}

fn state_of(name: &str) -> Option<u8> {
    Some(match name {
        "absent" => if_state::ABSENT,
        "down" => if_state::DOWN,
        "acquiring" => if_state::ACQUIRING,
        "unverified" => if_state::UNVERIFIED,
        "bound" => if_state::BOUND,
        _ => return None,
    })
}

/// The word a medium is printed as.
pub fn medium_name(value: u8) -> &'static str {
    match value {
        medium::ETHERNET => "eth",
        medium::WLAN => "wlan",
        _ => "-",
    }
}

impl fmt::Display for StateLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let admin = match self.admin {
            Admin::On => "on",
            Admin::Off => "off",
            Admin::Held => "held",
        };
        let addr = match self.addr {
            AddrSource::None => "none",
            AddrSource::Dhcp => "dhcp",
            AddrSource::Declared => "declared",
        };
        write!(
            f,
            "{STATE_LINE_PREFIX}if={} medium={} admin={admin} link={} mbit={} state={} addr={addr} \
             prefix={} gw={} dns={} ntp={} lease_s=",
            self.ifindex,
            medium_name(self.medium),
            if self.link_up { "up" } else { "down" },
            self.mbit,
            state_name(self.state),
            self.prefix,
            u8::from(self.gateway),
            self.dns,
            self.ntp,
        )?;
        match self.lease_s {
            Some(seconds) => write!(f, "{seconds}"),
            None => f.write_str("-"),
        }
    }
}

impl StateLine {
    /// A state line back into its fields. Every field exactly once, none unknown; anything else
    /// is not a state line (`None`).
    pub fn parse(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix(STATE_LINE_PREFIX)?;
        let mut out = StateLine {
            ifindex: 0,
            medium: medium::NOT_SAID,
            admin: Admin::On,
            link_up: false,
            mbit: 0,
            state: if_state::ABSENT,
            addr: AddrSource::None,
            prefix: 0,
            gateway: false,
            dns: 0,
            ntp: 0,
            lease_s: None,
        };
        let mut seen = 0u16;
        for token in rest.split_ascii_whitespace() {
            let (key, value) = token.split_once('=')?;
            let bit = match key {
                "if" => {
                    out.ifindex = value.parse().ok()?;
                    0
                }
                "medium" => {
                    out.medium = match value {
                        "eth" => medium::ETHERNET,
                        "wlan" => medium::WLAN,
                        "-" => medium::NOT_SAID,
                        _ => return None,
                    };
                    1
                }
                "admin" => {
                    out.admin = match value {
                        "on" => Admin::On,
                        "off" => Admin::Off,
                        "held" => Admin::Held,
                        _ => return None,
                    };
                    2
                }
                "link" => {
                    out.link_up = match value {
                        "up" => true,
                        "down" => false,
                        _ => return None,
                    };
                    3
                }
                "mbit" => {
                    out.mbit = value.parse().ok()?;
                    4
                }
                "state" => {
                    out.state = state_of(value)?;
                    5
                }
                "addr" => {
                    out.addr = match value {
                        "none" => AddrSource::None,
                        "dhcp" => AddrSource::Dhcp,
                        "declared" => AddrSource::Declared,
                        _ => return None,
                    };
                    6
                }
                "prefix" => {
                    out.prefix = value.parse().ok().filter(|p: &u8| *p <= 32)?;
                    7
                }
                "gw" => {
                    out.gateway = match value {
                        "1" => true,
                        "0" => false,
                        _ => return None,
                    };
                    8
                }
                "dns" => {
                    out.dns = value.parse().ok().filter(|n: &u8| *n <= 2)?;
                    9
                }
                "ntp" => {
                    out.ntp = value.parse().ok().filter(|n: &u8| *n <= 2)?;
                    10
                }
                "lease_s" => {
                    out.lease_s = if value == "-" { None } else { Some(value.parse().ok()?) };
                    11
                }
                _ => return None,
            };
            if seen & (1 << bit) != 0 {
                return None;
            }
            seen |= 1 << bit;
        }
        (seen == (1 << 12) - 1).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    /// Synthetic values (TEST-NET-1, a locally administered MAC).
    fn bound() -> IfInfo {
        IfInfo {
            link: 1 | (1000 << 8),
            mac: [0x02, 0, 0, 0x12, 0x34, 0x56],
            prefix: 24,
            flags: IF_CONFIGURED | IF_LEASED | IF_GATEWAY,
            addr: [192, 0, 2, 15],
            gateway: [192, 0, 2, 2],
            dns: [[192, 0, 2, 3], [0; 4]],
            ntp: [[192, 0, 2, 2], [192, 0, 2, 4]],
            state: if_state::BOUND,
            ifindex: 0,
            ifaces: 1,
            medium: medium::ETHERNET,
            config: 3,
            lease_server: [192, 0, 2, 2],
            t1_s: 1_800,
            expiry_s: 3_600,
        }
    }

    #[test]
    fn the_line_of_a_bound_lease_is_the_golden_and_parses_back() {
        let line = bound().state_line(false);
        let text = line.to_string();
        assert_eq!(
            text,
            "net: state if=0 medium=eth admin=on link=up mbit=1000 state=bound addr=dhcp \
             prefix=24 gw=1 dns=1 ntp=2 lease_s=3600"
        );
        assert_eq!(StateLine::parse(&text), Some(line));
    }

    #[test]
    fn the_line_carries_no_address_no_mac_and_no_server() {
        let text = bound().state_line(false).to_string();
        for part in ["192", "0.2", "02:", "12", "34", "56"] {
            // `12`/`34`/`56` are the MAC's last bytes; the line's own numbers are 0, 1, 2, 24,
            // 1000 and 3600.
            assert!(!text.contains(part), "{part} in {text}");
        }
    }

    #[test]
    fn every_class_round_trips() {
        let mut held = IfInfo { flags: IF_ADMIN_DOWN, ifaces: 1, ..IfInfo::default() };
        held.state = if_state::DOWN;
        held.medium = medium::WLAN;
        let waiting = held.state_line(true);
        assert_eq!(waiting.admin, Admin::Held);
        assert_eq!(StateLine::parse(&waiting.to_string()), Some(waiting));
        let off = held.state_line(false);
        assert_eq!(off.admin, Admin::Off);
        assert_eq!(StateLine::parse(&off.to_string()), Some(off));

        let declared = IfInfo { flags: IF_CONFIGURED, expiry_s: NO_TIME, ..bound() };
        let line = declared.state_line(false);
        assert_eq!((line.addr, line.lease_s, line.gateway), (AddrSource::Declared, None, false));
        assert_eq!(StateLine::parse(&line.to_string()), Some(line));

        for state in 0..=if_state::BOUND {
            let line = IfInfo { state, ..IfInfo::default() }.state_line(false);
            assert_eq!(StateLine::parse(&line.to_string()), Some(line));
        }
    }

    #[test]
    fn an_interface_without_an_address_says_nothing_about_one() {
        // A stale prefix or expiry under a cleared CONFIGURED flag never reaches the line.
        let line = IfInfo { flags: IF_GATEWAY, prefix: 24, expiry_s: 60, ..IfInfo::default() }
            .state_line(false);
        assert_eq!(
            (line.addr, line.prefix, line.gateway, line.lease_s),
            (AddrSource::None, 0, false, None)
        );
    }

    #[test]
    fn test_reject_state_line_with_an_unknown_field() {
        let good = bound().state_line(false).to_string();
        assert!(StateLine::parse(&good).is_some());
        let mut extra = good.clone();
        extra.push_str(" mac=02:00:00:00:00:01");
        assert_eq!(StateLine::parse(&extra), None);
    }

    #[test]
    fn test_reject_state_line_that_is_incomplete_doubled_or_out_of_range() {
        let good = bound().state_line(false).to_string();
        assert_eq!(StateLine::parse(good.trim_end_matches("lease_s=3600").trim_end()), None);
        assert_eq!(StateLine::parse(&good.replace("gw=1", "gw=1 gw=1")), None);
        assert_eq!(StateLine::parse(&good.replace("state=bound", "state=fine")), None);
        assert_eq!(StateLine::parse(&good.replace("prefix=24", "prefix=33")), None);
        assert_eq!(StateLine::parse(&good.replace("dns=1", "dns=3")), None);
        assert_eq!(StateLine::parse(&good.replace("admin=on", "admin=maybe")), None);
        assert_eq!(StateLine::parse("net: link up"), None);
        assert_eq!(StateLine::parse(""), None);
    }
}
