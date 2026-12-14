// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Pins (RFC-0129 §Pins, bundle kind 2): per host, SHA-256 hashes over a full
//! SubjectPublicKeyInfo DER. A host's set matches if any certificate of the VALIDATED path
//! matches; pins narrow chain validation and never replace it.

use crate::bundle::{self, Reader, KIND_PINS};
use crate::Reject;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

/// At most this many pinned hosts in one set.
pub const MAX_PIN_HOSTS: usize = 64;
/// At most this many pins per host.
pub const MAX_PINS_PER_HOST: usize = 8;
/// A DNS name is at most 253 bytes.
pub const MAX_HOST_LEN: usize = 253;
// Both counts travel as one byte in the bundle.
const _: () = assert!(MAX_PINS_PER_HOST <= u8::MAX as usize);
const _: () = assert!(MAX_HOST_LEN <= u8::MAX as usize);
const FLAG_SUBDOMAINS: u8 = 0x01;

/// One pin: SHA-256 over a SubjectPublicKeyInfo DER.
pub type Pin = [u8; 32];

/// Whether a host without a pin entry is refused (`Required`, the default for system services)
/// or validated by its chain alone (`WhereDeclared`, for web content).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PinPolicy {
    #[default]
    Required,
    WhereDeclared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PinHost {
    host: String,
    include_subdomains: bool,
    pins: Vec<Pin>,
}

/// One pin entry for `PinSet::encode_bundle`.
#[derive(Clone, Copy, Debug)]
pub struct PinEntry<'a> {
    pub host: &'a str,
    pub include_subdomains: bool,
    pub pins: &'a [Pin],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinSet {
    hosts: Vec<PinHost>,
}

impl PinSet {
    /// The empty set: with `PinPolicy::Required` every host is then `Unpinned`.
    pub fn empty() -> Self {
        Self::default()
    }

    /// SHA-256 over a full SubjectPublicKeyInfo DER: the value a pin holds.
    pub fn spki_sha256(spki_der: &[u8]) -> Pin {
        Sha256::digest(spki_der).into()
    }

    /// Loads a pins bundle. Refuses a bad header, counts above their bounds, a host that is not a
    /// lowercase ASCII DNS name, a host listed twice, an entry without pins, trailing bytes.
    pub fn from_bundle(bytes: &[u8]) -> Result<Self, Reject> {
        let (count, mut r) = Reader::open(bytes, KIND_PINS)?;
        let count = usize::from(count);
        if count > MAX_PIN_HOSTS {
            return Err(Reject::Oversize);
        }
        let mut hosts: Vec<PinHost> = Vec::with_capacity(count);
        for _ in 0..count {
            let flags = r.u8()?;
            if flags & !FLAG_SUBDOMAINS != 0 {
                return Err(Reject::BadEncoding);
            }
            let host_len = usize::from(r.u8()?);
            let host = valid_host(r.take(host_len)?)?;
            if hosts.iter().any(|h| h.host == host) {
                return Err(Reject::BadEncoding);
            }
            let n = usize::from(r.u8()?);
            if n == 0 {
                return Err(Reject::BadEncoding);
            }
            if n > MAX_PINS_PER_HOST {
                return Err(Reject::Oversize);
            }
            let mut pins = Vec::with_capacity(n);
            for _ in 0..n {
                let mut pin = [0u8; 32];
                pin.copy_from_slice(r.take(32)?);
                pins.push(pin);
            }
            hosts.push(PinHost { host, include_subdomains: flags & FLAG_SUBDOMAINS != 0, pins });
        }
        r.finish()?;
        Ok(Self { hosts })
    }

    /// Writes a pins bundle; refuses what `from_bundle` would refuse to read back.
    pub fn encode_bundle(entries: &[PinEntry<'_>]) -> Result<Vec<u8>, Reject> {
        if entries.len() > MAX_PIN_HOSTS {
            return Err(Reject::Oversize);
        }
        let mut out = bundle::header(KIND_PINS, entries.len())?;
        for e in entries {
            let host = valid_host(e.host.as_bytes())?;
            if e.pins.is_empty() {
                return Err(Reject::BadEncoding);
            }
            if e.pins.len() > MAX_PINS_PER_HOST {
                return Err(Reject::Oversize);
            }
            out.push(if e.include_subdomains { FLAG_SUBDOMAINS } else { 0 });
            out.push(host.len() as u8);
            out.extend_from_slice(host.as_bytes());
            out.push(e.pins.len() as u8);
            for pin in e.pins {
                out.extend_from_slice(pin);
            }
        }
        Self::from_bundle(&out)?;
        Ok(out)
    }

    /// The pins that apply to `host`: its own entry, else the longest parent entry that includes
    /// subdomains. `host` is compared in lowercase.
    pub fn for_host(&self, host: &str) -> Option<&[Pin]> {
        let mut best: Option<&PinHost> = None;
        for h in &self.hosts {
            if eq_ignore_case(&h.host, host) {
                return Some(&h.pins);
            }
            if h.include_subdomains
                && is_subdomain(host, &h.host)
                && best.is_none_or(|b| h.host.len() > b.host.len())
            {
                best = Some(h);
            }
        }
        best.map(|h| h.pins.as_slice())
    }

    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }
}

fn valid_host(raw: &[u8]) -> Result<String, Reject> {
    let ok_len = !raw.is_empty() && raw.len() <= MAX_HOST_LEN;
    let ok_bytes = raw
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'.');
    let ok_shape =
        !raw.starts_with(b".") && !raw.ends_with(b".") && !raw.windows(2).any(|w| w == b"..");
    if !(ok_len && ok_bytes && ok_shape) {
        return Err(Reject::BadEncoding);
    }
    // Every byte is ASCII, so this cannot fail; refuse instead of unwrapping regardless.
    core::str::from_utf8(raw).map(String::from).map_err(|_| Reject::BadEncoding)
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x == y.to_ascii_lowercase())
}

/// `host` is a strict subdomain of `parent` (label boundary, case-insensitive).
fn is_subdomain(host: &str, parent: &str) -> bool {
    host.len() > parent.len() + 1 && {
        let cut = host.len() - parent.len();
        host.as_bytes()[cut - 1] == b'.' && eq_ignore_case(parent, &host[cut..])
    }
}
