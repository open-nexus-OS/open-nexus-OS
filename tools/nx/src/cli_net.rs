// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx net perf [<uart.log>]` — the network's speed in a run log beside the stock
//!          system's (`net_perf`, TASK-0249 P0).
//!          `nx net status [<uart.log>]` — the network's state as the stack last said it in a
//!          run log. The stack prints one `net: state …` line per level it can tell apart
//!          (RFC-0105 amendment 2026-12-17; `nexus_net::wire::StateLine` is the ONE codec, the
//!          same record Settings' page is built from); this renders the last one per interface
//!          and the states it went through. Classes and counts only: a state line carries no
//!          address, name or hardware address, and neither does this output.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tools/nx/tests/net_cli.rs
//! ADR: docs/adr/0111-an-app-hears-the-network-through-its-own-stack-session.md

use crate::error::{ExecResult, ExitClass, NxError};
use crate::net_perf;
use clap::{Args, Subcommand};
use nexus_net::wire::{medium_name, state_name, AddrSource, Admin, StateLine, STATE_LINE_PREFIX};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// The run log a lane or `scripts/board-log.sh` leaves behind.
const DEFAULT_LOG: &str = "build/logs/latest/uart.log";

/// `nx net` — the network as a run log shows it.
#[derive(Args, Debug)]
pub(crate) struct NetArgs {
    #[command(subcommand)]
    pub(crate) action: NetAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum NetAction {
    /// Each interface's last state from the stack's `net: state` lines.
    Status(NetStatusArgs),
    /// The network's speed: rate each way, cost in CPU, answer time, beside the stock system's.
    Perf(NetPerfArgs),
}

#[derive(Args, Debug)]
pub(crate) struct NetPerfArgs {
    /// UART log of a run (default: build/logs/latest/uart.log).
    pub(crate) log: Option<PathBuf>,
    /// Exit non-zero unless the reading is whole: both directions, their cost, no FAIL line. A
    /// target missed is said and stays green.
    #[arg(long)]
    pub(crate) check: bool,
}

#[derive(Args, Debug)]
pub(crate) struct NetStatusArgs {
    /// UART log of a run (default: build/logs/latest/uart.log).
    pub(crate) log: Option<PathBuf>,
    /// Exit non-zero when a state line does not parse (the stack and this tool drifted, or
    /// the console cut the line).
    #[arg(long)]
    pub(crate) check: bool,
    /// With --check: exit non-zero unless some interface's last state is this one
    /// (absent | down | acquiring | unverified | bound).
    #[arg(long, value_name = "STATE", requires = "check")]
    pub(crate) expect: Option<String>,
    #[arg(long)]
    pub(crate) json: bool,
}

/// One interface as the log shows it.
struct Iface {
    last: StateLine,
    /// The state words in the order the stack said them (a repeat is not said twice).
    path: Vec<&'static str>,
    lines: usize,
}

/// The log's state lines, by interface, and the lines that carry the prefix and do not parse.
fn read(text: &str) -> (BTreeMap<u8, Iface>, Vec<String>) {
    let mut ifaces: BTreeMap<u8, Iface> = BTreeMap::new();
    let mut malformed = Vec::new();
    for raw in text.lines() {
        // A console may put its own prefix before the service's line.
        let Some(at) = raw.find(STATE_LINE_PREFIX) else { continue };
        let line = raw[at..].trim_end();
        let Some(state) = StateLine::parse(line) else {
            malformed.push(line.to_string());
            continue;
        };
        let word = state_name(state.state);
        let iface = ifaces.entry(state.ifindex).or_insert(Iface {
            last: state,
            path: Vec::new(),
            lines: 0,
        });
        iface.last = state;
        iface.lines += 1;
        if iface.path.last() != Some(&word) {
            iface.path.push(word);
        }
    }
    (ifaces, malformed)
}

fn admin_word(admin: Admin) -> &'static str {
    match admin {
        Admin::On => "on",
        Admin::Off => "off",
        Admin::Held => "held (waits for the settings)",
    }
}

fn medium_word(medium: u8) -> &'static str {
    match medium_name(medium) {
        "eth" => "ethernet",
        "wlan" => "wlan",
        _ => "no driver",
    }
}

fn render(index: u8, iface: &Iface, out: &mut String) {
    let s = &iface.last;
    let _ = writeln!(out, "interface {index} ({})", medium_word(s.medium));
    let _ = writeln!(out, "  switch   {}", admin_word(s.admin));
    let _ = match (s.link_up, s.mbit) {
        (false, _) => writeln!(out, "  link     down"),
        (true, 0) => writeln!(out, "  link     up"),
        (true, mbit) => writeln!(out, "  link     up, {mbit} Mbit/s"),
    };
    let _ = writeln!(out, "  state    {}", state_name(s.state));
    let _ = match s.addr {
        AddrSource::None => writeln!(out, "  address  none"),
        source => writeln!(
            out,
            "  address  {}, /{}, gateway {}, name servers {}, time servers {}",
            if source == AddrSource::Dhcp { "dhcp" } else { "declared" },
            s.prefix,
            if s.gateway { "yes" } else { "no" },
            s.dns,
            s.ntp
        ),
    };
    if let Some(left) = s.lease_s {
        let _ = writeln!(out, "  lease    {left} s left when said");
    }
    let _ = writeln!(out, "  said     {} line(s): {}", iface.lines, iface.path.join(" > "));
}

fn as_json(index: u8, iface: &Iface) -> Value {
    let s = &iface.last;
    json!({
        "ifindex": index,
        "medium": medium_name(s.medium),
        "admin": match s.admin { Admin::On => "on", Admin::Off => "off", Admin::Held => "held" },
        "link_up": s.link_up,
        "mbit": s.mbit,
        "state": state_name(s.state),
        "addr": match s.addr {
            AddrSource::None => "none",
            AddrSource::Dhcp => "dhcp",
            AddrSource::Declared => "declared",
        },
        "prefix": s.prefix,
        "gateway": s.gateway,
        "dns": s.dns,
        "ntp": s.ntp,
        "lease_s": s.lease_s,
        "lines": iface.lines,
        "path": iface.path,
    })
}

/// The log's text (a console's stray byte is replaced, not refused) and its path.
pub(crate) fn open_log(log: Option<PathBuf>) -> Result<(PathBuf, String), NxError> {
    let log = log.unwrap_or_else(|| PathBuf::from(DEFAULT_LOG));
    let bytes = std::fs::read(&log).map_err(|e| {
        NxError::new(ExitClass::Usage, format!("cannot read {}: {e}", log.display()))
    })?;
    Ok((log, String::from_utf8_lossy(&bytes).into_owned()))
}

fn perf(args: NetPerfArgs) -> ExecResult {
    let (log, text) = open_log(args.log)?;
    let Some(reading) = net_perf::read(&text) else {
        let none = format!("no `SELFTEST: net perf` line in {}", log.display());
        return if args.check {
            Err(NxError::new(ExitClass::ValidationReject, none))
        } else {
            Ok((ExitClass::Success, none, false, None))
        };
    };
    // Outside a checkout there is nothing to set the reading against.
    let stock = match crate::commands::ledger::root() {
        Ok(root) => net_perf::reference(&root, &reading.medium)
            .map_err(|e| NxError::new(ExitClass::Internal, e))?,
        Err(_) => None,
    };
    let mut out = net_perf::render(&reading, stock, net_perf::idle_wakes(&text));
    let bad = net_perf::problems(&reading);
    for b in &bad {
        let _ = writeln!(out, "  {b}");
    }
    if args.check && !bad.is_empty() {
        out.push_str("check FAILED");
        return Err(NxError::new(ExitClass::ValidationReject, out));
    }
    if args.check {
        out.push_str("check ok");
    }
    Ok((ExitClass::Success, out.trim_end().to_string(), false, None))
}

pub(crate) fn handle_net(args: NetArgs) -> ExecResult {
    match args.action {
        NetAction::Status(args) => status(args),
        NetAction::Perf(args) => perf(args),
    }
}

fn status(args: NetStatusArgs) -> ExecResult {
    let (log, text) = open_log(args.log.clone())?;
    let (ifaces, malformed) = read(&text);

    let mut out = String::new();
    for (index, iface) in &ifaces {
        render(*index, iface, &mut out);
    }
    if ifaces.is_empty() {
        let _ = writeln!(out, "no `net: state` line in {} (the stack did not run)", log.display());
    }
    for line in &malformed {
        let _ = writeln!(out, "malformed: {line}");
    }
    let data = json!({
        "interfaces": ifaces.iter().map(|(i, f)| as_json(*i, f)).collect::<Vec<_>>(),
        "malformed": malformed.len(),
    });
    let mut out = out.trim_end().to_string();

    if args.check {
        let mut bad = Vec::new();
        if !malformed.is_empty() {
            bad.push(format!("{} state line(s) do not parse", malformed.len()));
        }
        if let Some(want) = &args.expect {
            if !ifaces.values().any(|f| state_name(f.last.state) == want) {
                bad.push(format!("no interface's last state is `{want}`"));
            }
        }
        if !bad.is_empty() {
            out.push_str("\ncheck FAILED:");
            for b in bad {
                out.push_str("\n  ");
                out.push_str(&b);
            }
            return Err(NxError::new(ExitClass::ValidationReject, out));
        }
        out.push_str("\ncheck ok");
    }
    // The text form is complete without the record; `--json` carries it.
    Ok((ExitClass::Success, out, args.json, args.json.then_some(data)))
}
