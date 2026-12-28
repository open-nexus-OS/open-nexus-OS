// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab bulk` — the desk's side of two proofs of the network: its speed (TASK-0249 P0)
//! and a driver that ends under a transfer (TASK-0377 P2, RFC-0134). A TCP server on the host; a
//! connection's first byte says what it wants ([`Ask`]): `W` the whole stream of `--bytes` bytes
//! and its end, `E` the stream until the client leaves, `T` take what the client sends until its
//! end and answer the count (8 bytes, little-endian). Both ways the byte at stream position `p`
//! is `p % 251`. Every connection has its own thread, so one that lingers holds up no other. What
//! was served goes to `--summary` (JSON). It prints no address but its own `--listen`.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (each ask, a client that leaves, a wrong byte, an unknown ask)

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Args;

use crate::error::{ExecResult, ExitClass, NxError};

/// The pattern's period: a prime, so no page, segment or ring slot repeats it.
const PERIOD: usize = 251;
/// The whole stream's default length, what the device's kill proof reads
/// (`net::driver_restart::TOTAL`).
const DEFAULT_BYTES: u64 = 8 * 1024 * 1024;
/// A client that moves nothing for this long is gone; longer than a driver's restart.
const IO_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Args, Debug)]
pub(crate) struct BulkArgs {
    /// Where connections arrive, e.g. 127.0.0.1:12500 (the guest's 10.0.2.2:12500).
    #[arg(long)]
    pub(crate) listen: SocketAddr,
    /// Bytes of the whole stream (`W`).
    #[arg(long, default_value_t = DEFAULT_BYTES)]
    pub(crate) bytes: u64,
    /// JSON counters, rewritten after every connection.
    #[arg(long)]
    pub(crate) summary: Option<PathBuf>,
}

/// What a connection's first byte asks for (the device's side: `net::lab_stream::Ask`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Whole,
    Endless,
    Take,
}

/// The connections that got what they asked for, by ask, and the ones that did not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Served {
    whole: u64,
    endless: u64,
    take: u64,
    broken: u64,
}

impl Served {
    fn count(&mut self, done: Option<Ask>) {
        *match done {
            Some(Ask::Whole) => &mut self.whole,
            Some(Ask::Endless) => &mut self.endless,
            Some(Ask::Take) => &mut self.take,
            None => &mut self.broken,
        } += 1;
    }

    fn json(&self) -> String {
        format!(
            "{{\"whole\":{},\"endless\":{},\"take\":{},\"broken\":{}}}\n",
            self.whole, self.endless, self.take, self.broken
        )
    }
}

/// Whole periods, so every chunk starts at the pattern's first byte.
fn chunk() -> Vec<u8> {
    (0..PERIOD * 256).map(|p| (p % PERIOD) as u8).collect()
}

/// Writes the pattern up to `bytes`; the bytes the connection took.
fn send(to: &mut TcpStream, bytes: u64) -> u64 {
    let chunk = chunk();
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

/// Reads to the client's end; the count, `None` for a wrong byte or a broken connection — which of
/// the two and after how many bytes goes to the console: the device sees only that it ended.
fn take(from: &mut TcpStream) -> Option<u64> {
    let want = chunk();
    let mut got = vec![0u8; want.len() - PERIOD];
    let mut count = 0u64;
    loop {
        let n = match from.read(&mut got) {
            Ok(0) => return Some(count),
            Ok(n) => n,
            Err(e) => {
                eprintln!("[lab bulk] take broke after {count} bytes: {:?}", e.kind());
                return None;
            }
        };
        let at = (count % PERIOD as u64) as usize;
        if got[..n] != want[at..at + n] {
            eprintln!("[lab bulk] take got a wrong byte in the {n} after {count}");
            return None;
        }
        count += n as u64;
    }
}

/// One connection; what it asked for once it has it, `None` when it does not.
fn serve(mut stream: TcpStream, bytes: u64) -> Option<Ask> {
    stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
    stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
    let mut ask = [0u8; 1];
    stream.read_exact(&mut ask).ok()?;
    match ask[0] {
        b'W' => (send(&mut stream, bytes) == bytes).then_some(Ask::Whole),
        b'E' => (send(&mut stream, u64::MAX) > 0).then_some(Ask::Endless),
        b'T' => {
            let count = take(&mut stream)?;
            stream.write_all(&count.to_le_bytes()).ok()?;
            Some(Ask::Take)
        }
        _ => None,
    }
}

/// Counts one connection and rewrites the summary; under the lock, so the file never goes back.
fn finish(served: &Mutex<Served>, done: Option<Ask>, summary: Option<&Path>) {
    let mut served = served.lock().unwrap_or_else(|e| e.into_inner());
    served.count(done);
    let Some(path) = summary else { return };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, served.json()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub(crate) fn handle_bulk(args: BulkArgs) -> ExecResult {
    let listener = TcpListener::bind(args.listen)
        .map_err(|e| NxError::new(ExitClass::Usage, format!("cannot bind {}: {e}", args.listen)))?;
    eprintln!("[lab bulk] serving on {} (whole stream: {} bytes)", args.listen, args.bytes);
    let served = Arc::new(Mutex::new(Served::default()));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let (served, summary) = (Arc::clone(&served), args.summary.clone());
        std::thread::spawn(move || {
            finish(&served, serve(stream, args.bytes), summary.as_deref());
        });
    }
    Err(NxError::new(ExitClass::Internal, "the listener ended".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    const BYTES: u64 = 3 * 64 * 1024 + 17;

    /// A client that said `ask`, and what the server made of the connection.
    fn asked(ask: u8) -> (TcpStream, std::thread::JoinHandle<Option<Ask>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let server = listener.accept().expect("accept").0;
        client.write_all(&[ask]).expect("ask");
        (client, std::thread::spawn(move || serve(server, BYTES)))
    }

    fn is_pattern(got: &[u8]) -> bool {
        got.iter().enumerate().all(|(p, b)| *b == (p % PERIOD) as u8)
    }

    #[test]
    fn whole_is_the_pattern_and_the_end() {
        let (mut client, served) = asked(b'W');
        let mut got = Vec::new();
        client.read_to_end(&mut got).expect("read");
        assert_eq!(served.join().expect("serve"), Some(Ask::Whole));
        assert_eq!(got.len() as u64, BYTES);
        assert!(is_pattern(&got));
    }

    #[test]
    fn endless_runs_until_the_client_leaves() {
        let (mut client, served) = asked(b'E');
        let mut got = vec![0u8; 2 * BYTES as usize];
        client.read_exact(&mut got).expect("read");
        assert!(is_pattern(&got), "more than the whole stream, still the pattern");
        drop(client);
        assert_eq!(served.join().expect("serve"), Some(Ask::Endless));
    }

    #[test]
    fn take_answers_the_count() {
        let (mut client, served) = asked(b'T');
        let sent: Vec<u8> = (0..BYTES as usize).map(|p| (p % PERIOD) as u8).collect();
        client.write_all(&sent).expect("send");
        client.shutdown(Shutdown::Write).expect("end");
        let mut count = [0u8; 8];
        client.read_exact(&mut count).expect("count");
        assert_eq!(u64::from_le_bytes(count), BYTES);
        assert_eq!(served.join().expect("serve"), Some(Ask::Take));
    }

    #[test]
    fn test_reject_a_wrong_byte_an_unknown_ask_and_a_client_that_leaves() {
        let (mut client, served) = asked(b'T');
        client.write_all(&[0, 1, 3]).expect("send");
        client.shutdown(Shutdown::Write).expect("end");
        assert_eq!(served.join().expect("serve"), None);

        let (_client, served) = asked(b'?');
        assert_eq!(served.join().expect("serve"), None);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let server = listener.accept().expect("accept").0;
        drop(client);
        assert_eq!(serve(server, BYTES), None);
    }

    #[test]
    fn the_summary_counts_by_ask() {
        let mut served = Served::default();
        for done in [Some(Ask::Whole), Some(Ask::Take), Some(Ask::Take), None] {
            served.count(done);
        }
        assert_eq!(served.json(), "{\"whole\":1,\"endless\":0,\"take\":2,\"broken\":1}\n");
    }
}
