// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the acknowledged lease's times (RFC-0105 §2 "events and ops": options 51, 58, 59
//! and 54 of the DHCP packet the library accepted). The library keeps its lease instants
//! private, so the unit reads them from the packet it was given — a bounded walk over the
//! option field that ends at the END option or refuses.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through/link.rs` (`test_reject_dhcp_option_overruns_packet`, a
//!   packet without END, a time option of the wrong length, the scripted server's ACK)
//!
//! INVARIANTS:
//! - No read beyond the slice: an option whose length runs past the packet is `Overrun`.
//! - The walk ends at END (255). A packet without one is refused: what follows the received
//!   bytes in the library's buffer is an older packet's, never this lease's.
//! - Every step consumes at least one byte: the walk is bounded by the packet's length.

/// DHCPACK (option 53).
pub const ACK: u8 = 5;
/// DHCPNAK (option 53).
pub const NAK: u8 = 6;
/// The lease time the library assumes when the server names none (its constant, mirrored).
pub const DEFAULT_LEASE_S: u32 = 120;

/// Where the option field starts: the fixed BOOTP part and the magic cookie.
const OPTIONS_AT: usize = 240;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
const YOUR_IP_AT: usize = 16;

const OPT_PAD: u8 = 0;
/// Option 42: the network's time servers (RFC 2132 §8.3), four bytes each.
pub const OPT_NTP: u8 = 42;
const OPT_LEASE: u8 = 51;
const OPT_TYPE: u8 = 53;
const OPT_SERVER: u8 = 54;
const OPT_T1: u8 = 58;
const OPT_T2: u8 = 59;
const OPT_END: u8 = 255;

/// What an accepted packet says about the lease.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acked {
    /// Option 53 (0 = not named).
    pub message_type: u8,
    /// `yiaddr`.
    pub your_ip: [u8; 4],
    /// Option 51, seconds.
    pub lease_s: Option<u32>,
    /// Option 58 (T1), seconds.
    pub t1_s: Option<u32>,
    /// Option 59 (T2), seconds.
    pub t2_s: Option<u32>,
    /// Option 54.
    pub server: Option<[u8; 4]>,
    /// Option 42: up to two time servers (zero = none). A malformed list (a length that is
    /// no multiple of four, or zero) is ignored, never a reason to drop the lease's times.
    pub ntp: [[u8; 4]; 2],
}

/// Why a packet's options were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionError {
    /// Shorter than the fixed part and the cookie.
    Short,
    /// No DHCP magic cookie.
    NoCookie,
    /// An option's length runs past the packet.
    Overrun,
    /// The option field has no END.
    NoEnd,
    /// An option this parser reads has a length its kind does not have (the kind).
    Length(u8),
}

fn word(kind: u8, data: &[u8]) -> Result<[u8; 4], OptionError> {
    <[u8; 4]>::try_from(data).map_err(|_| OptionError::Length(kind))
}

/// The first two addresses of an option-42 list (bounded by the option's own length); a list
/// of no address or a broken length names none.
fn time_servers(data: &[u8]) -> [[u8; 4]; 2] {
    let mut out = [[0u8; 4]; 2];
    if data.is_empty() || data.len() % 4 != 0 {
        return out;
    }
    let (addresses, _) = data.as_chunks::<4>();
    for (slot, address) in out.iter_mut().zip(addresses) {
        *slot = *address;
    }
    out
}

/// Reads the lease facts of `packet` (a DHCP message from its `op` byte on). The first
/// occurrence of an option counts.
pub fn parse(packet: &[u8]) -> Result<Acked, OptionError> {
    let fixed = packet.get(..OPTIONS_AT).ok_or(OptionError::Short)?;
    if fixed[OPTIONS_AT - 4..] != COOKIE {
        return Err(OptionError::NoCookie);
    }
    let mut out = Acked::default();
    out.your_ip.copy_from_slice(&fixed[YOUR_IP_AT..YOUR_IP_AT + 4]);
    let mut rest = &packet[OPTIONS_AT..];
    loop {
        let (&kind, tail) = rest.split_first().ok_or(OptionError::NoEnd)?;
        match kind {
            OPT_PAD => rest = tail,
            OPT_END => return Ok(out),
            _ => {
                let (&len, tail) = tail.split_first().ok_or(OptionError::Overrun)?;
                let len = usize::from(len);
                if tail.len() < len {
                    return Err(OptionError::Overrun);
                }
                let (data, tail) = tail.split_at(len);
                let seconds = |into: &mut Option<u32>| -> Result<(), OptionError> {
                    if into.is_none() {
                        *into = Some(u32::from_be_bytes(word(kind, data)?));
                    }
                    Ok(())
                };
                match kind {
                    OPT_LEASE => seconds(&mut out.lease_s)?,
                    OPT_T1 => seconds(&mut out.t1_s)?,
                    OPT_T2 => seconds(&mut out.t2_s)?,
                    OPT_SERVER if out.server.is_none() => out.server = Some(word(kind, data)?),
                    OPT_NTP if out.ntp == [[0; 4]; 2] => out.ntp = time_servers(data),
                    OPT_TYPE if out.message_type == 0 => match data {
                        [t] => out.message_type = *t,
                        _ => return Err(OptionError::Length(kind)),
                    },
                    _ => {}
                }
                rest = tail;
            }
        }
    }
}
