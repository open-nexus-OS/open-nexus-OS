// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `nx trust tls` and `nx lab tls` end to end on the host (TASK-0194 P2, RFC-0129):
//! the lab PKI, its bundles through the device's parser, and the DEVICE's fetch client against
//! the lab server — the same seven fetches a lane runs on the device, with the same verdicts:
//! three leaf key types answer, four certificates are refused before any request is sent.
//! OWNERS: @tools-team
//! TEST_COVERAGE: this file

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fetch::{Fetch, FetchError, Limits, Step, Target};
use nexus_net::{NetError, TcpStream};
use nexus_tls::{ClientContext, Clock, Entropy, EntropyError, PinPolicy, Reject};

const NX: &str = env!("CARGO_BIN_EXE_nx");
/// 2027-01-01T00:00:00Z: inside every lab certificate's validity but the expired one's.
const NOW: u64 = 1_798_761_600;

fn nx(args: &[&str]) -> Output {
    Command::new(NX).args(args).output().expect("nx runs")
}

fn lab(dir: &Path) -> (String, String) {
    let (lab, tls) = (dir.join("lab"), dir.join("tls"));
    let (lab, tls) =
        (lab.to_str().expect("utf8").to_string(), tls.to_str().expect("utf8").to_string());
    let out = nx(&["trust", "tls", "lab-init", "--dir", &lab, "--out", &tls]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    (lab, tls)
}

/// The host's generator as the handshake's entropy.
struct OsEntropy;
impl Entropy for OsEntropy {
    fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError> {
        let mut f = std::fs::File::open("/dev/urandom").map_err(|_| EntropyError)?;
        f.read_exact(out).map_err(|_| EntropyError)
    }
}

struct FixedClock(u64);
impl Clock for FixedClock {
    fn unix_now(&self) -> Option<u64> {
        Some(self.0)
    }
}

/// A blocking socket behind the device library's stream trait.
struct StdTcp(std::net::TcpStream);
impl TcpStream for StdTcp {
    fn handle(&self) -> u32 {
        1
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        self.0.read(buf).map_err(|_| NetError::Disconnected)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError> {
        self.0.write(buf).map_err(|_| NetError::Disconnected)
    }
    fn close(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(lab: &str, summary: &Path) -> Server {
    // A free port: bound once to learn it, then handed to the server.
    let addr = TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr");
    let child = Command::new(NX)
        .args(["lab", "tls", "--listen", &addr.to_string(), "--dir", lab, "--summary"])
        .arg(summary)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("lab server starts");
    let started = Instant::now();
    while !summary.is_file() {
        assert!(started.elapsed() < Duration::from_secs(20), "the lab server wrote no summary");
        std::thread::sleep(Duration::from_millis(20));
    }
    Server { child, addr }
}

/// One fetch of `https://<host>/` with the device's client: the body, or why it was refused.
fn get(ctx: &ClientContext, addr: SocketAddr, host: &str) -> Result<(u16, Vec<u8>), FetchError> {
    let tcp = std::net::TcpStream::connect(addr).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
    let target = Target::parse(&format!("https://{host}/"))?;
    let tls = ctx.connect(target.host(), StdTcp(tcp)).map_err(FetchError::Tls)?;
    let mut fetch = Fetch::new(tls, &target, Limits { body_cap: 4096 });
    let (mut status, mut body) = (0u16, Vec::new());
    loop {
        match fetch.step(&mut |chunk| body.extend_from_slice(chunk))? {
            Step::Head(head) => status = head.code,
            Step::Done => return Ok((status, body)),
            Step::Pending => {}
        }
    }
}

fn counter(summary: &Path, key: &str) -> u64 {
    let text = std::fs::read_to_string(summary).expect("summary");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    v[key].as_u64().expect("counter")
}

#[test]
fn lab_init_is_idempotent_and_its_bundles_pass_the_device_parser() {
    let dir = tempfile::tempdir().expect("tmp");
    let (lab_dir, tls_dir) = lab(dir.path());
    let roots = std::fs::read(Path::new(&tls_dir).join("roots.bin")).expect("roots");
    let again = nx(&["trust", "tls", "lab-init", "--dir", &lab_dir, "--out", &tls_dir]);
    assert!(String::from_utf8_lossy(&again.stdout).contains("kept"));
    assert_eq!(std::fs::read(Path::new(&tls_dir).join("roots.bin")).expect("roots"), roots);
    let check = nx(&["trust", "tls", "check", &tls_dir]);
    assert!(check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("roots=1 pins=7"));
}

#[test]
fn private_keys_are_owner_only_and_stay_out_of_the_bundles() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tmp");
    let (lab_dir, tls_dir) = lab(dir.path());
    let mut keys = 0;
    for entry in walk(Path::new(&lab_dir)) {
        let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let is_key = name == "key.der" || name == "key.pem" || name.ends_with("-root.pem");
        if is_key {
            keys += 1;
            let mode = std::fs::metadata(&entry).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{name}");
        }
    }
    assert!(keys >= 2 + 7, "two roots and every host hold a key ({keys})");
    let listed: Vec<_> = walk(Path::new(&tls_dir));
    assert_eq!(listed.len(), 2, "the bundle directory holds the two bundles and nothing else");
    // The second root is no anchor: the roots bundle holds exactly the lab root.
    let roots = std::fs::read(Path::new(&tls_dir).join("roots.bin")).expect("roots");
    let rogue = std::fs::read(Path::new(&lab_dir).join("rogue-root.der")).expect("rogue");
    assert!(!roots.windows(rogue.len()).any(|w| w == rogue));
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).expect("dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn the_devices_client_fetches_three_key_types_and_refuses_four_certificates() {
    let dir = tempfile::tempdir().expect("tmp");
    let (lab_dir, tls_dir) = lab(dir.path());
    let summary = dir.path().join("lab-tls.json");
    let server = serve(&lab_dir, &summary);

    let read = |f: &str| std::fs::read(Path::new(&tls_dir).join(f)).expect("bundle");
    let trust = nexus_tls_os::SystemTrust::from_bytes(&read("roots.bin"), &read("pins.bin"))
        .expect("the device's parser takes the lab's bundles");
    let entropy: &'static OsEntropy = Box::leak(Box::new(OsEntropy));
    let ctx = ClientContext::new(
        entropy,
        Arc::new(FixedClock(NOW)),
        trust.store,
        trust.pins,
        PinPolicy::Required,
    )
    .expect("context");

    for host in ["ec.lab.test", "ed.lab.test", "rsa.lab.test"] {
        let (status, body) =
            get(&ctx, server.addr, host).unwrap_or_else(|e| panic!("{host}: {e:?}"));
        assert_eq!((status, body.as_slice()), (200, &b"lab tls ok\n"[..]), "{host}");
    }
    for (host, why) in [
        ("rogue.lab.test", Reject::BadChain),
        ("name.lab.test", Reject::NameMismatch),
        ("expired.lab.test", Reject::Expired),
        ("pin.lab.test", Reject::Unpinned),
    ] {
        assert_eq!(get(&ctx, server.addr, host), Err(FetchError::Tls(why)), "{host}");
    }
    // A name the lab does not serve gets no certificate: the server ends the handshake. (That
    // no packet leaves for a host without a pin entry is fetchd's precheck, proven there.)
    assert_eq!(get(&ctx, server.addr, "other.lab.test"), Err(FetchError::Tls(Reject::PeerAlert)));

    // The refused clients' alerts are on the server's side by now or will be within its timeout;
    // what the lane judges is exact: three handshakes completed, three requests arrived.
    assert_eq!(counter(&summary, "handshakes_ok"), 3);
    assert_eq!(counter(&summary, "requests"), 3);
}

#[test]
fn test_reject_pin_host_ip_literal() {
    let dir = tempfile::tempdir().expect("tmp");
    let spki = dir.path().join("spki.der");
    std::fs::write(&spki, b"synthetic").expect("write");
    let out = dir.path().join("out");
    for host in ["192.0.2.7", "2001:db8::7", "", "bad host"] {
        let pin = format!("{host}={}", spki.display());
        let got =
            nx(&["trust", "tls", "bundle", "--pin", &pin, "--out", out.to_str().expect("utf8")]);
        assert_eq!(got.status.code(), Some(3), "`{host}` is no DNS name");
    }
    assert!(!out.exists(), "a refused bundle writes nothing");
}

#[test]
fn test_reject_lab_dir_without_root() {
    let dir = tempfile::tempdir().expect("tmp");
    let empty = dir.path().to_str().expect("utf8");
    let got = nx(&["lab", "tls", "--listen", "127.0.0.1:0", "--dir", empty]);
    assert_eq!(got.status.code(), Some(3), "no lab hosts: the server does not start");
}

#[test]
fn an_empty_bundle_is_a_valid_trust_set_that_trusts_nothing() {
    let dir = tempfile::tempdir().expect("tmp");
    let out = dir.path().join("tls");
    let made = nx(&["trust", "tls", "bundle", "--out", out.to_str().expect("utf8")]);
    assert!(made.status.success());
    let check = nx(&["trust", "tls", "check", out.to_str().expect("utf8")]);
    assert!(String::from_utf8_lossy(&check.stdout).contains("roots=0 pins=0"));
}
