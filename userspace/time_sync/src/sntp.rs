// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The SNTP client subset of RFC-0131: the 48-byte request, the reply's checks in the RFC's
//! order, and the sample, a pair (UTC at the instant of a monotonic reading) with its
//! uncertainty. No local wall clock enters a sample: t1 and t4 are the kernel's monotonic
//! clock, T2 and T3 the server's, so the unset case and the refine case are one formula.

/// Every packet is this long (the first 48 bytes of a reply are read; extensions ignored).
pub const PACKET_LEN: usize = 48;
/// Seconds from the NTP epoch (1900) to the Unix epoch (1970).
pub const NTP_UNIX_OFFSET_S: u64 = 2_208_988_800;
/// The round trip a sample may take (RFC-0131 "SNTP": `delay` in `0..=2 s`).
pub const MAX_DELAY_NS: u64 = 2_000_000_000;
/// Root delay and root dispersion must stay below one second (16.16 fixed point).
pub const MAX_ROOT_16_16: u32 = 1 << 16;
/// The request's first byte: LI 0, VN 4, mode 3 (client).
pub const REQUEST_FIRST: u8 = 0b00_100_011;

const MODE_SERVER: u8 = 4;
const LEAP_UNSYNCHRONIZED: u8 = 3;
const NS_PER_S: u64 = 1_000_000_000;

/// A server address and port (IPv4; v1 has no IPv6 candidate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub addr: [u8; 4],
    pub port: u16,
}

/// What a kiss-of-death (stratum 0) asks of the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kiss {
    /// `RATE`: query this server less often (its interval doubles).
    Rate,
    /// `DENY` or `RSTR`: drop this server until the address or the settings change.
    Deny,
    /// Any other code: not taken as time, the server is treated as not answering.
    Other,
}

/// Why a reply was not taken as time. One label per check, in the order the RFC lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    Short,
    FromOtherAddress,
    Unsolicited,
    ModeNotServer,
    Version,
    LeapUnsynchronized,
    KissOfDeath(Kiss),
    BadStratum,
    ZeroTransmit,
    WrongOrigin,
    ServerOrder,
    RootDelay,
    RootDispersion,
    NegativeDelay,
    DelayOverBound,
}

impl Reject {
    /// The answer passed the address and origin checks: it is the queried server's own word
    /// and may count against it (rotation, backoff, a kiss). Anything else is unattributable —
    /// a stray or a forgery — and the query stays out.
    pub fn from_the_server(self) -> bool {
        !matches!(
            self,
            Reject::Short
                | Reject::FromOtherAddress
                | Reject::Unsolicited
                | Reject::ModeNotServer
                | Reject::Version
                | Reject::WrongOrigin
        )
    }
}

/// The 48-byte request: LI 0, VN 4, mode 3, the transmit field the nonce, every other byte zero.
pub fn request(nonce: u64) -> [u8; PACKET_LEN] {
    let mut packet = [0u8; PACKET_LEN];
    packet[0] = REQUEST_FIRST;
    packet[40..48].copy_from_slice(&nonce.to_be_bytes());
    packet
}

/// A query on the wire: to whom, with which nonce, sent at which monotonic instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Query {
    pub to: Endpoint,
    pub nonce: u64,
    pub t1_mono_ns: u64,
}

/// A reply that passed every check: the server's receive and transmit times (Unix ns) and its
/// root dispersion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub t2_ns: u64,
    pub t3_ns: u64,
    pub root_dispersion_ns: u64,
}

/// What a reply yields: UTC `epoch_ns` at the monotonic instant `mono_ns`, within
/// `uncertainty_ns`; `offset_ns` is filled by the caller against its clock, if it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub epoch_ns: u64,
    pub mono_ns: u64,
    pub uncertainty_ns: u64,
}

impl Query {
    /// Checks a datagram received at the monotonic instant `t4_mono_ns` from `from` against this
    /// query and turns it into a sample, or names the first check it failed.
    pub fn accept(&self, from: Endpoint, bytes: &[u8], t4_mono_ns: u64) -> Result<Sample, Reject> {
        if from != self.to {
            return Err(Reject::FromOtherAddress);
        }
        let reply = parse(bytes, self.nonce)?;
        sample(&reply, self.t1_mono_ns, t4_mono_ns)
    }
}

/// Checks a reply's first 48 bytes against the nonce the request carried.
pub fn parse(bytes: &[u8], nonce: u64) -> Result<Reply, Reject> {
    let Some(packet) = bytes.get(..PACKET_LEN) else {
        return Err(Reject::Short);
    };
    let first = packet[0];
    let (leap, version, mode) = (first >> 6, (first >> 3) & 0b111, first & 0b111);
    if mode != MODE_SERVER {
        return Err(Reject::ModeNotServer);
    }
    if !(3..=4).contains(&version) {
        return Err(Reject::Version);
    }
    // The origin first: only the answer to OUR query may say anything about the server — a
    // forged kiss from off the path would otherwise drop it (RFC 5905 §7.4).
    if stamp(packet, 24) != nonce {
        return Err(Reject::WrongOrigin);
    }
    let stratum = packet[1];
    if stratum == 0 {
        return Err(Reject::KissOfDeath(kiss(word(packet, 12))));
    }
    if leap == LEAP_UNSYNCHRONIZED {
        return Err(Reject::LeapUnsynchronized);
    }
    if stratum > 15 {
        return Err(Reject::BadStratum);
    }
    let transmit = stamp(packet, 40);
    if transmit == 0 {
        return Err(Reject::ZeroTransmit);
    }
    let (t2_ns, t3_ns) = (unix_ns(stamp(packet, 32)), unix_ns(transmit));
    if t3_ns < t2_ns {
        return Err(Reject::ServerOrder);
    }
    let (root_delay, root_dispersion) = (word(packet, 4), word(packet, 8));
    if root_delay >= MAX_ROOT_16_16 {
        return Err(Reject::RootDelay);
    }
    if root_dispersion >= MAX_ROOT_16_16 {
        return Err(Reject::RootDispersion);
    }
    Ok(Reply { t2_ns, t3_ns, root_dispersion_ns: fixed_16_16_ns(root_dispersion) })
}

/// The sample of a checked reply: `delay = (t4 − t1) − (T3 − T2)` in `0..=2 s`, the pair
/// `(T3 + delay/2, t4)`, the uncertainty `delay/2 + root dispersion`.
pub fn sample(reply: &Reply, t1_mono_ns: u64, t4_mono_ns: u64) -> Result<Sample, Reject> {
    let round = t4_mono_ns.checked_sub(t1_mono_ns).ok_or(Reject::NegativeDelay)?;
    let served = reply.t3_ns - reply.t2_ns;
    let delay = round.checked_sub(served).ok_or(Reject::NegativeDelay)?;
    if delay > MAX_DELAY_NS {
        return Err(Reject::DelayOverBound);
    }
    let half = delay / 2;
    Ok(Sample {
        epoch_ns: reply.t3_ns.saturating_add(half),
        mono_ns: t4_mono_ns,
        uncertainty_ns: half.saturating_add(reply.root_dispersion_ns),
    })
}

/// An NTP timestamp (32.32 since 1900) as Unix nanoseconds. A seconds field below 2^31 is era 1
/// (2036 and later, RFC-0131): no time before 1968 is ever served.
pub fn unix_ns(stamp: u64) -> u64 {
    let (secs, frac) = (stamp >> 32, stamp & 0xffff_ffff);
    let era_secs = if secs < 0x8000_0000 { secs + (1 << 32) } else { secs };
    let unix_s = era_secs - NTP_UNIX_OFFSET_S;
    unix_s * NS_PER_S + ((frac * NS_PER_S) >> 32)
}

/// Unix nanoseconds as an NTP timestamp (the responder's side; era folded).
pub fn ntp_stamp(unix_ns: u64) -> u64 {
    let secs = (unix_ns / NS_PER_S + NTP_UNIX_OFFSET_S) & 0xffff_ffff;
    let frac = ((unix_ns % NS_PER_S) << 32) / NS_PER_S;
    (secs << 32) | frac
}

fn kiss(code: u32) -> Kiss {
    match &code.to_be_bytes() {
        b"RATE" => Kiss::Rate,
        b"DENY" | b"RSTR" => Kiss::Deny,
        _ => Kiss::Other,
    }
}

fn fixed_16_16_ns(value: u32) -> u64 {
    (u64::from(value) * NS_PER_S) >> 16
}

fn word(packet: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]])
}

fn stamp(packet: &[u8], at: usize) -> u64 {
    (u64::from(word(packet, at)) << 32) | u64::from(word(packet, at + 4))
}
