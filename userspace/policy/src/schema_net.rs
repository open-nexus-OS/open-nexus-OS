// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network value grammar of RFC-0091 §1 — port specs and CIDRs — as a child of
//! `schema.rs` (loaded by `#[path]` so policyd's `build.rs`/`lib.rs`, which include `schema.rs`
//! by path, resolve the same file). `net.bind` takes numeric ports only; `net.connect` also takes
//! [`ECHO_PORT_TOKEN`], `PING`'s ICMP echo, carried as port 0 (amendment 2026-12-10). No numeric
//! spec reaches 0, so only a rule that names `echo` admits it.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/schema_corpus.rs (`ok_connect_echo`, `reject_echo_in_bind`,
//!   `reject_port_zero`), `crate::tests`
//! RFC: docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md

use super::{PortRange, SchemaError, ECHO_PORT_TOKEN, MAX_PORT_RANGES_PER_RULE};

fn parse_port(s: &str, spec: &str) -> Result<u16, SchemaError> {
    let v: u16 = s.parse().map_err(|_| SchemaError::BadPort(spec.to_string()))?;
    if v == 0 {
        return Err(SchemaError::BadPort(spec.to_string()));
    }
    Ok(v)
}

/// `"n"` or `"a-b"` (inclusive, ascending, 1..=65535).
fn parse_port_range(spec: &str) -> Result<PortRange, SchemaError> {
    let s = spec.trim();
    let (min, max) = match s.split_once('-') {
        Some((a, b)) => (parse_port(a.trim(), spec)?, parse_port(b.trim(), spec)?),
        None => {
            let p = parse_port(s, spec)?;
            (p, p)
        }
    };
    if min > max {
        return Err(SchemaError::BadPort(spec.to_string()));
    }
    Ok(PortRange { min, max })
}

/// One `net.connect` port spec: [`ECHO_PORT_TOKEN`] (= `{0, 0}`) or a [`parse_port_range`] spec.
fn parse_connect_port_range(spec: &str) -> Result<PortRange, SchemaError> {
    if spec.trim() == ECHO_PORT_TOKEN {
        return Ok(PortRange { min: 0, max: 0 });
    }
    parse_port_range(spec)
}

fn parse_port_list(
    list: &[String],
    one: fn(&str) -> Result<PortRange, SchemaError>,
) -> Result<Vec<PortRange>, SchemaError> {
    if list.is_empty() {
        return Err(SchemaError::NoPortRanges);
    }
    if list.len() > MAX_PORT_RANGES_PER_RULE {
        return Err(SchemaError::TooManyPortRanges {
            count: list.len(),
            max: MAX_PORT_RANGES_PER_RULE,
        });
    }
    list.iter().map(|s| one(s)).collect()
}

/// `net.bind` ports: numeric only (`"echo"` is `BadPort` here).
pub(super) fn parse_ports(list: &[String]) -> Result<Vec<PortRange>, SchemaError> {
    parse_port_list(list, parse_port_range)
}

/// `net.connect` ports: numeric or [`ECHO_PORT_TOKEN`].
pub(super) fn parse_connect_ports(list: &[String]) -> Result<Vec<PortRange>, SchemaError> {
    parse_port_list(list, parse_connect_port_range)
}

/// `"a.b.c.d/n"` with canonical host bits (`10.0.2.1/24` is rejected).
pub fn parse_cidr(spec: &str) -> Result<([u8; 4], u8), SchemaError> {
    let bad = || SchemaError::BadCidr(spec.to_string());
    let (addr, len) = spec.trim().split_once('/').ok_or_else(bad)?;
    let len: u8 = len.parse().map_err(|_| bad())?;
    if len > 32 {
        return Err(bad());
    }
    let mut octets = [0u8; 4];
    let mut count = 0;
    for part in addr.split('.') {
        if count == 4 || part.is_empty() || part.len() > 3 {
            return Err(bad());
        }
        octets[count] = part.parse().map_err(|_| bad())?;
        count += 1;
    }
    if count != 4 {
        return Err(bad());
    }
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - u32::from(len)) };
    if u32::from_be_bytes(octets) & !mask != 0 {
        return Err(bad());
    }
    Ok((octets, len))
}
