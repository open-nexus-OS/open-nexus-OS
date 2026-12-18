// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab tls` — the lanes' TLS peer (TASK-0194 P2, RFC-0129). An HTTPS server on the
//! host built on an independent TLS implementation (not the device's provider), so a fetch that
//! succeeds was proven against foreign code. It picks the certificate by the name the client
//! asks for (SNI) from `<lab dir>/vhosts/<name>/{cert.der,key.der}` — the lab PKI of
//! `nx trust tls lab-init` — and answers every request with a fixed `200`. TLS 1.3 only.
//!
//! Its counters go to `--summary` (JSON) after every connection: `handshakes_ok`,
//! `handshakes_failed`, `requests`. A lane reads them to show that exactly the fetches it
//! expected sent a request — a client that refuses the certificate never completes the
//! handshake and never sends one. It prints no name and no address but its own `--listen`.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tools/nx/tests/trust_tls.rs (a real client against the lab's hosts)

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, ServerConnection};

use crate::error::{ExecResult, ExitClass, NxError};
use crate::trust_tls::{VHOST_CERT, VHOST_KEY};

/// What every request is answered with.
pub(crate) const BODY: &[u8] = b"lab tls ok\n";
/// A request head above this is not read further.
const REQUEST_MAX: usize = 8 * 1024;
/// A peer that stops talking does not hold the lab.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Args, Debug)]
pub(crate) struct TlsServeArgs {
    /// Where connections arrive, e.g. 127.0.0.1:8443 (the guest's 10.0.2.2:8443).
    #[arg(long)]
    pub(crate) listen: SocketAddr,
    /// The lab PKI's directory (`nx trust tls lab-init`).
    #[arg(long, default_value = "build/trust/tls-lab")]
    pub(crate) dir: PathBuf,
    /// JSON counters, rewritten after every connection.
    #[arg(long)]
    pub(crate) summary: Option<PathBuf>,
}

/// The lab's hosts by name.
#[derive(Debug)]
struct Vhosts(HashMap<String, Arc<CertifiedKey>>);

impl ResolvesServerCert for Vhosts {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.get(hello.server_name()?).cloned()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) handshakes_ok: u64,
    pub(crate) handshakes_failed: u64,
    pub(crate) requests: u64,
}

impl Counters {
    fn json(&self) -> String {
        format!(
            "{{\"handshakes_ok\":{},\"handshakes_failed\":{},\"requests\":{}}}\n",
            self.handshakes_ok, self.handshakes_failed, self.requests
        )
    }
}

fn invalid(msg: String) -> NxError {
    NxError::new(ExitClass::ValidationReject, msg)
}

/// The server configuration over every host under `<dir>/vhosts/`.
pub(crate) fn server_config(dir: &Path) -> Result<Arc<ServerConfig>, NxError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let vhosts = dir.join("vhosts");
    let entries = std::fs::read_dir(&vhosts).map_err(|_| {
        invalid(format!("{} holds no lab hosts (run `nx trust tls lab-init`)", dir.display()))
    })?;
    let mut hosts = HashMap::new();
    for entry in entries.flatten() {
        let (Ok(name), path) = (entry.file_name().into_string(), entry.path()) else { continue };
        let (Ok(cert), Ok(key)) =
            (std::fs::read(path.join(VHOST_CERT)), std::fs::read(path.join(VHOST_KEY)))
        else {
            continue;
        };
        let key = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))
            .map_err(|e| invalid(format!("a lab host's key does not load: {e}")))?;
        hosts.insert(name, Arc::new(CertifiedKey::new(vec![CertificateDer::from(cert)], key)));
    }
    if hosts.is_empty() {
        return Err(invalid(format!("{} holds no lab host", vhosts.display())));
    }
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NxError::new(ExitClass::Internal, e.to_string()))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Vhosts(hosts)));
    Ok(Arc::new(config))
}

/// One connection: the handshake, then one request and its answer. Counts what happened.
pub(crate) fn serve_one(config: &Arc<ServerConfig>, mut tcp: TcpStream, c: &mut Counters) {
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(mut conn) = ServerConnection::new(config.clone()) else {
        c.handshakes_failed += 1;
        return;
    };
    while conn.is_handshaking() {
        if conn.complete_io(&mut tcp).is_err() {
            // Tell the peer why when there is something to tell (an alert is queued).
            let _ = conn.write_tls(&mut tcp);
            c.handshakes_failed += 1;
            return;
        }
    }
    c.handshakes_ok += 1;
    let mut tls = rustls::Stream::new(&mut conn, &mut tcp);
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match tls.read(&mut buf) {
            Ok(n) if n > 0 && head.len() + n <= REQUEST_MAX => head.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    c.requests += 1;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        BODY.len()
    );
    if tls.write_all(response.as_bytes()).and_then(|()| tls.write_all(BODY)).is_ok() {
        let _ = tls.flush();
    }
    conn.send_close_notify();
    let _ = conn.complete_io(&mut tcp);
}

pub(crate) fn handle_tls(args: TlsServeArgs) -> ExecResult {
    let config = server_config(&args.dir)?;
    let listener = TcpListener::bind(args.listen)
        .map_err(|e| NxError::new(ExitClass::Usage, format!("cannot bind {}: {e}", args.listen)))?;
    eprintln!("[lab tls] answering on {}", args.listen);
    let mut counters = Counters::default();
    let summary = |c: &Counters| {
        let Some(path) = &args.summary else { return };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, c.json()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    };
    summary(&counters);
    loop {
        let Ok((tcp, _from)) = listener.accept() else { continue };
        serve_one(&config, tcp, &mut counters);
        summary(&counters);
    }
}
