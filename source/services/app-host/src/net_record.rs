// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network interface as an app sees it (ADR-0111, TASK-0139): the stack's level
//! (`IF_INFO`, RFC-0105 amendment 2026-12-17) turned into the one record `NetEvent::Changed`
//! carries. Every field is formatted HERE — the DSL shows them and formats nothing — and two
//! levels that show the same are the same record, so a level that only counted its lease down
//! is no event for the app. Pure: the session and the dispatch are `probe/net.rs`.
//!
//! The hardware address is in the record for the screen of the two bundle types that may hold
//! the route (`nexus-sdk-routes`); nothing here or there prints it to a log. The lock screen
//! holds the status right alone (TASK-0139 P3): its record (`Record::of_status`) is built from
//! a `STATUS` word — state, link, medium — and every other field is empty.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (synthetic TEST-NET values, a locally administered address)

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_net::layout::IfStatus;
use nexus_net::wire::{
    if_state, medium, IfInfo, IF_ADMIN_DOWN, IF_CONFIGURED, IF_GATEWAY, IF_LEASED, NO_TIME,
};

/// One interface, as `NetIface` in the DSL (`docs/dev/dsl/services.md`, host events).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) index: u8,
    /// `"ethernet"`, `"wlan"` or `""` (the driver's row does not say).
    pub(crate) medium: &'static str,
    /// The user's switch as the stack holds it.
    pub(crate) enabled: bool,
    /// `"absent"`, `"off"`, `"down"`, `"acquiring"`, `"unverified"` or `"bound"`.
    pub(crate) state: &'static str,
    /// The cable is in (the driver reports a link), whatever the address says.
    pub(crate) link: bool,
    /// `"1000 Mbit/s"`; `""` = unknown or no link.
    pub(crate) speed: String,
    /// `"a.b.c.d/p"` or `""`.
    pub(crate) address: String,
    pub(crate) gateway: String,
    /// `"a, b"` or `""`.
    pub(crate) dns: String,
    /// `"dhcp"`, `"declared"` or `""`.
    pub(crate) source: &'static str,
    /// The lease's end as the screen shows it; `""` when there is no lease or no wall time.
    pub(crate) lease_until: String,
    pub(crate) mac: String,
}

impl Record {
    /// No interface to report: the stack is gone, or this app's session gave way.
    pub(crate) fn absent() -> Self {
        Self {
            index: 0,
            medium: "",
            enabled: true,
            state: "absent",
            link: false,
            speed: String::new(),
            address: String::new(),
            gateway: String::new(),
            dns: String::new(),
            source: "",
            lease_until: String::new(),
            mac: String::new(),
        }
    }

    /// The record of `info`. `lease_until` is shown only beside a leased address.
    ///
    /// Switched off or without its link the stack HOLDS the address it had (the unit parked, to
    /// confirm it again at the next up) — an address no traffic uses: the record shows none of
    /// it, nor the lease, nor a speed (board 2026-12-20: switched off, the page kept showing every
    /// address of the last lease). What does not change with the switch — the hardware address
    /// — stays.
    pub(crate) fn of(info: &IfInfo, lease_until: String) -> Self {
        let off = info.flags & IF_ADMIN_DOWN != 0;
        let up = !off
            && matches!(info.state, if_state::ACQUIRING | if_state::UNVERIFIED | if_state::BOUND);
        let configured = up && info.flags & IF_CONFIGURED != 0;
        let leased = configured && info.flags & IF_LEASED != 0;
        let state = match info.state {
            if_state::DOWN | if_state::ACQUIRING | if_state::UNVERIFIED | if_state::BOUND
                if off =>
            {
                "off"
            }
            if_state::DOWN => "down",
            if_state::ACQUIRING => "acquiring",
            if_state::UNVERIFIED => "unverified",
            if_state::BOUND => "bound",
            _ => "absent",
        };
        let mut dns = String::new();
        for server in info.dns.iter().filter(|s| configured && **s != [0; 4]) {
            if !dns.is_empty() {
                dns.push_str(", ");
            }
            dns.push_str(&dotted(*server));
        }
        Self {
            index: info.ifindex,
            medium: medium_word(info.medium),
            enabled: !off,
            state,
            link: info.link_up(),
            speed: if !off && info.link_up() && info.mbit() != 0 {
                format!("{} Mbit/s", info.mbit())
            } else {
                String::new()
            },
            address: if configured {
                format!("{}/{}", dotted(info.addr), info.prefix)
            } else {
                String::new()
            },
            gateway: if configured && info.flags & IF_GATEWAY != 0 {
                dotted(info.gateway)
            } else {
                String::new()
            },
            dns,
            source: match (configured, leased) {
                (false, _) => "",
                (true, true) => "dhcp",
                (true, false) => "declared",
            },
            lease_until: if leased { lease_until } else { String::new() },
            mac: if info.mac == [0; 6] { String::new() } else { colon_hex(info.mac) },
        }
    }

    /// The record of an interface as a STATUS session hears it (TASK-0139 P3, the lock screen):
    /// the index, the medium, whether the link is up and whether an address is in use — as the
    /// state word a full record would carry. Every other field is empty: the stack sent this
    /// process no address, no hardware address, no server and no lease, and no switch
    /// (`enabled` stays the default; an interface switched off reads `"down"`).
    pub(crate) fn of_status(status: &IfStatus) -> Self {
        let state = match (status.present, status.link, status.addressed) {
            (false, ..) => "absent",
            (true, false, _) => "down",
            (true, true, false) => "acquiring",
            (true, true, true) => "bound",
        };
        Self {
            index: status.ifindex,
            medium: medium_word(status.medium),
            state,
            link: status.present && status.link,
            ..Self::absent()
        }
    }
}

/// The wire's medium as the record names it.
fn medium_word(medium: u8) -> &'static str {
    match medium {
        medium::ETHERNET => "ethernet",
        medium::WLAN => "wlan",
        _ => "",
    }
}

/// The records a screen shows: those of the interfaces that are there (a machine without a radio
/// has no row for one), or the one absent record when none is.
pub(crate) fn shown(mut records: Vec<Record>) -> Vec<Record> {
    records.retain(|record| record.state != "absent");
    if records.is_empty() {
        records.push(Record::absent());
    }
    records
}

/// A status session's records as its screen gets them: those with a link first, each group in
/// the order of the interfaces' numbers (the cable before the radio). The lock screen's bar
/// draws ONE glyph and its DSL folds no list: it takes the first record.
pub(crate) fn link_first(mut records: Vec<Record>) -> Vec<Record> {
    records.sort_by_key(|record| (!record.link, record.index));
    records
}

/// Seconds until the lease ends, when the address is a lease whose end the stack knows.
pub(crate) fn lease_left_s(info: &IfInfo) -> Option<u32> {
    let leased = info.flags & IF_CONFIGURED != 0 && info.flags & IF_LEASED != 0;
    (leased && info.expiry_s != NO_TIME).then_some(info.expiry_s)
}

/// Whether a lease that ends in `left_s` seconds is named by its time of day (within a day)
/// or by its date.
pub(crate) fn ends_today(left_s: u32) -> bool {
    left_s < 24 * 60 * 60
}

fn dotted(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

fn colon_hex(m: [u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lease on the documentation network (RFC 5737), a locally administered address.
    fn leased() -> IfInfo {
        IfInfo {
            link: 1 | (1000 << 8),
            mac: [0x02, 0, 0, 0, 0, 0x01],
            prefix: 24,
            flags: IF_CONFIGURED | IF_LEASED | IF_GATEWAY,
            addr: [192, 0, 2, 10],
            gateway: [192, 0, 2, 1],
            dns: [[192, 0, 2, 53], [198, 51, 100, 53]],
            state: if_state::BOUND,
            medium: medium::ETHERNET,
            config: 3,
            lease_server: [192, 0, 2, 1],
            t1_s: 1800,
            expiry_s: 3600,
            ..IfInfo::default()
        }
    }

    #[test]
    fn a_lease_shows_address_gateway_servers_and_its_end() {
        let r = Record::of(&leased(), String::from("14:05"));
        assert_eq!((r.medium, r.state, r.enabled, r.link), ("ethernet", "bound", true, true));
        assert_eq!(r.speed, "1000 Mbit/s");
        assert_eq!(r.address, "192.0.2.10/24");
        assert_eq!(r.gateway, "192.0.2.1");
        assert_eq!(r.dns, "192.0.2.53, 198.51.100.53");
        assert_eq!((r.source, r.lease_until.as_str()), ("dhcp", "14:05"));
        assert_eq!(r.mac, "02:00:00:00:00:01");
        assert_eq!(lease_left_s(&leased()), Some(3600));
    }

    #[test]
    fn a_declared_address_has_no_lease_time() {
        let mut info = leased();
        info.flags = IF_CONFIGURED;
        info.expiry_s = NO_TIME;
        info.dns = [[192, 0, 2, 53], [0; 4]];
        let r = Record::of(&info, String::from("14:05"));
        assert_eq!((r.source, r.lease_until.as_str()), ("declared", ""));
        assert_eq!((r.gateway.as_str(), r.dns.as_str()), ("", "192.0.2.53"));
        assert_eq!(lease_left_s(&info), None);
    }

    #[test]
    fn a_lease_ends_today_within_a_day_and_on_a_date_beyond() {
        assert!(ends_today(86_399));
        assert!(!ends_today(86_400));
    }

    #[test]
    fn the_switch_off_reads_as_off_whatever_the_link_says() {
        let mut info = leased();
        info.flags |= IF_ADMIN_DOWN;
        info.state = if_state::DOWN;
        let r = Record::of(&info, String::new());
        assert_eq!((r.state, r.enabled), ("off", false));
        // Switched off, the held lease is no address in use: only the hardware address stays —
        // with the link still up as well.
        for state in [if_state::DOWN, if_state::BOUND] {
            info.state = state;
            let r = Record::of(&info, String::from("14:05"));
            assert!(r.address.is_empty() && r.gateway.is_empty() && r.dns.is_empty(), "{r:?}");
            assert!(r.source.is_empty() && r.lease_until.is_empty() && r.speed.is_empty(), "{r:?}");
            assert_eq!(r.mac, "02:00:00:00:00:01");
        }
        // An interface that is not there is absent, switched off or not.
        info.state = if_state::ABSENT;
        assert_eq!(Record::of(&info, String::new()).state, "absent");
    }

    #[test]
    fn no_link_has_no_speed_and_no_address_has_no_fields() {
        let info = IfInfo {
            link: 1000 << 8,
            mac: [0x02, 0, 0, 0, 0, 0x01],
            state: if_state::DOWN,
            medium: medium::ETHERNET,
            expiry_s: NO_TIME,
            t1_s: NO_TIME,
            ..IfInfo::default()
        };
        let r = Record::of(&info, String::from("14:05"));
        assert_eq!((r.state, r.link, r.source), ("down", false, ""));
        assert!(r.speed.is_empty(), "a speed is shown only while the link is up");
        assert!(r.address.is_empty() && r.gateway.is_empty() && r.dns.is_empty());
        assert!(r.lease_until.is_empty());
    }

    /// The cable pulled: the stack holds the lease for the next link, the screen shows no
    /// address of it; the cable back, the confirmed address is shown again.
    #[test]
    fn a_held_address_without_link_is_not_shown() {
        let mut info = leased();
        info.link = 0;
        info.state = if_state::DOWN;
        let r = Record::of(&info, String::from("14:05"));
        assert_eq!((r.state, r.link), ("down", false));
        assert!(r.address.is_empty() && r.gateway.is_empty() && r.dns.is_empty(), "{r:?}");
        assert!(r.source.is_empty() && r.lease_until.is_empty(), "{r:?}");
        assert_eq!(r.mac, "02:00:00:00:00:01");
        info.state = if_state::UNVERIFIED;
        assert_eq!(Record::of(&info, String::new()).address, "192.0.2.10/24");
    }

    /// The level counts its lease down and moves its counter; what the screen shows did not
    /// change, so the app hears nothing.
    #[test]
    fn a_level_that_only_counted_down_is_the_same_record() {
        let a = Record::of(&leased(), String::from("14:05"));
        let mut later = leased();
        later.expiry_s = 3000;
        later.t1_s = 1200;
        assert_eq!(a, Record::of(&later, String::from("14:05")));
        // A real change is one.
        later.link = 0;
        assert_ne!(a, Record::of(&later, String::from("14:05")));
    }

    /// An interface nobody drives has no row; two that are there have two; none at all says so.
    #[test]
    fn only_interfaces_that_are_there_are_shown() {
        let mut radio = leased();
        (radio.ifindex, radio.medium) = (1, medium::WLAN);
        let of = |info: &IfInfo| Record::of(info, String::new());
        let both = shown(alloc::vec![of(&leased()), of(&radio)]);
        let media: Vec<_> = both.iter().map(|r| (r.index, r.medium)).collect();
        assert_eq!(media, [(0, "ethernet"), (1, "wlan")]);
        assert_eq!(shown(alloc::vec![of(&leased()), of(&IfInfo::default())]).len(), 1);
        assert_eq!(shown(alloc::vec![of(&IfInfo::default())]), [Record::absent()]);
        assert_eq!(shown(Vec::new()), [Record::absent()]);
    }

    /// The lock screen's record: the state word and the medium, and not one field that names
    /// the machine or its network — whatever the status says.
    #[test]
    fn a_status_record_has_a_state_and_a_medium_and_no_other_field() {
        let word = |present, link, addressed, medium| IfStatus {
            ifindex: 1,
            present,
            link,
            addressed,
            medium,
        };
        let states = [
            (word(true, true, true, medium::WLAN), "bound", true),
            (word(true, true, false, medium::WLAN), "acquiring", true),
            (word(true, false, false, medium::WLAN), "down", false),
            // An address without a link is no address in use.
            (word(true, false, true, medium::WLAN), "down", false),
            (word(false, true, true, medium::NOT_SAID), "absent", false),
        ];
        for (status, state, link) in states {
            let r = Record::of_status(&status);
            assert_eq!((r.index, r.state, r.link, r.enabled), (1, state, link, true), "{status:?}");
            let named = [&r.speed, &r.address, &r.gateway, &r.dns, &r.lease_until, &r.mac];
            assert!(named.iter().all(|field| field.is_empty()) && r.source.is_empty(), "{r:?}");
        }
        assert_eq!(Record::of_status(&word(true, true, true, medium::ETHERNET)).medium, "ethernet");
        assert_eq!(Record::of_status(&word(true, true, true, medium::WLAN)).medium, "wlan");
        // An interface that is not there has no row, as in a full session.
        let absent = Record::of_status(&word(false, false, false, medium::NOT_SAID));
        assert_eq!(shown(alloc::vec![absent]), [Record::absent()]);
    }

    /// The bar draws the first record: the interface with a link leads, the cable before the
    /// radio when both have one, and the order of the numbers when none has.
    #[test]
    fn a_status_session_s_records_lead_with_the_link() {
        let of = |ifindex, link, medium| {
            Record::of_status(&IfStatus { ifindex, present: true, link, addressed: link, medium })
        };
        let lead = |cable, radio| {
            let records = alloc::vec![of(0, cable, medium::ETHERNET), of(1, radio, medium::WLAN)];
            let first = link_first(shown(records)).remove(0);
            (first.medium, first.link)
        };
        assert_eq!(lead(true, true), ("ethernet", true));
        assert_eq!(lead(false, true), ("wlan", true));
        assert_eq!(lead(true, false), ("ethernet", true));
        assert_eq!(lead(false, false), ("ethernet", false));
    }

    #[test]
    fn a_gone_stack_is_an_absent_interface_without_a_medium() {
        let r = Record::absent();
        assert_eq!((r.state, r.medium), ("absent", ""));
        assert_eq!(Record::of(&IfInfo::default(), String::new()).state, "absent");
        assert!(Record::of(&IfInfo::default(), String::new()).mac.is_empty());
    }
}
