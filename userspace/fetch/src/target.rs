// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The fetch target: an https URL, bounded and checked before anything connects (RFC-0129
//! §Fetch). Plain http, userinfo and anything but a DNS name or a dotted IPv4 host are refused.

use crate::{FetchError, MAX_HOST_LEN, MAX_URL_LEN};
use alloc::string::String;
use alloc::vec::Vec;

const DEFAULT_PORT: u16 = 443;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    host: String,
    port: u16,
    path: String,
}

impl Target {
    /// Parses `https://host[:port][/path][?query][#fragment]`; the fragment is dropped (it never
    /// travels), the host is lowercased.
    pub fn parse(url: &str) -> Result<Self, FetchError> {
        if url.len() > MAX_URL_LEN {
            return Err(FetchError::UrlTooLong);
        }
        let rest = strip_scheme(url)?;
        let rest = rest.split('#').next().unwrap_or("");
        let (authority, path) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err(FetchError::HostSyntax);
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, parse_port(p)?),
            None => (authority, DEFAULT_PORT),
        };
        let host = valid_host(host)?;
        if !path.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(FetchError::PathSyntax);
        }
        let path =
            if path.starts_with('?') { alloc::format!("/{path}") } else { String::from(path) };
        Ok(Self { host, port, path })
    }

    /// The name TLS validates and the `Host` header carries.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// The HTTP/1.1 request bytes: GET, the Host header, `Connection: close`.
    pub fn request(&self) -> Vec<u8> {
        let host = if self.port == DEFAULT_PORT {
            self.host.clone()
        } else {
            alloc::format!("{}:{}", self.host, self.port)
        };
        alloc::format!(
            "GET {} HTTP/1.1\r\nHost: {host}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
            self.path
        )
        .into_bytes()
    }
}

fn strip_scheme(url: &str) -> Result<&str, FetchError> {
    let (scheme, rest) = url.split_once("://").ok_or(FetchError::PlaintextScheme)?;
    if scheme.eq_ignore_ascii_case("https") {
        Ok(rest)
    } else {
        Err(FetchError::PlaintextScheme)
    }
}

fn parse_port(p: &str) -> Result<u16, FetchError> {
    if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err(FetchError::HostSyntax);
    }
    match p.parse::<u16>() {
        Ok(0) | Err(_) => Err(FetchError::HostSyntax),
        Ok(n) => Ok(n),
    }
}

fn valid_host(h: &str) -> Result<String, FetchError> {
    let ok = !h.is_empty()
        && h.len() <= MAX_HOST_LEN
        && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !h.starts_with('.')
        && !h.ends_with('.')
        && !h.contains("..")
        && h.split('.').all(|l| l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-'));
    if ok {
        Ok(h.to_ascii_lowercase())
    } else {
        Err(FetchError::HostSyntax)
    }
}
