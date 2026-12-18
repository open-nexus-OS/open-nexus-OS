// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx trust tls` — the TLS trust set an image carries (RFC-0129 "Locations"). The
//! repository holds no root: the set is whatever `build/trust/tls/{roots.bin,pins.bin}` holds
//! at image build, and an image built without it trusts nothing.
//!
//! - `lab-init` creates a lab PKI once per build tree (an existing root is kept) and writes the
//!   two bundles for it. Private keys stay under the lab directory (mode 0600), are read only
//!   by `nx lab tls`, are never packed and never printed. The keys and certificates are made by
//!   `openssl` with the command forms of `userspace/nexus-tls/tests/fixtures/gen.sh`.
//! - `bundle` writes the two files from any roots and pins (the operator's own set).
//! - `check` parses a directory with the device's parser and prints counts and fingerprints.
//!
//! The lab's names are synthetic (`*.lab.test`): three leaf key types that fetch, and four that
//! must be refused — a second root, a wrong name, an expired leaf, a pin on another key.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tools/nx/tests/trust_tls.rs

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::{Args, Subcommand};
use nexus_tls::{Pin, PinEntry, PinSet, TrustStore};
use sha2::{Digest, Sha256};

use crate::error::{ExecResult, ExitClass, NxError};

pub(crate) const ROOTS_FILE: &str = "roots.bin";
pub(crate) const PINS_FILE: &str = "pins.bin";
/// A virtual host's files under `<lab dir>/vhosts/<name>/`.
pub(crate) const VHOST_CERT: &str = "cert.der";
pub(crate) const VHOST_KEY: &str = "key.der";

/// How a lab host's leaf is made and what its pin names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Issuer {
    Lab,
    Rogue,
}

struct LabHost {
    name: &'static str,
    /// `openssl genpkey` arguments of the leaf key.
    key: &'static [&'static str],
    issuer: Issuer,
    /// The pin entry names this root's key.
    pin: Issuer,
    /// notAfter (`YYYYMMDDHHMMSSZ`).
    not_after: &'static str,
    /// The server presents this host's chain instead of its own (`name.lab.test`).
    presents: Option<&'static str>,
}

const EC: &[&str] = &["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256"];
const NOT_BEFORE: &str = "20260101000000Z";
const NOT_AFTER: &str = "20360101000000Z";
/// Ends before the device clock's floor: expired at every valid device time.
const EXPIRED_AFTER: &str = "20260601000000Z";

const fn host(name: &'static str, key: &'static [&'static str]) -> LabHost {
    LabHost {
        name,
        key,
        issuer: Issuer::Lab,
        pin: Issuer::Lab,
        not_after: NOT_AFTER,
        presents: None,
    }
}

/// The lab: 1 root in the bundle, 7 pinned hosts.
const LAB_HOSTS: [LabHost; 7] = [
    host("ec.lab.test", EC),
    host("ed.lab.test", &["-algorithm", "ED25519"]),
    host("rsa.lab.test", &["-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"]),
    LabHost { issuer: Issuer::Rogue, ..host("rogue.lab.test", EC) },
    LabHost { not_after: EXPIRED_AFTER, ..host("expired.lab.test", EC) },
    LabHost { presents: Some("ec.lab.test"), ..host("name.lab.test", EC) },
    LabHost { pin: Issuer::Rogue, ..host("pin.lab.test", EC) },
];

#[derive(Args, Debug)]
pub(crate) struct TrustArgs {
    #[command(subcommand)]
    pub(crate) domain: TrustDomain,
}

#[derive(Subcommand, Debug)]
pub(crate) enum TrustDomain {
    /// The TLS trust set of an image: anchors and pins.
    Tls(TlsArgs),
}

#[derive(Args, Debug)]
pub(crate) struct TlsArgs {
    #[command(subcommand)]
    pub(crate) action: TlsAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum TlsAction {
    /// Create the lab PKI once per build tree and write its two bundles.
    LabInit(LabInitArgs),
    /// Write `roots.bin` and `pins.bin` from the given anchors and pins.
    Bundle(BundleArgs),
    /// Parse a directory's bundles with the device's parser; print counts and fingerprints.
    Check(CheckArgs),
}

#[derive(Args, Debug)]
pub(crate) struct LabInitArgs {
    /// The lab's directory (keys and certificates; never packed).
    #[arg(long, default_value = "build/trust/tls-lab")]
    pub(crate) dir: PathBuf,
    /// Where the two bundles go (the image build reads them from here).
    #[arg(long, default_value = "build/trust/tls")]
    pub(crate) out: PathBuf,
}

#[derive(Args, Debug)]
pub(crate) struct BundleArgs {
    /// A trust anchor: a certificate, DER.
    #[arg(long = "root")]
    pub(crate) roots: Vec<PathBuf>,
    /// `<host>=<file>`: the SubjectPublicKeyInfo (DER) a host's validated path must contain.
    #[arg(long = "pin")]
    pub(crate) pins: Vec<String>,
    #[arg(long)]
    pub(crate) out: PathBuf,
}

#[derive(Args, Debug)]
pub(crate) struct CheckArgs {
    pub(crate) dir: PathBuf,
}

fn usage(msg: String) -> NxError {
    NxError::new(ExitClass::Usage, msg)
}

fn reject(msg: String) -> NxError {
    NxError::new(ExitClass::ValidationReject, msg)
}

fn read(path: &Path) -> Result<Vec<u8>, NxError> {
    std::fs::read(path).map_err(|e| usage(format!("cannot read {}: {e}", path.display())))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), NxError> {
    std::fs::write(path, bytes).map_err(|e| usage(format!("cannot write {}: {e}", path.display())))
}

fn mkdir(path: &Path) -> Result<(), NxError> {
    std::fs::create_dir_all(path)
        .map_err(|e| usage(format!("cannot create {}: {e}", path.display())))
}

/// A private key file: readable by its owner alone.
fn lock(path: &Path) -> Result<(), NxError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| usage(format!("cannot restrict {}: {e}", path.display())))
}

/// Runs `openssl` in `dir`; its output is never shown (it may carry key material).
fn openssl(dir: &Path, args: &[&str]) -> Result<(), NxError> {
    let out = Command::new("openssl").args(args).current_dir(dir).output().map_err(|e| {
        NxError::new(ExitClass::MissingDependency, format!("openssl is not runnable: {e}"))
    })?;
    if out.status.success() {
        return Ok(());
    }
    let step = args.first().copied().unwrap_or("");
    Err(NxError::new(ExitClass::DelegateFailure, format!("openssl {step} failed ({})", out.status)))
}

/// A self-signed CA `<name>.pem` / `<name>.crt.pem` in `dir`.
fn make_root(dir: &Path, name: &str, cn: &str) -> Result<(), NxError> {
    let (key, crt) = (format!("{name}.pem"), format!("{name}.crt.pem"));
    let mut gen = vec!["genpkey"];
    gen.extend_from_slice(EC);
    gen.extend_from_slice(&["-out", &key]);
    openssl(dir, &gen)?;
    lock(&dir.join(&key))?;
    let subj = format!("/CN={cn}");
    openssl(
        dir,
        &[
            "req",
            "-new",
            "-x509",
            "-key",
            &key,
            "-subj",
            &subj,
            "-not_before",
            NOT_BEFORE,
            "-not_after",
            NOT_AFTER,
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-sha256",
            "-out",
            &crt,
        ],
    )?;
    let der = format!("{name}.der");
    openssl(dir, &["x509", "-in", &crt, "-outform", "DER", "-out", &der])?;
    let (pub_pem, spki) = (format!("{name}.pub.pem"), format!("{name}.spki.der"));
    openssl(dir, &["x509", "-in", &crt, "-noout", "-pubkey", "-out", &pub_pem])?;
    openssl(dir, &["pkey", "-pubin", "-in", &pub_pem, "-outform", "DER", "-out", &spki])
}

/// One host's leaf under `<dir>/vhosts/<name>/`, signed by the root `issuer` in `dir`.
fn make_leaf(dir: &Path, h: &LabHost, issuer: &str) -> Result<(), NxError> {
    let vhost = dir.join("vhosts").join(h.name);
    mkdir(&vhost)?;
    let at = |file: &str| format!("vhosts/{}/{file}", h.name);
    let (key, csr, crt, ext) = (at("key.pem"), at("leaf.csr"), at("leaf.crt.pem"), at("leaf.ext"));
    let mut gen = vec!["genpkey"];
    gen.extend_from_slice(h.key);
    gen.extend_from_slice(&["-out", &key]);
    openssl(dir, &gen)?;
    lock(&dir.join(&key))?;
    let key_usage = if h.name.starts_with("rsa.") {
        "critical,digitalSignature,keyEncipherment"
    } else {
        "critical,digitalSignature"
    };
    let ext_text = format!(
        "basicConstraints=critical,CA:FALSE\nkeyUsage={key_usage}\nextendedKeyUsage=serverAuth\n\
         subjectAltName=DNS:{}\n",
        h.name
    );
    write(&dir.join(&ext), ext_text.as_bytes())?;
    let subj = format!("/CN={}", h.name);
    openssl(dir, &["req", "-new", "-key", &key, "-subj", &subj, "-out", &csr])?;
    let (ca, ca_key) = (format!("{issuer}.crt.pem"), format!("{issuer}.pem"));
    openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            &ca,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-not_before",
            NOT_BEFORE,
            "-not_after",
            h.not_after,
            "-extfile",
            &ext,
            "-sha256",
            "-out",
            &crt,
        ],
    )?;
    openssl(dir, &["x509", "-in", &crt, "-outform", "DER", "-out", &at(VHOST_CERT)])?;
    openssl(
        dir,
        &["pkcs8", "-topk8", "-nocrypt", "-in", &key, "-outform", "DER", "-out", &at(VHOST_KEY)],
    )?;
    lock(&dir.join(at(VHOST_KEY)))
}

fn root_name(i: Issuer) -> &'static str {
    match i {
        Issuer::Lab => "lab-root",
        Issuer::Rogue => "rogue-root",
    }
}

/// The lab's two bundles from what `dir` holds: the lab root alone is an anchor.
pub(crate) fn lab_bundles(dir: &Path) -> Result<(Vec<u8>, Vec<u8>), NxError> {
    let root = dir.join("lab-root.der");
    if !root.is_file() {
        return Err(reject(format!(
            "{} holds no lab root (run `nx trust tls lab-init`)",
            dir.display()
        )));
    }
    let root_der = read(&root)?;
    let pin_of = |i: Issuer| -> Result<Pin, NxError> {
        Ok(PinSet::spki_sha256(&read(&dir.join(format!("{}.spki.der", root_name(i))))?))
    };
    let (lab_pin, rogue_pin) = ([pin_of(Issuer::Lab)?], [pin_of(Issuer::Rogue)?]);
    let entries: Vec<PinEntry<'_>> = LAB_HOSTS
        .iter()
        .map(|h| PinEntry {
            host: h.name,
            include_subdomains: false,
            pins: if h.pin == Issuer::Lab { &lab_pin } else { &rogue_pin },
        })
        .collect();
    let roots = TrustStore::encode_bundle(&[&root_der])
        .map_err(|e| reject(format!("the lab root does not encode: {e}")))?;
    let pins = PinSet::encode_bundle(&entries)
        .map_err(|e| reject(format!("the lab pins do not encode: {e}")))?;
    Ok((roots, pins))
}

fn lab_init(args: LabInitArgs) -> ExecResult {
    mkdir(&args.dir)?;
    let fresh = !args.dir.join("lab-root.der").is_file();
    if fresh {
        make_root(&args.dir, "lab-root", "lab root")?;
        make_root(&args.dir, "rogue-root", "lab second root")?;
        for h in LAB_HOSTS.iter().filter(|h| h.presents.is_none()) {
            make_leaf(&args.dir, h, root_name(h.issuer))?;
        }
        for h in &LAB_HOSTS {
            let Some(other) = h.presents else { continue };
            let (from, to) =
                (args.dir.join("vhosts").join(other), args.dir.join("vhosts").join(h.name));
            mkdir(&to)?;
            for file in [VHOST_CERT, VHOST_KEY] {
                write(&to.join(file), &read(&from.join(file))?)?;
            }
            lock(&to.join(VHOST_KEY))?;
        }
    }
    let (roots, pins) = lab_bundles(&args.dir)?;
    mkdir(&args.out)?;
    write(&args.out.join(ROOTS_FILE), &roots)?;
    write(&args.out.join(PINS_FILE), &pins)?;
    let what = if fresh { "created" } else { "kept" };
    let msg = format!(
        "lab PKI {what} in {} (keys stay there, mode 0600)\nbundles: {} (roots=1 pins={})",
        args.dir.display(),
        args.out.display(),
        LAB_HOSTS.len()
    );
    Ok((ExitClass::Success, msg, false, None))
}

/// `<host>=<file>` of `--pin`. A pin names a DNS name: an address has no entry on the device.
pub(crate) fn parse_pin(arg: &str) -> Result<(String, PathBuf), NxError> {
    let (host, file) = arg
        .split_once('=')
        .ok_or_else(|| usage(format!("--pin wants <host>=<file>, got `{arg}`")))?;
    let host = host.trim().to_ascii_lowercase();
    let is_ip = host.parse::<std::net::IpAddr>().is_ok();
    let dns = !host.is_empty()
        && host
            .split('.')
            .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if is_ip || !dns {
        return Err(reject(format!("a pin names a DNS host name, not `{host}`")));
    }
    Ok((host, PathBuf::from(file)))
}

fn bundle(args: BundleArgs) -> ExecResult {
    let ders = args.roots.iter().map(|p| read(p)).collect::<Result<Vec<_>, _>>()?;
    let refs: Vec<&[u8]> = ders.iter().map(Vec::as_slice).collect();
    let roots =
        TrustStore::encode_bundle(&refs).map_err(|e| reject(format!("roots refused: {e}")))?;
    let mut hosts: Vec<(String, Vec<Pin>)> = Vec::new();
    for arg in &args.pins {
        let (host, file) = parse_pin(arg)?;
        let pin = PinSet::spki_sha256(&read(&file)?);
        match hosts.iter_mut().find(|(h, _)| *h == host) {
            Some((_, pins)) => pins.push(pin),
            None => hosts.push((host, vec![pin])),
        }
    }
    let entries: Vec<PinEntry<'_>> = hosts
        .iter()
        .map(|(host, pins)| PinEntry { host, include_subdomains: false, pins })
        .collect();
    let pins = PinSet::encode_bundle(&entries).map_err(|e| reject(format!("pins refused: {e}")))?;
    mkdir(&args.out)?;
    write(&args.out.join(ROOTS_FILE), &roots)?;
    write(&args.out.join(PINS_FILE), &pins)?;
    let msg =
        format!("bundles: {} (roots={} pins={})", args.out.display(), refs.len(), entries.len());
    Ok((ExitClass::Success, msg, false, None))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn check(args: CheckArgs) -> ExecResult {
    let (roots, pins) = (read(&args.dir.join(ROOTS_FILE))?, read(&args.dir.join(PINS_FILE))?);
    let trust = nexus_tls_os::SystemTrust::from_bytes(&roots, &pins)
        .map_err(|e| reject(format!("the device's parser refuses {}: {e}", args.dir.display())))?;
    let (n_roots, n_pins) = trust.counts();
    let mut out = format!("{}: roots={n_roots} pins={n_pins}", args.dir.display());
    for (file, bytes) in [(ROOTS_FILE, &roots), (PINS_FILE, &pins)] {
        let _ = write!(
            out,
            "\n  {file}  {} bytes  sha256 {}",
            bytes.len(),
            hex(&Sha256::digest(bytes))
        );
    }
    Ok((ExitClass::Success, out, false, None))
}

pub(crate) fn handle_trust(args: TrustArgs) -> ExecResult {
    let TrustDomain::Tls(tls) = args.domain;
    match tls.action {
        TlsAction::LabInit(a) => lab_init(a),
        TlsAction::Bundle(a) => bundle(a),
        TlsAction::Check(a) => check(a),
    }
}
