// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The radio's event as app-host raises it (`WlanEvent::RadioChanged`, `probe/net/wlan.rs`): made-up
// networks in the record shape of the device — only the symbols the program interned, sorted by
// symbol id.

use nexus_dsl_runtime::Value;

/// A network in reach.
#[derive(Clone, Copy)]
pub struct Net {
    pub id: &'static str,
    pub name: &'static str,
    pub security: &'static str,
    pub known: bool,
    pub joined: bool,
    pub auto: bool,
}

/// What the radio says of itself.
#[derive(Clone, Copy)]
pub struct Radio {
    pub radio: &'static str,
    pub status: &'static str,
    pub error: &'static str,
    /// The joined network's name.
    pub name: &'static str,
}

const NEW: Net =
    Net { id: "", name: "", security: "wpa2", known: false, joined: false, auto: false };
pub const HARBOUR: Net =
    Net { id: "01", name: "Harbour", known: true, joined: true, auto: true, ..NEW };
pub const LIGHTHOUSE: Net = Net { id: "02", name: "Lighthouse", known: true, ..NEW };
pub const PIER: Net = Net { id: "03", name: "Old Pier", security: "open", ..NEW };
pub const GULL: Net = Net { id: "04", name: "Gull", ..NEW };
pub const ATTIC: Net = Net { id: "05", name: "Attic", security: "", ..NEW };

pub const JOINED: Radio = Radio { radio: "on", status: "joined", error: "", name: "Harbour" };
pub const IDLE: Radio = Radio { radio: "on", status: "idle", error: "", name: "" };
pub const OFF: Radio = Radio { radio: "off", ..IDLE };
pub const ABSENT: Radio = Radio { radio: "absent", ..IDLE };

/// One of each: joined, known, open, new and secured, of a kind we cannot join.
pub const STREET: [Net; 5] = [HARBOUR, LIGHTHOUSE, PIER, GULL, ATTIC];

fn text(s: &str) -> Value {
    Value::Str(s.to_string())
}

/// A record as the device builds one.
pub fn record(symbols: &[String], fields: &[(&str, Value)]) -> Value {
    let mut known: Vec<(u32, Value)> = fields
        .iter()
        .filter_map(|(name, value)| {
            let symbol = symbols.iter().position(|s| s == name)?;
            Some((symbol as u32, value.clone()))
        })
        .collect();
    known.sort_by_key(|(symbol, _)| *symbol);
    Value::Record(known)
}

/// The payload of `RadioChanged`.
pub fn payload(symbols: &[String], radio: Radio, nets: &[Net]) -> Vec<Value> {
    let nets = nets.iter().map(|n| {
        record(
            symbols,
            &[
                ("id", text(n.id)),
                ("name", text(n.name)),
                ("security", text(n.security)),
                ("icon", text("wifi.2")),
                ("band", text("5 GHz")),
                ("known", Value::Bool(n.known)),
                ("joined", Value::Bool(n.joined)),
                ("auto", Value::Bool(n.auto)),
            ],
        )
    });
    let nets = Value::List(nets.collect());
    let icon = if radio.status == "joined" { "wifi" } else { "" };
    let [state, status, error, name, icon] =
        [radio.radio, radio.status, radio.error, radio.name, icon].map(text);
    vec![state, status, error, name, icon, nets]
}

/// The radio's own interface as the stack reports it (`NetEvent::Changed`).
pub fn iface(symbols: &[String], address: &str) -> Value {
    let status = if address.is_empty() { "acquiring" } else { "bound" };
    record(
        symbols,
        &[
            ("index", Value::Int(1)),
            ("medium", text("wlan")),
            ("enabled", Value::Bool(true)),
            ("status", text(status)),
            ("link", Value::Bool(true)),
            ("speed", text("")),
            ("address", text(address)),
            ("gateway", text("198.51.100.1")),
            ("dns", text("198.51.100.53")),
            ("source", text("dhcp")),
            ("leaseUntil", text("14:05")),
            ("mac", text("02:00:00:00:00:01")),
        ],
    )
}
