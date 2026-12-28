// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the machine's radio as an app sees it (RFC-0136, TASK-0378): the driver's state record
//! turned into what `WlanEvent::RadioChanged` carries. As with the network's record (`net_record.rs`)
//! every word and every order is made HERE, and two records that show the same are the same, so a
//! signal that only trembled is no event for the app.
//!
//! A network's name is bytes somebody in reach chose. It is shown as text without what would steer
//! the line it stands in, and it is named back by an id that carries the bytes themselves: what the
//! user picks is the network that was heard, whatever its name looks like. Neither goes to a log.
//! OWNERS: @runtime @ui
//! STATUS: Experimental (TASK-0378)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (made-up names)

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Reverse;
use core::fmt::Write as _;

use nexus_wlan::record::{security_number, security_of, Failure, Radio, Record, Seen, State};
use nexus_wlan::scan::Security;

/// Longest name in bytes.
const NAME_MAX: usize = 32;

/// A network in reach, as `WlanNet` in the DSL.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NetRow {
    /// What the page names it by, and the row's stable key ([`which`]).
    pub(crate) id: String,
    pub(crate) name: String,
    /// `"open"`, `"wpa2"`, `"wpa3"`, or `""` = listed, and no way we join it.
    pub(crate) security: &'static str,
    /// Its strength as a symbol of the theme: `"wifi"`, `"wifi.2"` or `"wifi.1"`.
    pub(crate) icon: &'static str,
    /// `"2.4 GHz"` or `"5 GHz"`.
    pub(crate) band: &'static str,
    pub(crate) known: bool,
    pub(crate) joined: bool,
    pub(crate) auto: bool,
}

/// What the screen shows of the radio (`docs/dev/dsl/runtime.md`, host events). Without `Debug`: it
/// holds names.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    /// `"absent"` (this machine has no radio, or its driver is gone), `"off"` or `"on"`.
    pub(crate) radio: &'static str,
    /// `"idle"`, `"scanning"`, `"joining"`, `"joined"` or `"failed"`.
    pub(crate) status: &'static str,
    /// Why the last attempt failed; `""` = it did not.
    pub(crate) error: &'static str,
    /// The joined network's name; `""` = none, or it is not in the list.
    pub(crate) name: String,
    /// Its strength as a [`NetRow::icon`]; `""` = none joined.
    pub(crate) icon: &'static str,
    /// The joined one first, then the known ones, then by strength.
    pub(crate) networks: Vec<NetRow>,
}

impl Shown {
    /// A machine without a radio, as far as this app knows.
    pub(crate) const fn absent() -> Self {
        Self {
            radio: "absent",
            status: "idle",
            error: "",
            name: String::new(),
            icon: "",
            networks: Vec::new(),
        }
    }

    pub(crate) fn of(record: &Record) -> Self {
        if record.radio == Radio::Absent {
            return Self::absent();
        }
        let mut heard: Vec<&Seen> = record.networks.iter().collect();
        heard.sort_by(|a, b| {
            let rank = |s: &Seen| (Reverse(s.joined), Reverse(s.known), Reverse(arcs(s.signal)));
            let kind = |s: &Seen| security_number(s.security);
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
                .then_with(|| kind(a).cmp(&kind(b)))
        });
        let joined = record.state == State::Joined;
        let of = record.joined.and_then(|at| record.networks.get(usize::from(at)));
        Self {
            radio: if record.radio == Radio::On { "on" } else { "off" },
            status: match record.state {
                State::Idle => "idle",
                State::Scanning => "scanning",
                State::Joining => "joining",
                State::Joined => "joined",
                State::Failed => "failed",
            },
            error: match record.error {
                Failure::None => "",
                Failure::WrongKey => "wrong-key",
                Failure::NotInReach => "not-in-reach",
                Failure::Refused => "refused",
                Failure::Timeout => "timeout",
                Failure::Unsupported => "unsupported",
                Failure::Rules => "rules",
            },
            name: of.map_or_else(String::new, |seen| text(seen.name.as_bytes())),
            icon: if joined { icon(record.signal) } else { "" },
            networks: heard.into_iter().map(row).collect(),
        }
    }
}

fn row(seen: &Seen) -> NetRow {
    NetRow {
        id: id(seen.security, seen.name.as_bytes()),
        name: text(seen.name.as_bytes()),
        security: match seen.security {
            Security::Open => "open",
            Security::Passphrase => "wpa2",
            Security::Sae => "wpa3",
            Security::Unsupported => "",
        },
        icon: icon(seen.signal),
        band: if seen.five { "5 GHz" } else { "2.4 GHz" },
        known: seen.known,
        joined: seen.joined,
        auto: seen.auto,
    }
}

/// The arcs a signal in dBm fills, 1..=3.
fn arcs(dbm: i8) -> u8 {
    match dbm {
        -62..=i8::MAX => 3,
        -74..=-63 => 2,
        _ => 1,
    }
}

/// The theme's symbol with that many arcs.
fn icon(dbm: i8) -> &'static str {
    match arcs(dbm) {
        3 => "wifi",
        2 => "wifi.2",
        _ => "wifi.1",
    }
}

/// A name as text: what is no text, and what would steer the line it stands in (controls, marks of
/// direction, characters without width), is the replacement character.
pub(crate) fn text(name: &[u8]) -> String {
    let steers = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let shown = String::from_utf8_lossy(name);
    shown.chars().map(|c| if steers(c) { char::REPLACEMENT_CHARACTER } else { c }).collect()
}

/// The id of a network: its kind of security and its name, in hexadecimal digits.
fn id(security: Security, name: &[u8]) -> String {
    let mut id = String::with_capacity(2 * (1 + name.len()));
    let _ = write!(id, "{:02x}", security_number(security));
    for byte in name {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// The network an id names: the number of its kind of security and its name's bytes. `None` for a
/// text no record had: another length, another digit, a kind that is none.
pub(crate) fn which(id: &str) -> Option<(u8, Vec<u8>)> {
    let (pairs, rest) = id.as_bytes().as_chunks::<2>();
    if !rest.is_empty() || !(2..=1 + NAME_MAX).contains(&pairs.len()) {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).filter(|_| !c.is_ascii_uppercase());
    let mut bytes = pairs.iter().map(|[high, low]| {
        Some(u8::try_from(digit(*high)? * 16 + digit(*low)?).unwrap_or_default())
    });
    let security = bytes.next()??;
    security_of(security).filter(|s| *s != Security::Unsupported)?;
    Some((security, bytes.collect::<Option<Vec<u8>>>()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_wlan::addr::Name;

    fn seen(name: &[u8], signal: i8, security: Security) -> Seen {
        Seen {
            name: Name::new(name).unwrap(),
            signal,
            security,
            known: false,
            joined: false,
            auto: false,
            five: false,
        }
    }

    fn on(networks: Vec<Seen>) -> Record {
        Record { radio: Radio::On, networks, ..Record::default() }
    }

    #[test]
    fn the_joined_one_is_first_then_the_known_then_the_strong() {
        let mut record = on(alloc::vec![
            seen(b"Weak", -90, Security::Open),
            seen(b"Strong", -40, Security::Passphrase),
            Seen { known: true, auto: true, ..seen(b"Known", -80, Security::Passphrase) },
            Seen { known: true, joined: true, five: true, ..seen(b"Mine", -70, Security::Sae) },
        ]);
        (record.state, record.joined) = (State::Joined, Some(3));
        record.signal = -55;
        let shown = Shown::of(&record);
        let names: Vec<&str> = shown.networks.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Mine", "Known", "Strong", "Weak"]);
        let kinds: Vec<_> = shown.networks.iter().map(|n| (n.security, n.icon)).collect();
        assert_eq!(
            kinds,
            [("wpa3", "wifi.2"), ("wpa2", "wifi.1"), ("wpa2", "wifi"), ("open", "wifi.1")]
        );
        assert_eq!((shown.radio, shown.status, shown.error), ("on", "joined", ""));
        assert_eq!((shown.name.as_str(), shown.icon), ("Mine", "wifi"));
        assert_eq!((shown.networks[0].band, shown.networks[1].band), ("5 GHz", "2.4 GHz"));
    }

    #[test]
    fn no_radio_and_a_radio_switched_off_are_two_things() {
        assert!(Shown::of(&Record::default()) == Shown::absent());
        let off = Shown::of(&Record { radio: Radio::Off, ..Record::default() });
        assert!(off.radio == "off" && off.networks.is_empty());
    }

    /// What only trembled shows the same: no event for the app.
    #[test]
    fn a_signal_within_its_arcs_is_the_same_record() {
        let at = |signal| Shown::of(&on(alloc::vec![seen(b"Net", signal, Security::Open)]));
        assert!(at(-50) == at(-55));
        assert!(at(-50) != at(-70));
    }

    #[test]
    fn a_failed_attempt_says_why_and_shows_no_signal() {
        let mut record = on(Vec::new());
        (record.state, record.error, record.signal) = (State::Failed, Failure::WrongKey, -40);
        let shown = Shown::of(&record);
        assert_eq!((shown.status, shown.error, shown.icon), ("failed", "wrong-key", ""));
    }

    #[test]
    fn an_id_names_the_bytes_that_were_heard() {
        for name in [&b"Net"[..], b"\xff\x00\x80", &[b'a'; NAME_MAX]] {
            for security in [Security::Open, Security::Passphrase, Security::Sae] {
                let named = which(&id(security, name)).unwrap();
                assert_eq!((named.0, named.1.as_slice()), (security_number(security), name));
            }
        }
    }

    /// Two networks that look the same are two rows, each named by its own bytes.
    #[test]
    fn names_that_look_alike_stay_two_networks() {
        let shown = Shown::of(&on(alloc::vec![
            seen(b"a\x01", -50, Security::Open),
            seen(b"a\x02", -50, Security::Open),
        ]));
        let [a, b] = &shown.networks[..] else { panic!("two rows") };
        assert_eq!(a.name, b.name);
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn test_reject_a_name_that_steers_its_line() {
        let shown = text("a\u{202e}b\u{200b}c\nd".as_bytes());
        assert_eq!(shown, "a\u{fffd}b\u{fffd}c\u{fffd}d");
        assert_eq!(text(b"\xff"), "\u{fffd}");
    }

    #[test]
    fn test_reject_an_id_no_record_had() {
        let long = id(Security::Open, &[b'a'; NAME_MAX + 1]);
        for bad in ["", "02", "024", "02zz", "02AB", "0061", "0961", long.as_str()] {
            assert!(which(bad).is_none(), "{bad}");
        }
    }
}
