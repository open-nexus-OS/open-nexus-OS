// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0091 §1 `[abi_profile.<subject>]` schema v2 — the ONE
//! grammar both parsers accept. The host `policy` crate uses it as a
//! module; policyd's `build.rs` includes this file by path so the OS
//! table is compiled from the identical rules (no second parser). It
//! depends on `serde` only. Raw TOML shapes deserialize here; `compile`
//! validates them into the pure, canonical `Profile` (no nexus-abi
//! dependency — the matcher types live in `source/libs/nexus-abi`).
//! v1 keys (`statefs_put_allow_prefix`, `net_bind_min_port`) transcode to
//! v2 rules with `epoch = 0`; mixing v1 keys with v2 sections is an error.
//! Prefixes are bounded literals — any pattern syntax is rejected
//! (`test_reject_regex_dos`). ADR-0107's `[remote."<id>"]` rows compile in `schema_remote.rs`.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/schema_corpus.rs over `policies/tests/*.toml`
//! RFC: docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md

use std::fmt;

use serde::{Deserialize, Serialize};

// By `#[path]`: policyd includes this file by path, where a plain `mod` would resolve elsewhere.
#[path = "schema_net.rs"]
mod net;
pub use net::parse_cidr;
use net::{parse_connect_ports, parse_ports};
// ADR-0107 remote principals: the core-only decision and its grammar (both by `#[path]`, as above).
#[path = "schema_remote.rs"]
pub mod remote;
#[path = "remote_rights.rs"]
pub mod remote_rights;

/// Rules per subject (mirrors `nexus_abi::abi_filter::MAX_RULES`).
pub const MAX_RULES: usize = 24;
/// Longest statefs prefix (mirrors `MAX_PATH_PREFIX_BYTES`).
pub const MAX_PATH_PREFIX_BYTES: usize = 64;
/// Port ranges per rule (mirrors `MAX_PORT_RANGES_PER_RULE`).
pub const MAX_PORT_RANGES_PER_RULE: usize = 4;

/// Prefixes per `[quota]` rule (RFC-0072 amendment).
pub const MAX_QUOTA_PREFIXES: usize = 8;
/// Quota rules a build carries.
pub const MAX_QUOTA_RULES: usize = 16;

/// RFC-0092 / ADR-0061 (amended 2026-12-10): the NIC-facing fronts, the only subjects whose
/// profile may allow a non-loopback bind — `ingressd` for exposure intents, `dsoftbusd` for
/// DSoftBus discovery and sessions (on the ports its profile names).
pub const NIC_FACING_SUBJECTS: &[&str] = &["ingressd", "dsoftbusd"];

/// The port token of `net.connect` that names `PING`'s ICMP echo (carried as port 0).
pub const ECHO_PORT_TOKEN: &str = "echo";

/// Whether `subject` is one of [`NIC_FACING_SUBJECTS`] (case- and space-insensitive).
pub fn is_nic_facing(subject: &str) -> bool {
    let s = subject.trim();
    NIC_FACING_SUBJECTS.iter().any(|f| f.eq_ignore_ascii_case(s))
}

/// Bytes that would read as pattern syntax; a prefix is a literal.
const PATTERN_BYTES: &[u8] = b"*?[]{}()|^$+\\";

/// `[abi_profile.<subject>]` as authored (v1 keys and v2 sections).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAbiProfile {
    #[serde(default)]
    pub epoch: Option<u32>,
    #[serde(default)]
    pub limits: Option<RawLimits>,
    #[serde(default)]
    pub statefs: Vec<RawStatefsRule>,
    #[serde(default)]
    pub net: Option<RawNet>,
    /// v1 key (transcoded).
    #[serde(default)]
    pub statefs_put_allow_prefix: Option<String>,
    /// v1 key (transcoded).
    #[serde(default)]
    pub net_bind_min_port: Option<u16>,
}

/// `[abi_profile.<subject>.limits]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawLimits {
    #[serde(default)]
    pub deadline_ms: Option<u32>,
    #[serde(default)]
    pub max_payload: Option<u32>,
}

/// `[[abi_profile.<subject>.statefs]]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawStatefsRule {
    pub action: String,
    pub prefix: String,
    #[serde(default)]
    pub max_payload: Option<u32>,
}

/// `[abi_profile.<subject>.net]` container for `bind` / `connect` arrays.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawNet {
    #[serde(default)]
    pub bind: Vec<RawBindRule>,
    #[serde(default)]
    pub connect: Vec<RawConnectRule>,
}

/// `[[abi_profile.<subject>.net.bind]]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBindRule {
    pub action: String,
    pub ports: Vec<String>,
    #[serde(default)]
    pub address: Option<String>,
}

/// `[[abi_profile.<subject>.net.connect]]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawConnectRule {
    pub action: String,
    pub cidr: String,
    pub ports: Vec<String>,
}

/// `[quota."<subject>"]` as authored (RFC-0072 amendment, TASK-0043).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawQuota {
    pub prefixes: Vec<String>,
    pub soft_bytes: u64,
    pub hard_bytes: u64,
}

/// A validated quota declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quota {
    pub prefixes: Vec<String>,
    pub soft_bytes: u64,
    pub hard_bytes: u64,
}

/// Rule verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Action {
    Deny,
    Allow,
}

/// `net.bind` address class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AddressClass {
    Loopback,
    Any,
}

/// Inclusive port range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PortRange {
    pub min: u16,
    pub max: u16,
}

/// Subject-wide ceilings; `0` = unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub deadline_ms: u32,
    pub max_payload: u32,
}

/// One compiled rule (authored order preserved; precedence is order-free).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Rule {
    Statefs { action: Action, prefix: String, max_payload: u32 },
    NetBind { action: Action, address: AddressClass, ports: Vec<PortRange> },
    NetConnect { action: Action, cidr: [u8; 4], cidr_len: u8, ports: Vec<PortRange> },
}

/// A validated, canonical subject profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub epoch: u32,
    pub limits: Option<Limits>,
    pub rules: Vec<Rule>,
}

/// Schema rejects (stable vocabulary; every variant is a parse error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    MixedVersions,
    EmptyPrefix,
    PrefixNotAbsolute(String),
    PrefixNotCanonical(String),
    PrefixTooLong {
        len: usize,
        max: usize,
    },
    PrefixPatternSyntax {
        prefix: String,
        byte: char,
    },
    UnknownAction(String),
    UnknownAddress(String),
    BadPort(String),
    NoPortRanges,
    TooManyPortRanges {
        count: usize,
        max: usize,
    },
    BadCidr(String),
    TooManyRules {
        count: usize,
        max: usize,
    },
    RuleLimitAboveProfile {
        rule: u32,
        profile: u32,
    },
    QuotaNoPrefixes,
    QuotaTooManyPrefixes {
        count: usize,
        max: usize,
    },
    QuotaLimits {
        soft: u64,
        hard: u64,
    },
    QuotaOverlap {
        a: String,
        b: String,
    },
    TooManyQuotas {
        count: usize,
        max: usize,
    },
    /// `[[net.bind]] action = "allow" address = "any"` for a subject other than
    /// the NIC-facing fronts (RFC-0092 §2, ADR-0061 as amended).
    AnyBindNeedsGateway {
        subject: String,
    },
    // RFC-0092 §1 `[[expose]]` grammar (`expose.rs`).
    ExposeUnknownProto(String),
    ExposeUnknownTls(String),
    /// `tls = "tls" | "mtls"`: the slot is contracted, not delivered.
    ExposeTlsUnsupported(String),
    ExposeBadPort {
        field: &'static str,
    },
    ExposeNoCidrs,
    ExposeTooManyCidrs {
        count: usize,
        max: usize,
    },
    ExposeRate {
        rate_per_s: u32,
        burst: u32,
    },
    ExposeTooMany {
        subject: String,
        count: usize,
        max: usize,
    },
    ExposeTooManyTotal {
        count: usize,
        max: usize,
    },
    /// Two exposures share `(port, proto)` — a port has exactly one owner.
    ExposeDuplicate {
        port: u16,
        proto: &'static str,
    },
    // ADR-0107 `[remote."<id>"]` grammar (`schema_remote.rs`).
    /// The id is not 32 lowercase hex characters.
    RemoteBadId(String),
    /// A right outside the closed remote vocabulary (a local capability is one).
    RemoteRight {
        id: String,
        right: String,
    },
    RemoteDuplicateRight {
        id: String,
        right: String,
    },
    RemoteNoRights {
        id: String,
    },
    TooManyRemotes {
        count: usize,
        max: usize,
    },
    // A build-time remote overlay (ADR-0107 amendment 2026-12-18, `schema_remote.rs`).
    /// An overlay row must be bound to a range.
    OverlayNoCidr {
        id: String,
    },
    /// An overlay row's range lies outside 10/8, 172.16/12 and 192.168/16.
    OverlayCidrNotPrivate {
        id: String,
    },
    /// An overlay names an id the policy already names: it adds principals, it changes none.
    OverlayIdNamed {
        id: String,
    },
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MixedVersions => write!(f, "profile mixes v1 keys with v2 sections"),
            Self::EmptyPrefix => write!(f, "statefs prefix is empty"),
            Self::PrefixNotAbsolute(p) => write!(f, "statefs prefix is not absolute: {p:?}"),
            Self::PrefixNotCanonical(p) => write!(f, "statefs prefix is not canonical: {p:?}"),
            Self::PrefixTooLong { len, max } => {
                write!(f, "statefs prefix too long: len={len} max={max}")
            }
            Self::PrefixPatternSyntax { prefix, byte } => {
                write!(f, "statefs prefix {prefix:?} contains pattern syntax {byte:?}")
            }
            Self::UnknownAction(a) => write!(f, "unknown action {a:?} (allow|deny)"),
            Self::UnknownAddress(a) => write!(f, "unknown address {a:?} (loopback|any)"),
            Self::BadPort(p) => write!(f, "bad port spec {p:?} (\"n\" or \"a-b\", 1..=65535)"),
            Self::NoPortRanges => write!(f, "rule has no port ranges"),
            Self::TooManyPortRanges { count, max } => {
                write!(f, "too many port ranges: {count} > {max}")
            }
            Self::BadCidr(c) => write!(f, "bad IPv4 CIDR {c:?}"),
            Self::TooManyRules { count, max } => write!(f, "too many rules: {count} > {max}"),
            Self::RuleLimitAboveProfile { rule, profile } => {
                write!(f, "rule max_payload {rule} exceeds limits.max_payload {profile}")
            }
            Self::QuotaNoPrefixes => write!(f, "quota declares no prefixes"),
            Self::QuotaTooManyPrefixes { count, max } => {
                write!(f, "quota declares too many prefixes: {count} > {max}")
            }
            Self::QuotaLimits { soft, hard } => {
                write!(f, "quota limits invalid: soft={soft} hard={hard} (need 0 < soft ≤ hard)")
            }
            Self::QuotaOverlap { a, b } => {
                write!(f, "quota prefix sets overlap: {a:?} and {b:?}")
            }
            Self::TooManyQuotas { count, max } => write!(f, "too many quotas: {count} > {max}"),
            Self::AnyBindNeedsGateway { subject } => write!(
                f,
                "net.bind address=\"any\" is reserved for the NIC-facing fronts ({}); {subject:?} must declare an [[expose]] intent instead",
                NIC_FACING_SUBJECTS.join(", ")
            ),
            Self::ExposeUnknownProto(p) => write!(f, "unknown expose proto {p:?} (tcp|udp)"),
            Self::ExposeUnknownTls(t) => write!(f, "unknown expose tls {t:?} (none|tls|mtls)"),
            Self::ExposeTlsUnsupported(t) => {
                write!(f, "expose tls={t:?} is a contract slot not yet delivered (use \"none\")")
            }
            Self::ExposeBadPort { field } => write!(f, "expose {field} must be 1..=65535"),
            Self::ExposeNoCidrs => {
                write!(f, "expose declares no cidr_allow (write \"0.0.0.0/0\" explicitly)")
            }
            Self::ExposeTooManyCidrs { count, max } => {
                write!(f, "expose declares too many cidr_allow entries: {count} > {max}")
            }
            Self::ExposeRate { rate_per_s, burst } => write!(
                f,
                "expose rate invalid: rate_per_s={rate_per_s} burst={burst} (1..=10000 / 1..=1000)"
            ),
            Self::ExposeTooMany { subject, count, max } => {
                write!(f, "too many exposures for {subject:?}: {count} > {max}")
            }
            Self::ExposeTooManyTotal { count, max } => {
                write!(f, "too many exposures in total: {count} > {max}")
            }
            Self::ExposeDuplicate { port, proto } => {
                write!(f, "duplicate exposure of {proto}/{port}: a port has exactly one owner")
            }
            Self::RemoteBadId(id) => {
                write!(f, "remote principal id {id:?} is not 32 lowercase hex characters")
            }
            Self::RemoteRight { id, right } => write!(
                f,
                "remote principal {id}: {right:?} is not in the closed remote vocabulary ({})",
                remote_rights::REMOTE_RIGHTS.join(", ")
            ),
            Self::RemoteDuplicateRight { id, right } => {
                write!(f, "remote principal {id}: right {right:?} listed twice")
            }
            Self::RemoteNoRights { id } => write!(f, "remote principal {id} grants no right"),
            Self::TooManyRemotes { count, max } => {
                write!(f, "too many remote principals: {count} > {max}")
            }
            Self::OverlayNoCidr { id } => {
                write!(f, "remote overlay: principal {id} has no cidr (an overlay row is bound to a range)")
            }
            Self::OverlayCidrNotPrivate { id } => write!(
                f,
                "remote overlay: principal {id}: the cidr must lie inside 10.0.0.0/8, 172.16.0.0/12 or 192.168.0.0/16"
            ),
            Self::OverlayIdNamed { id } => write!(
                f,
                "remote overlay: principal {id} is already named (an overlay adds principals, it changes none)"
            ),
        }
    }
}

impl std::error::Error for SchemaError {}

fn parse_action(s: &str) -> Result<Action, SchemaError> {
    match s.trim() {
        "allow" => Ok(Action::Allow),
        "deny" => Ok(Action::Deny),
        other => Err(SchemaError::UnknownAction(other.to_string())),
    }
}

fn parse_address(s: Option<&str>) -> Result<AddressClass, SchemaError> {
    match s.map(str::trim) {
        None | Some("loopback") => Ok(AddressClass::Loopback),
        Some("any") => Ok(AddressClass::Any),
        Some(other) => Err(SchemaError::UnknownAddress(other.to_string())),
    }
}

/// A bounded literal, absolute, canonical prefix; pattern bytes rejected.
pub fn validate_prefix(prefix: &str) -> Result<String, SchemaError> {
    let p = prefix.trim();
    if p.is_empty() {
        return Err(SchemaError::EmptyPrefix);
    }
    if !p.starts_with('/') {
        return Err(SchemaError::PrefixNotAbsolute(p.to_string()));
    }
    if p.len() > MAX_PATH_PREFIX_BYTES {
        return Err(SchemaError::PrefixTooLong { len: p.len(), max: MAX_PATH_PREFIX_BYTES });
    }
    if let Some(b) =
        p.bytes().find(|b| PATTERN_BYTES.contains(b) || b.is_ascii_control() || *b == b' ')
    {
        return Err(SchemaError::PrefixPatternSyntax { prefix: p.to_string(), byte: b as char });
    }
    // Segment-wise canonical: no empty, `.` or `..` segments (a trailing
    // `/` is the "directory prefix" form and is allowed).
    let body = p.trim_end_matches('/');
    if body.len() + 1 < p.len() {
        return Err(SchemaError::PrefixNotCanonical(p.to_string()));
    }
    if body.len() > 1 && body[1..].split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(SchemaError::PrefixNotCanonical(p.to_string()));
    }
    Ok(p.to_string())
}

/// Validates and canonicalizes one authored profile without a subject: the
/// gateway-only `address = "any"` allow is refused (fail closed). Use
/// [`compile_for`] where the subject is known.
pub fn compile(raw: &RawAbiProfile) -> Result<Profile, SchemaError> {
    compile_for("", raw)
}

/// Validates and canonicalizes one authored profile for `subject`. Only the
/// NIC-facing fronts ([`NIC_FACING_SUBJECTS`]) may allow a non-loopback bind
/// (RFC-0092 §2); every other subject exposes ports through an intent.
pub fn compile_for(subject: &str, raw: &RawAbiProfile) -> Result<Profile, SchemaError> {
    let has_v1 = raw.statefs_put_allow_prefix.is_some() || raw.net_bind_min_port.is_some();
    let has_v2 =
        raw.epoch.is_some() || raw.limits.is_some() || !raw.statefs.is_empty() || raw.net.is_some();
    if has_v1 && has_v2 {
        return Err(SchemaError::MixedVersions);
    }
    let mut profile = Profile::default();
    if has_v1 {
        if let Some(prefix) = raw.statefs_put_allow_prefix.as_deref() {
            let prefix = prefix.trim();
            if !prefix.is_empty() {
                profile.rules.push(Rule::Statefs {
                    action: Action::Allow,
                    prefix: validate_prefix(prefix)?,
                    max_payload: 0,
                });
            }
        }
        if let Some(min) = raw.net_bind_min_port {
            profile.rules.push(Rule::NetBind {
                action: Action::Allow,
                address: AddressClass::Loopback,
                ports: vec![PortRange { min: min.max(1), max: u16::MAX }],
            });
        }
        return Ok(profile);
    }
    profile.epoch = raw.epoch.unwrap_or(0);
    let mut profile_max_payload = 0;
    if let Some(l) = &raw.limits {
        let limits = Limits {
            deadline_ms: l.deadline_ms.unwrap_or(0),
            max_payload: l.max_payload.unwrap_or(0),
        };
        profile_max_payload = limits.max_payload;
        profile.limits = Some(limits);
    }
    for r in &raw.statefs {
        let max_payload = r.max_payload.unwrap_or(0);
        if profile_max_payload != 0 && max_payload > profile_max_payload {
            return Err(SchemaError::RuleLimitAboveProfile {
                rule: max_payload,
                profile: profile_max_payload,
            });
        }
        profile.rules.push(Rule::Statefs {
            action: parse_action(&r.action)?,
            prefix: validate_prefix(&r.prefix)?,
            max_payload,
        });
    }
    if let Some(net) = &raw.net {
        for r in &net.bind {
            let action = parse_action(&r.action)?;
            let address = parse_address(r.address.as_deref())?;
            if action == Action::Allow && address == AddressClass::Any && !is_nic_facing(subject) {
                return Err(SchemaError::AnyBindNeedsGateway { subject: subject.to_string() });
            }
            profile.rules.push(Rule::NetBind { action, address, ports: parse_ports(&r.ports)? });
        }
        for r in &net.connect {
            let (cidr, cidr_len) = parse_cidr(&r.cidr)?;
            profile.rules.push(Rule::NetConnect {
                action: parse_action(&r.action)?,
                cidr,
                cidr_len,
                ports: parse_connect_ports(&r.ports)?,
            });
        }
    }
    if profile.rules.len() > MAX_RULES {
        return Err(SchemaError::TooManyRules { count: profile.rules.len(), max: MAX_RULES });
    }
    Ok(profile)
}

/// Validates one `[quota."<subject>"]` declaration.
pub fn compile_quota(raw: &RawQuota) -> Result<Quota, SchemaError> {
    if raw.prefixes.is_empty() {
        return Err(SchemaError::QuotaNoPrefixes);
    }
    if raw.prefixes.len() > MAX_QUOTA_PREFIXES {
        return Err(SchemaError::QuotaTooManyPrefixes {
            count: raw.prefixes.len(),
            max: MAX_QUOTA_PREFIXES,
        });
    }
    if raw.soft_bytes == 0 || raw.hard_bytes < raw.soft_bytes {
        return Err(SchemaError::QuotaLimits { soft: raw.soft_bytes, hard: raw.hard_bytes });
    }
    let mut prefixes = Vec::with_capacity(raw.prefixes.len());
    for p in &raw.prefixes {
        let p = validate_prefix(p)?;
        if !p.ends_with('/') {
            return Err(SchemaError::PrefixNotCanonical(p));
        }
        prefixes.push(p);
    }
    Ok(Quota { prefixes, soft_bytes: raw.soft_bytes, hard_bytes: raw.hard_bytes })
}

/// Rules are authored disjoint: no prefix of one quota may lie under (or
/// equal) a prefix of another — attribution must be unambiguous.
pub fn check_quotas_disjoint<'a, I>(quotas: I) -> Result<(), SchemaError>
where
    I: IntoIterator<Item = (&'a str, &'a Quota)>,
{
    let all: Vec<(&str, &Quota)> = quotas.into_iter().collect();
    if all.len() > MAX_QUOTA_RULES {
        return Err(SchemaError::TooManyQuotas { count: all.len(), max: MAX_QUOTA_RULES });
    }
    for (i, (name_a, qa)) in all.iter().enumerate() {
        for (name_b, qb) in all.iter().skip(i + 1) {
            for pa in &qa.prefixes {
                for pb in &qb.prefixes {
                    if pa.starts_with(pb.as_str()) || pb.starts_with(pa.as_str()) {
                        return Err(SchemaError::QuotaOverlap {
                            a: format!("{name_a}:{pa}"),
                            b: format!("{name_b}:{pb}"),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}
