// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — the second device of the real-link proof (TASK-0331 P1, RFC-0128
//! Proof): a bus node on the desk host, on `dsoftbus-core` over this host's UDP sockets, with
//! its own random lab key. Five steps, all under one directory (`build/lab/bus`, git-ignored):
//!   - `pin`  listens on the discovery group and writes the device's id only if exactly ONE
//!     self-certified id announced (the desk side's admission is that pin);
//!   - `init` draws the lab key (below the pinned id, so the DESK dials: every first packet
//!     toward the desk then follows a desk packet, which a stateful host firewall passes) and
//!     writes the lab's policy row — three rights, a private range — for the image build;
//!   - `env`  prints the two build-time assignments that make an image admit this lab peer;
//!   - `run`  is the node: it finds the device by the group, runs the ladder's desk side and the
//!     stranger, writes the summary the board judge reads, and ends by itself;
//!   - `judge` reads the board's trace against that summary: both must describe the same boot.
//!
//! It refuses to run on loopback and without a pin. What it prints carries counts only: the
//! device's id is written to a file and never shown; the lab key never leaves its file.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs`, and the unit tests of `io.rs`, `link.rs`, `summary.rs`

mod io;
mod judge;
mod ladder;
mod link;
mod node;
mod summary;
#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use dsoftbus_core::discovery::{
    Admission, Admit, AnnounceOutcome, DeviceId, Discovery, Ipv4, Refusal,
};
use nexus_noise_xk::StaticKeypair;

use crate::error::{ExecResult, ExitClass, NxError};
use io::{Cidr, Io};
use node::{Node, Seeds};
use summary::Plan;

const KEY_FILE: &str = "peer.key";
const PIN_FILE: &str = "board.id";
const ROW_FILE: &str = "remotes.toml";
const SUMMARY_FILE: &str = "summary.json";
/// The rights of the lab row: the bus, the diag sink, one service read. No obs, no storage.
const LAB_RIGHTS: [&str; 3] = ["bus.peer", "remote.bus.diag", "remote.samgr.resolve"];
/// Keys drawn at most until one's id sorts below the pin (each try halves the miss on average).
const KEY_TRIES: usize = 4096;

#[derive(Args, Debug)]
pub(crate) struct PeerArgs {
    /// The lab's directory (key, pin, policy row, summary).
    #[arg(long, global = true, default_value = "build/lab/bus")]
    dir: PathBuf,
    #[command(subcommand)]
    action: PeerAction,
}

#[derive(Subcommand, Debug)]
enum PeerAction {
    /// Listen on the discovery group and pin the one device that announces.
    Pin {
        /// Seconds to listen (a device's steady announce gap is 96 s).
        #[arg(long, default_value_t = 110)]
        window: u64,
        /// This host's address on the lab's link (default: the default multicast interface).
        #[arg(long)]
        addr: Option<Ipv4Addr>,
    },
    /// Draw the lab key and write the lab's policy row.
    Init {
        /// The desk LAN's range, e.g. 192.168.1.0/24 (private ranges only).
        #[arg(long)]
        cidr: String,
    },
    /// Print the build-time assignments of an image that admits this lab peer.
    Env,
    /// Run the node: the ladder's desk side, the stranger, the summary.
    Run {
        /// Seconds after which the run ends with whatever is missing named.
        #[arg(long, default_value_t = 600)]
        window: u64,
        /// Where the summary goes (default: `<dir>/summary.json`).
        #[arg(long)]
        summary: Option<PathBuf>,
        /// This host's address on the lab's link (default: the one inside the lab range).
        #[arg(long)]
        addr: Option<Ipv4Addr>,
    },
    /// Judge a board trace against the run's summary (ids are matched, never printed).
    Judge {
        /// The board's trace (`uart.log` of the cycle).
        #[arg(long)]
        log: PathBuf,
        /// The summary of the run (default: `<dir>/summary.json`).
        #[arg(long)]
        summary: Option<PathBuf>,
    },
}

fn reject(msg: impl Into<String>) -> NxError {
    NxError::new(ExitClass::ValidationReject, msg)
}

fn fs_err(path: &Path, e: std::io::Error) -> NxError {
    NxError::new(ExitClass::DelegateFailure, format!("lab peer: {}: {e}", path.display()))
}

/// Bytes from the system's generator.
fn random<const N: usize>() -> Result<[u8; N], NxError> {
    let mut out = [0u8; N];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut out)
        .map_err(|_| NxError::new(ExitClass::Internal, "lab peer: no system randomness"))?;
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(raw: &str) -> Option<[u8; 32]> {
    let raw = raw.trim().as_bytes();
    if raw.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in raw.chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

fn id_of(secret: [u8; 32]) -> DeviceId {
    DeviceId::from_static_key(&StaticKeypair::from_secret(secret).public)
}

fn read_key(dir: &Path) -> Option<[u8; 32]> {
    unhex(&std::fs::read_to_string(dir.join(KEY_FILE)).ok()?)
}

fn read_pin(dir: &Path) -> Option<DeviceId> {
    DeviceId::parse(std::fs::read_to_string(dir.join(PIN_FILE)).ok()?.trim())
}

/// The range of the lab row (the one `init` wrote).
fn read_range(dir: &Path) -> Option<Cidr> {
    let row: toml::Value = std::fs::read_to_string(dir.join(ROW_FILE)).ok()?.parse().ok()?;
    let rows = row.get("remote")?.as_table()?;
    Cidr::parse(rows.values().next()?.get("cidr")?.as_str()?)
}

/// A private file: readable by its owner alone.
fn write_private(path: &Path, text: &str) -> Result<(), NxError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).map_err(|e| fs_err(path, e))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| fs_err(path, e))
}

/// The lab's policy row: one remote principal, the lab rights, the desk range.
fn row_text(id: &DeviceId, range: Cidr) -> String {
    let rights = LAB_RIGHTS.map(|r| format!("\"{r}\"")).join(", ");
    format!(
        "# Written by `nx lab peer init`: the lab peer of ONE desk, for NEXUS_REMOTE_OVERLAY.\n\
         # Git-ignored; an image built without that variable admits nobody.\n\
         [remote.\"{}\"]\nallow = [{rights}]\ncidr = \"{range}\"\n",
        id.as_str()
    )
}

/// The lab key: the stored one if it still fits, else a fresh one whose id sorts below `pin`
/// (the lower id of a pair dials).
fn lab_key(
    stored: Option<[u8; 32]>,
    pin: Option<&DeviceId>,
    mut draw: impl FnMut() -> Result<[u8; 32], NxError>,
) -> Result<[u8; 32], NxError> {
    let fits = |secret: [u8; 32]| pin.is_none_or(|pin| id_of(secret) < *pin);
    if let Some(secret) = stored.filter(|s| fits(*s)) {
        return Ok(secret);
    }
    for _ in 0..KEY_TRIES {
        let secret = draw()?;
        if fits(secret) {
            return Ok(secret);
        }
    }
    Err(NxError::new(ExitClass::Internal, "lab peer: no key below the pinned id was drawn"))
}

fn init(dir: &Path, cidr: &str) -> ExecResult {
    let range = Cidr::parse(cidr).filter(|r| r.is_private()).ok_or_else(|| {
        reject("lab peer: --cidr must be a range inside 10/8, 172.16/12 or 192.168/16")
    })?;
    std::fs::create_dir_all(dir).map_err(|e| fs_err(dir, e))?;
    let pin = read_pin(dir);
    let secret = lab_key(read_key(dir), pin.as_ref(), random::<32>)?;
    write_private(&dir.join(KEY_FILE), &format!("{}\n", hex(&secret)))?;
    let row = dir.join(ROW_FILE);
    std::fs::write(&row, row_text(&id_of(secret), range)).map_err(|e| fs_err(&row, e))?;
    let dials =
        if pin.is_some() { "the desk dials" } else { "no pin yet: the ids decide who dials" };
    let msg =
        format!("lab peer: key ready, row for {range} written to {} ({dials})", row.display());
    Ok((ExitClass::Success, msg, false, None))
}

/// What `pin` hears: every self-certified id that announced, and from how many addresses.
struct Heard {
    disc: Discovery,
    ids: Vec<DeviceId>,
    sources: Vec<Ipv4>,
    announces: u32,
    /// This lab's own id is not a device.
    own: Option<DeviceId>,
}

/// Records an id and admits nobody (no per-peer state is ever created).
struct Record<'a>(&'a mut Vec<DeviceId>, Option<DeviceId>);

impl Admission for Record<'_> {
    fn decide(&mut self, id: &DeviceId, _from: Ipv4) -> Admit {
        if self.1 != Some(*id) && !self.0.contains(id) {
            self.0.push(*id);
        }
        Admit::Deny
    }
}

impl Heard {
    fn new(own: Option<DeviceId>) -> Self {
        // An id nobody has: this listener is not a node.
        let nobody = DeviceId::from_static_key(&[0u8; 32]);
        Self {
            disc: Discovery::new(nobody, 0),
            ids: Vec::new(),
            sources: Vec::new(),
            announces: 0,
            own,
        }
    }

    fn on_datagram(&mut self, now: u64, from: Ipv4, bytes: &[u8]) {
        let outcome = self.disc.on_announce(now, from, bytes, &mut Record(&mut self.ids, self.own));
        // `Acl` with an id: the announce parsed, passed the bucket and its id is the
        // fingerprint of the key it carries.
        let AnnounceOutcome::Refused { reason: Refusal::Acl, device: Some(id) } = outcome else {
            return;
        };
        if Some(id) == self.own {
            return;
        }
        self.announces = self.announces.saturating_add(1);
        if !self.sources.contains(&from) {
            self.sources.push(from);
        }
    }

    /// The pin: the one id heard — none or several refuse.
    fn pin(&self) -> Result<DeviceId, NxError> {
        match self.ids.as_slice() {
            [one] => Ok(*one),
            [] => Err(reject("lab peer pin: no device announced on the group (nothing written)")),
            _ => Err(reject("lab peer pin: more than one device announced (nothing written)")),
        }
    }
}

fn pin(dir: &Path, window: u64, addr: Option<Ipv4Addr>) -> ExecResult {
    std::fs::create_dir_all(dir).map_err(|e| fs_err(dir, e))?;
    let sock = io::group_socket(addr.unwrap_or(Ipv4Addr::UNSPECIFIED))?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    eprintln!("[lab peer] listening on the discovery group for {window} s");
    let (start, mut heard) = (Instant::now(), Heard::new(read_key(dir).map(id_of)));
    let mut buf = [0u8; 2048];
    while start.elapsed() < Duration::from_secs(window) {
        let Ok((n, std::net::SocketAddr::V4(from))) = sock.recv_from(&mut buf) else { continue };
        let now = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        heard.on_datagram(now, from.ip().octets(), &buf[..n]);
    }
    let counts = format!(
        "announces={} sources={} ids={}",
        heard.announces,
        heard.sources.len(),
        heard.ids.len()
    );
    let id = heard.pin().map_err(|e| reject(format!("{e} ({counts})")))?;
    let path = dir.join(PIN_FILE);
    std::fs::write(&path, format!("{}\n", id.as_str())).map_err(|e| fs_err(&path, e))?;
    let msg = format!("lab peer pin: one device pinned in {} ({counts})", path.display());
    Ok((ExitClass::Success, msg, false, None))
}

fn env(dir: &Path) -> ExecResult {
    let (Some(secret), Some(_)) = (read_key(dir), read_range(dir)) else {
        return Err(reject("lab peer env: no lab key or row (run `nx lab peer init --cidr …`)"));
    };
    let row = dir.join(ROW_FILE);
    let row = std::fs::canonicalize(&row).map_err(|e| fs_err(&row, e))?;
    let msg = format!(
        "NEXUS_REMOTE_OVERLAY={} NEXUS_LAB_BUS_PEER={}",
        row.display(),
        id_of(secret).as_str()
    );
    Ok((ExitClass::Success, msg, false, None))
}

/// What a run needs from the lab's directory; each missing piece refuses by name.
fn run_inputs(dir: &Path) -> Result<([u8; 32], DeviceId, Cidr), NxError> {
    let pin = read_pin(dir)
        .ok_or_else(|| reject("lab peer run: no pinned device (run `nx lab peer pin` first)"))?;
    let secret = read_key(dir)
        .ok_or_else(|| reject("lab peer run: no lab key (run `nx lab peer init --cidr …`)"))?;
    let range = read_range(dir)
        .ok_or_else(|| reject("lab peer run: no lab row (run `nx lab peer init`)"))?;
    Ok((secret, pin, range))
}

/// The address of a real-link run: inside the lab range, never loopback.
fn lan_guard(addr: Ipv4Addr, range: Cidr) -> Result<Ipv4Addr, NxError> {
    if addr.is_loopback() || !range.is_private() || !range.contains(addr) {
        return Err(reject(
            "lab peer run: this host's address is not inside the lab range (loopback is no link)",
        ));
    }
    Ok(addr)
}

fn seeds() -> Result<Seeds, NxError> {
    let word = || random::<8>().map(|b| u64::from_le_bytes(b).max(1));
    Ok(Seeds {
        trace: word()?,
        span: word()?,
        stranger: random()?,
        stranger_eph: random()?,
        eph: random()?,
    })
}

fn run(dir: &Path, window: u64, summary: Option<PathBuf>, addr: Option<Ipv4Addr>) -> ExecResult {
    let (secret, pin, range) = run_inputs(dir)?;
    let addr = lan_guard(addr.map_or_else(|| io::lan_address(range), Ok)?, range)?;
    let path = summary.unwrap_or_else(|| dir.join(SUMMARY_FILE));
    // A summary of an earlier run must not outlive the start of this one.
    let _ = std::fs::remove_file(&path);
    let node = Node::new(Io::lan(addr)?, secret, pin, range, Plan::LADDER, seeds()?, |line| {
        println!("{line}");
    });
    println!("lab peer: waiting for the pinned device (window {window} s)");
    let sum = node.run(Duration::from_secs(window));
    std::fs::write(&path, sum.json()).map_err(|e| fs_err(&path, e))?;
    for missing in &sum.missing {
        println!("lab peer: missing — {missing}");
    }
    let class = if sum.verdict == "ok" { ExitClass::Success } else { ExitClass::ValidationReject };
    Ok((class, sum.line(), false, None))
}

fn judge_files(dir: &Path, log: &Path, summary: Option<PathBuf>) -> ExecResult {
    let path = summary.unwrap_or_else(|| dir.join(SUMMARY_FILE));
    let summary = std::fs::read_to_string(&path).map_err(|_| {
        reject(format!(
            "bus: the desk's summary is missing ({}): `nx lab peer run` must run on the desk while the board boots",
            path.display()
        ))
    })?;
    let log = std::fs::read(log).map_err(|e| fs_err(log, e))?;
    match judge::judge(&String::from_utf8_lossy(&log), &summary) {
        Ok(line) => Ok((ExitClass::Success, line, false, None)),
        Err(failed) => {
            let list: String = failed.iter().map(|f| format!("\n  - {f}")).collect();
            Err(reject(format!("bus: the real-link proof failed ({} checks):{list}", failed.len())))
        }
    }
}

pub(crate) fn handle_peer(args: PeerArgs) -> ExecResult {
    match args.action {
        PeerAction::Pin { window, addr } => pin(&args.dir, window, addr),
        PeerAction::Init { cidr } => init(&args.dir, &cidr),
        PeerAction::Env => env(&args.dir),
        PeerAction::Run { window, summary, addr } => run(&args.dir, window, summary, addr),
        PeerAction::Judge { log, summary } => judge_files(&args.dir, &log, summary),
    }
}
