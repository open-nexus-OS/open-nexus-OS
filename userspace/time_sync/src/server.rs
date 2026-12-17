// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The `time.server` setting (RFC-0131 "Server candidates"): empty, or `host[:port]` where host
//! is a dotted IPv4 address or a DNS name (labels 1..=63 of letters, digits and hyphens, not
//! starting or ending with a hyphen, at most 253 bytes); the port defaults to 123. One parser
//! for settingsd's validation and time-syncd's use, bounded before it looks at a byte.

/// The port a server is asked on unless the setting names one.
pub const NTP_PORT: u16 = 123;
/// The longest setting accepted: a name of 253 bytes, a colon, five digits.
pub const MAX_SETTING_LEN: usize = 253 + 6;
/// The default server when neither the setting nor the lease names one (operator 2026-12-16).
pub const DEFAULT_SERVER: &str = "pool.ntp.org";

/// Where a candidate is: an address, or a name the stack's resolver answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host<'a> {
    Addr([u8; 4]),
    Name(&'a str),
}

/// A parsed setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Server<'a> {
    pub host: Host<'a>,
    pub port: u16,
}

/// Why a setting was refused (settingsd answers it; time-syncd never sees one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadServer {
    TooLong,
    Port,
    Name,
}

/// Parses a setting. `Ok(None)`: empty, no server configured.
pub fn parse(setting: &str) -> Result<Option<Server<'_>>, BadServer> {
    if setting.len() > MAX_SETTING_LEN {
        return Err(BadServer::TooLong);
    }
    if setting.is_empty() {
        return Ok(None);
    }
    let (host, port) = match setting.rsplit_once(':') {
        Some((host, port)) => (host, parse_port(port)?),
        None => (setting, NTP_PORT),
    };
    let host = match parse_addr(host) {
        Some(addr) => Host::Addr(addr),
        None if is_name(host) => Host::Name(host),
        None => return Err(BadServer::Name),
    };
    Ok(Some(Server { host, port }))
}

fn parse_port(text: &str) -> Result<u16, BadServer> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BadServer::Port);
    }
    match text.parse::<u16>() {
        Ok(0) | Err(_) => Err(BadServer::Port),
        Ok(port) => Ok(port),
    }
}

/// A dotted quad of four decimal octets, no leading zeros beyond a single `0`.
pub fn parse_addr(text: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = text.split('.');
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if part.len() > 1 && part.starts_with('0') {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// A DNS name as the stack's resolver accepts it (RFC-0105 `RESOLVE`).
pub fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 253
        && text.split('.').all(|label| {
            let bytes = label.as_bytes();
            !bytes.is_empty()
                && bytes.len() <= 63
                && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
                && bytes[0] != b'-'
                && bytes[bytes.len() - 1] != b'-'
        })
        && !text.split('.').all(|label| label.bytes().all(|b| b.is_ascii_digit()))
}
