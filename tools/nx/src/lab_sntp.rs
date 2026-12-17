// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab sntp` — the QEMU lane's time server (TASK-0299 P1, RFC-0131). A minimal
//! SNTP server (RFC 4330 §5) on the host: each client query (mode 3, version 3 or 4) gets a
//! stratum-2 answer whose origin is the query's transmit stamp and whose receive and transmit
//! stamps are the host's clock. User-mode networking maps the guest's 10.0.2.2 to the host, so
//! the guest reaches `--listen 127.0.0.1:12300` as `10.0.2.2:12300` — the lane asks no outside
//! server. The count of answers goes to `--summary` (JSON), so the lane shows the guest asked.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (answer shape, refused queries)

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;

use crate::error::{ExecResult, ExitClass, NxError};

/// One SNTP packet; extension fields are not answered.
const PACKET_LEN: usize = 48;
/// Seconds from 1900-01-01 (NTP era 0) to 1970-01-01.
const NTP_UNIX_OFFSET_S: u64 = 2_208_988_800;
/// The answer's stratum: a server one step below a reference.
const STRATUM: u8 = 2;
/// 2^-20 s, the precision it claims.
const PRECISION: i8 = -20;
/// Root delay and dispersion it reports: 1/64 s each (16.16 fixed point).
const ROOT_16_16: u32 = 1 << 10;

#[derive(Args, Debug)]
pub(crate) struct SntpArgs {
    /// Where queries arrive, e.g. 127.0.0.1:12300 (the guest's 10.0.2.2:12300).
    #[arg(long)]
    pub(crate) listen: SocketAddr,
    /// JSON counters, rewritten after every answer.
    #[arg(long)]
    pub(crate) summary: Option<PathBuf>,
}

/// An NTP timestamp (32.32 fixed point since 1900) from Unix nanoseconds.
fn ntp_stamp(unix_ns: u128) -> u64 {
    let secs = (unix_ns / 1_000_000_000) as u64 + NTP_UNIX_OFFSET_S;
    let frac = ((unix_ns % 1_000_000_000) << 32) / 1_000_000_000;
    (secs << 32) | frac as u64
}

/// The answer to `query`, stamped with `now` (an NTP timestamp), or `None` for anything that
/// is not a client query of version 3 or 4.
fn answer(query: &[u8], now: u64) -> Option<[u8; PACKET_LEN]> {
    let q = query.get(..PACKET_LEN)?;
    let (version, mode) = ((q[0] >> 3) & 0b111, q[0] & 0b111);
    if mode != 3 || !(3..=4).contains(&version) {
        return None;
    }
    let mut a = [0u8; PACKET_LEN];
    a[0] = (version << 3) | 4; // leap 0, the client's version, mode 4 (server)
    a[1] = STRATUM;
    a[2] = q[2]; // the client's poll
    a[3] = PRECISION as u8;
    a[4..8].copy_from_slice(&ROOT_16_16.to_be_bytes());
    a[8..12].copy_from_slice(&ROOT_16_16.to_be_bytes());
    a[12..16].copy_from_slice(b"LAB\0");
    a[16..24].copy_from_slice(&now.to_be_bytes()); // reference
    a[24..32].copy_from_slice(&q[40..48]); // origin = the query's transmit
    a[32..40].copy_from_slice(&now.to_be_bytes()); // receive
    a[40..48].copy_from_slice(&now.to_be_bytes()); // transmit
    Some(a)
}

pub(crate) fn handle_sntp(args: SntpArgs) -> ExecResult {
    let sock = UdpSocket::bind(args.listen)
        .map_err(|e| NxError::new(ExitClass::Usage, format!("cannot bind {}: {e}", args.listen)))?;
    eprintln!("[lab sntp] answering on {}", args.listen);
    let (mut answered, mut refused) = (0u64, 0u64);
    let mut buf = [0u8; 512];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf) else {
            continue;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        match answer(&buf[..n], ntp_stamp(now)) {
            Some(reply) if sock.send_to(&reply, from).is_ok() => answered += 1,
            _ => refused += 1,
        }
        if let Some(path) = &args.summary {
            let tmp = path.with_extension("json.tmp");
            let json = format!("{{\"answered\":{answered},\"refused\":{refused}}}\n");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(first: u8, transmit: u64) -> [u8; PACKET_LEN] {
        let mut q = [0u8; PACKET_LEN];
        q[0] = first;
        q[2] = 6;
        q[40..48].copy_from_slice(&transmit.to_be_bytes());
        q
    }

    #[test]
    fn a_query_gets_a_server_answer_with_its_origin() {
        let now = ntp_stamp(1_700_000_000_500_000_000);
        let a = answer(&query(0x23, 0x1122_3344_5566_7788), now).expect("answered");
        assert_eq!(a[0], 0x24, "leap 0, version 4, mode 4");
        assert_eq!((a[1], a[2]), (STRATUM, 6));
        assert_eq!(&a[24..32], &0x1122_3344_5566_7788u64.to_be_bytes());
        assert_eq!(&a[32..40], &now.to_be_bytes());
        assert_eq!(&a[40..48], &now.to_be_bytes());
        assert_eq!(now >> 32, 1_700_000_000 + NTP_UNIX_OFFSET_S);
        assert_eq!(now & 0xffff_ffff, 1 << 31, "half a second");
    }

    #[test]
    fn test_reject_lab_sntp_not_a_query() {
        assert!(answer(&query(0x24, 1), 1).is_none(), "a server packet");
        assert!(answer(&query(0x13, 1), 1).is_none(), "version 2");
        assert!(answer(&query(0x23, 1)[..47], 1).is_none(), "short");
    }
}
