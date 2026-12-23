// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab bulk` — the peer of the network driver's kill proof (TASK-0377 P2, RFC-0134).
//! A TCP server on the host: every connection gets `--bytes` bytes of a fixed pattern (the byte
//! at stream position `p` is `p % 251`), then the end of the stream. The device reads it, ends
//! its own network driver in the middle and must still get every byte in order, so the transfer
//! outlives the driver. The count of connections and of complete streams goes to `--summary`
//! (JSON). It prints no address but its own `--listen`.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (the stream, a client that leaves)

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;

use crate::error::{ExecResult, ExitClass, NxError};

/// The pattern's period: a prime, so no page, segment or ring slot repeats it.
const PERIOD: usize = 251;
/// The stream's default length — what the device's proof reads (`net::driver_restart::TOTAL`).
const DEFAULT_BYTES: u64 = 8 * 1024 * 1024;
/// A client that takes nothing for this long is gone; longer than a driver's restart.
const IO_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Args, Debug)]
pub(crate) struct BulkArgs {
    /// Where connections arrive, e.g. 127.0.0.1:12500 (the guest's 10.0.2.2:12500).
    #[arg(long)]
    pub(crate) listen: SocketAddr,
    /// Bytes per connection.
    #[arg(long, default_value_t = DEFAULT_BYTES)]
    pub(crate) bytes: u64,
    /// JSON counters, rewritten after every connection.
    #[arg(long)]
    pub(crate) summary: Option<PathBuf>,
}

/// Writes `bytes` of the pattern; the bytes the connection took.
fn serve(mut to: TcpStream, bytes: u64) -> u64 {
    let _ = to.set_write_timeout(Some(IO_TIMEOUT));
    // Whole periods, so every chunk starts at the pattern's first byte.
    let chunk: Vec<u8> = (0..PERIOD * 256).map(|p| (p % PERIOD) as u8).collect();
    let mut sent = 0u64;
    while sent < bytes {
        let n = (bytes - sent).min(chunk.len() as u64) as usize;
        if to.write_all(&chunk[..n]).is_err() {
            break;
        }
        sent += n as u64;
    }
    sent
}

pub(crate) fn handle_bulk(args: BulkArgs) -> ExecResult {
    let listener = TcpListener::bind(args.listen)
        .map_err(|e| NxError::new(ExitClass::Usage, format!("cannot bind {}: {e}", args.listen)))?;
    eprintln!("[lab bulk] serving {} bytes a connection on {}", args.bytes, args.listen);
    let (mut connections, mut complete) = (0u64, 0u64);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        connections += 1;
        complete += u64::from(serve(stream, args.bytes) == args.bytes);
        if let Some(path) = &args.summary {
            let tmp = path.with_extension("json.tmp");
            let json = format!("{{\"connections\":{connections},\"complete\":{complete}}}\n");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
    Err(NxError::new(ExitClass::Internal, "the listener ended".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        (listener.accept().expect("accept").0, client)
    }

    #[test]
    fn a_connection_gets_the_pattern_and_the_end() {
        let bytes = 3 * 64 * 1024 + 17;
        let (server, mut client) = pair();
        let served = std::thread::spawn(move || serve(server, bytes));
        let mut got = Vec::new();
        client.read_to_end(&mut got).expect("read");
        assert_eq!(served.join().expect("serve"), bytes);
        assert_eq!(got.len() as u64, bytes);
        assert!(got.iter().enumerate().all(|(p, b)| *b == (p % PERIOD) as u8));
    }

    #[test]
    fn a_client_that_leaves_is_no_complete_stream() {
        let (server, client) = pair();
        drop(client);
        assert!(serve(server, 64 * 1024 * 1024) < 64 * 1024 * 1024);
    }
}
