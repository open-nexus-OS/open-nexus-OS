// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab link` — the 2-VM lane's link (TASK-0331 P0, RFC-0128 Proof). Two QEMU
//! machines each speak `-netdev dgram` to this relay, which forwards their Ethernet frames
//! A↔B — multicast is just frames, so discovery needs nothing special. With
//! `--drop-session-every N` it drops every Nth frame of the bus session (IPv4/UDP with source or
//! destination port 34567) per direction, deterministically: QEMU has no loss filter, and loss
//! injected inside a guest would be a knob the proof itself turns. Counts per direction go to
//! `--summary` (JSON) so the lane can show the loss really happened.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (frame classification, the deterministic drop)

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Subcommand};

use crate::error::{ExecResult, ExitClass, NxError};

/// The bus session's UDP port (RFC-0128 §3).
const SESSION_PORT: u16 = 34567;
/// One Ethernet frame plus slack; QEMU's dgram backend sends one frame per datagram.
const MAX_FRAME: usize = 65536;

#[derive(Args, Debug)]
pub(crate) struct LabArgs {
    #[command(subcommand)]
    pub(crate) action: LabAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum LabAction {
    /// Relay Ethernet frames between two QEMU `-netdev dgram` endpoints.
    Link(LinkArgs),
    /// Answer SNTP queries with the host's clock (the QEMU lane's time server).
    Sntp(crate::lab_sntp::SntpArgs),
    /// Serve HTTPS from the lab PKI (the lanes' TLS peer).
    Tls(crate::lab_tls::TlsServeArgs),
    /// Stream a fixed pattern either way over TCP (the network's speed, the driver's kill proof).
    Bulk(crate::lab_bulk::BulkArgs),
    /// The desk-side bus node of the real-link proof (TASK-0331 P1).
    Peer(crate::lab_peer::PeerArgs),
}

#[derive(Args, Debug)]
pub(crate) struct LinkArgs {
    /// Where node A's frames arrive (its netdev's `remote`), e.g. 127.0.0.1:37101.
    #[arg(long)]
    pub(crate) listen_a: SocketAddr,
    /// Node A's netdev `local` address — frames for A go there.
    #[arg(long)]
    pub(crate) to_a: SocketAddr,
    /// Where node B's frames arrive.
    #[arg(long)]
    pub(crate) listen_b: SocketAddr,
    /// Node B's netdev `local` address.
    #[arg(long)]
    pub(crate) to_b: SocketAddr,
    /// Drop every Nth bus-session frame per direction (0 = a clean link).
    #[arg(long, default_value_t = 0)]
    pub(crate) drop_session_every: u64,
    /// JSON counters, rewritten while they change.
    #[arg(long)]
    pub(crate) summary: Option<PathBuf>,
}

/// One direction's counters.
#[derive(Default)]
struct Dir {
    forwarded: AtomicU64,
    session: AtomicU64,
    dropped: AtomicU64,
}

/// `true` for an IPv4/UDP Ethernet frame whose source or destination port is the session's.
fn is_session_frame(frame: &[u8]) -> bool {
    if frame.len() < 14 + 20 + 8 || frame[12..14] != [0x08, 0x00] {
        return false;
    }
    let ip = &frame[14..];
    let ihl = usize::from(ip[0] & 0x0f) * 4;
    if ip[0] >> 4 != 4 || ihl < 20 || ip[9] != 17 || ip.len() < ihl + 8 {
        return false;
    }
    // Only the first fragment carries the UDP header.
    if u16::from_be_bytes([ip[6], ip[7]]) & 0x1fff != 0 {
        return false;
    }
    let udp = &ip[ihl..];
    let src = u16::from_be_bytes([udp[0], udp[1]]);
    let dst = u16::from_be_bytes([udp[2], udp[3]]);
    src == SESSION_PORT || dst == SESSION_PORT
}

/// The drop decision for the `n`th (1-based) session frame of a direction.
fn drops(every: u64, n: u64) -> bool {
    every != 0 && n.is_multiple_of(every)
}

fn pump(from: UdpSocket, to: UdpSocket, dest: SocketAddr, every: u64, dir: Arc<Dir>) {
    let mut buf = vec![0u8; MAX_FRAME];
    loop {
        let Ok((n, _)) = from.recv_from(&mut buf) else {
            continue;
        };
        let frame = &buf[..n];
        if is_session_frame(frame) {
            let seen = dir.session.fetch_add(1, Ordering::Relaxed) + 1;
            if drops(every, seen) {
                dir.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }
        if to.send_to(frame, dest).is_ok() {
            dir.forwarded.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn summary_json(ab: &Dir, ba: &Dir, every: u64) -> String {
    let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
    format!(
        "{{\"drop_session_every\":{every},\"a_to_b\":{{\"forwarded\":{},\"session\":{},\"dropped\":{}}},\"b_to_a\":{{\"forwarded\":{},\"session\":{},\"dropped\":{}}}}}\n",
        g(&ab.forwarded),
        g(&ab.session),
        g(&ab.dropped),
        g(&ba.forwarded),
        g(&ba.session),
        g(&ba.dropped)
    )
}

pub(crate) fn handle_lab(args: LabArgs) -> ExecResult {
    let link = match args.action {
        LabAction::Link(link) => link,
        LabAction::Sntp(sntp) => return crate::lab_sntp::handle_sntp(sntp),
        LabAction::Tls(tls) => return crate::lab_tls::handle_tls(tls),
        LabAction::Bulk(bulk) => return crate::lab_bulk::handle_bulk(bulk),
        LabAction::Peer(peer) => return crate::lab_peer::handle_peer(peer),
    };
    let bind = |addr: SocketAddr| {
        UdpSocket::bind(addr)
            .map_err(|e| NxError::new(ExitClass::Usage, format!("cannot bind {addr}: {e}")))
    };
    let sock_a = bind(link.listen_a)?;
    let sock_b = bind(link.listen_b)?;
    let clone = |s: &UdpSocket| {
        s.try_clone().map_err(|e| NxError::new(ExitClass::DelegateFailure, e.to_string()))
    };
    let (ab, ba) = (Arc::new(Dir::default()), Arc::new(Dir::default()));
    let every = link.drop_session_every;
    {
        let (from, to, dir) = (clone(&sock_a)?, clone(&sock_b)?, ab.clone());
        let dest = link.to_b;
        std::thread::spawn(move || pump(from, to, dest, every, dir));
    }
    {
        let (from, to, dir) = (clone(&sock_b)?, clone(&sock_a)?, ba.clone());
        let dest = link.to_a;
        std::thread::spawn(move || pump(from, to, dest, every, dir));
    }
    eprintln!(
        "[lab link] A {} <-> B {} (drop every {} session frames)",
        link.listen_a, link.listen_b, every
    );
    // Host tooling: the summary is rewritten when the counters move, checked twice a second;
    // the lane stops the relay with a signal once both machines have ended.
    let mut last = String::new();
    loop {
        let now = summary_json(&ab, &ba, every);
        if now != last {
            if let Some(path) = &link.summary {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, &now).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                }
            }
            last = now;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn udp_frame(src: u16, dst: u16, frag: u16) -> Vec<u8> {
        let mut f = vec![0u8; 14 + 20 + 8];
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        f[14] = 0x45;
        f[14 + 6..14 + 8].copy_from_slice(&frag.to_be_bytes());
        f[14 + 9] = 17;
        f[34..36].copy_from_slice(&src.to_be_bytes());
        f[36..38].copy_from_slice(&dst.to_be_bytes());
        f
    }

    #[test]
    fn session_frames_are_the_bus_port_either_way() {
        assert!(is_session_frame(&udp_frame(34567, 50000, 0)));
        assert!(is_session_frame(&udp_frame(50000, 34567, 0)));
        assert!(!is_session_frame(&udp_frame(37020, 37020, 0)), "discovery is never dropped");
        assert!(!is_session_frame(&udp_frame(34567, 50000, 0x0010)), "a later fragment");
        let mut arp = udp_frame(34567, 34567, 0);
        arp[12..14].copy_from_slice(&[0x08, 0x06]);
        assert!(!is_session_frame(&arp));
        assert!(!is_session_frame(&[0u8; 20]), "a short frame");
    }

    #[test]
    fn the_drop_is_every_nth_and_off_at_zero() {
        let dropped: Vec<u64> = (1..=40).filter(|&n| drops(13, n)).collect();
        assert_eq!(dropped, vec![13, 26, 39]);
        assert!((1..=1000).all(|n| !drops(0, n)));
    }
}
