// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: 802.11 headers and the management frames a station sends. Reading checks every length
//! first; writing builds one frame at a time. The sequence number is left zero: the chip or the
//! driver's transmit path counts it.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/frames.rs

use alloc::vec::Vec;

use crate::addr::{Addr, Name};
use crate::ie::id;

/// The longest management frame read. The largest beacons are under 1 KiB.
pub const MANAGEMENT_MAX: usize = 2304;

/// What a frame is, from its first two bits of type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Management,
    Control,
    Data,
    Extension,
}

/// A management frame's subtype.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subtype {
    AssociationRequest,
    AssociationResponse,
    ProbeRequest,
    ProbeResponse,
    Beacon,
    Disassociation,
    Authentication,
    Deauthentication,
    Action,
    Other,
}

impl Subtype {
    fn from_bits(bits: u8) -> Subtype {
        match bits {
            0 => Subtype::AssociationRequest,
            1 => Subtype::AssociationResponse,
            4 => Subtype::ProbeRequest,
            5 => Subtype::ProbeResponse,
            8 => Subtype::Beacon,
            10 => Subtype::Disassociation,
            11 => Subtype::Authentication,
            12 => Subtype::Deauthentication,
            13 => Subtype::Action,
            _ => Subtype::Other,
        }
    }

    fn control(self) -> u8 {
        let bits = match self {
            Subtype::AssociationRequest => 0,
            Subtype::AssociationResponse => 1,
            Subtype::ProbeRequest => 4,
            Subtype::ProbeResponse => 5,
            Subtype::Beacon => 8,
            Subtype::Disassociation => 10,
            Subtype::Authentication => 11,
            Subtype::Deauthentication => 12,
            Subtype::Action => 13,
            Subtype::Other => 15,
        };
        bits << 4
    }
}

/// An 802.11 header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    /// The four subtype bits.
    pub subtype: u8,
    pub to_ds: bool,
    pub from_ds: bool,
    pub more_fragments: bool,
    pub retry: bool,
    pub protected: bool,
    /// Who is to receive it on the air.
    pub receiver: Addr,
    /// Who sent it on the air.
    pub transmitter: Addr,
    pub third: Addr,
    pub sequence: u16,
    pub fragment: u8,
    /// The traffic identifier of a quality-of-service frame.
    pub tid: Option<u8>,
    /// The body holds several packets.
    pub aggregate: bool,
    /// Bytes of the header.
    pub len: usize,
}

impl Header {
    /// Reads the header of a management or data frame. `None` when it is cut, of another version
    /// or a control frame, whose header is another one.
    #[must_use]
    pub fn parse(frame: &[u8]) -> Option<Header> {
        let fixed: &[u8; 24] = frame.first_chunk()?;
        if fixed[0] & 0x03 != 0 {
            return None;
        }
        let kind = match fixed[0] >> 2 & 3 {
            0 => Kind::Management,
            2 => Kind::Data,
            _ => return None,
        };
        let subtype = fixed[0] >> 4;
        let control = fixed[1];
        let (to_ds, from_ds) = (control & 1 != 0, control & 2 != 0);
        let mut len = 24;
        if kind == Kind::Data && to_ds && from_ds {
            len += 6;
        }
        let mut tid = None;
        let mut aggregate = false;
        if kind == Kind::Data && subtype & 8 != 0 {
            let quality = frame.get(len..len + 2)?;
            tid = Some(quality[0] & 0x0f);
            aggregate = quality[0] & 0x80 != 0;
            len += 2;
        }
        // The order bit says a 4-byte field follows (not in plain data frames).
        if control & 0x80 != 0 && (kind == Kind::Management || tid.is_some()) {
            len += 4;
        }
        if frame.len() < len {
            return None;
        }
        let order = u16::from_le_bytes([fixed[22], fixed[23]]);
        Some(Header {
            kind,
            subtype,
            to_ds,
            from_ds,
            more_fragments: control & 4 != 0,
            retry: control & 8 != 0,
            protected: control & 0x40 != 0,
            receiver: Addr::read(frame, 4)?,
            transmitter: Addr::read(frame, 10)?,
            third: Addr::read(frame, 16)?,
            sequence: order >> 4,
            fragment: (order & 0x0f) as u8,
            tid,
            aggregate,
            len,
        })
    }

    #[must_use]
    pub fn management(&self) -> Subtype {
        Subtype::from_bits(self.subtype)
    }
}

/// A beacon's or a probe response's fixed part and its elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beacon<'a> {
    /// Beacon interval in units of 1024 us.
    pub interval: u16,
    pub capability: u16,
    pub elements: &'a [u8],
}

impl Beacon<'_> {
    /// The network encrypts (whatever with).
    pub const PRIVACY: u16 = 1 << 4;

    #[must_use]
    pub fn parse(body: &[u8]) -> Option<Beacon<'_>> {
        let (fixed, elements) = body.split_first_chunk::<12>()?;
        Some(Beacon {
            interval: u16::from_le_bytes([fixed[8], fixed[9]]),
            capability: u16::from_le_bytes([fixed[10], fixed[11]]),
            elements,
        })
    }
}

/// An authentication frame's fixed part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Authentication<'a> {
    pub algorithm: u16,
    pub step: u16,
    pub status: u16,
    pub rest: &'a [u8],
}

impl Authentication<'_> {
    #[must_use]
    pub fn parse(body: &[u8]) -> Option<Authentication<'_>> {
        let (fixed, rest) = body.split_first_chunk::<6>()?;
        Some(Authentication {
            algorithm: u16::from_le_bytes([fixed[0], fixed[1]]),
            step: u16::from_le_bytes([fixed[2], fixed[3]]),
            status: u16::from_le_bytes([fixed[4], fixed[5]]),
            rest,
        })
    }
}

/// An association response's fixed part and its elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssociationResponse<'a> {
    pub capability: u16,
    pub status: u16,
    /// The station's number at this access point, 1..=2007.
    pub number: u16,
    pub elements: &'a [u8],
}

impl AssociationResponse<'_> {
    #[must_use]
    pub fn parse(body: &[u8]) -> Option<AssociationResponse<'_>> {
        let (fixed, elements) = body.split_first_chunk::<6>()?;
        Some(AssociationResponse {
            capability: u16::from_le_bytes([fixed[0], fixed[1]]),
            status: u16::from_le_bytes([fixed[2], fixed[3]]),
            number: u16::from_le_bytes([fixed[4], fixed[5]]) & 0x3fff,
            elements,
        })
    }
}

/// The reason a deauthentication or disassociation frame gives.
#[must_use]
pub fn reason(body: &[u8]) -> Option<u16> {
    body.first_chunk().map(|two| u16::from_le_bytes(*two))
}

/// An action frame this station answers or waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action<'a> {
    /// "Do you still hold our keys?" with its transaction number.
    QueryRequest(u16),
    QueryResponse(u16),
    /// Spectrum management: a channel switch, its elements.
    ChannelSwitch(&'a [u8]),
    /// The access point wants to send `flow` in aggregates, from number `start` on, `size` ahead
    /// (0 = as many as this station takes).
    AddAggregate {
        token: u8,
        flow: u8,
        size: u16,
        start: u16,
    },
    /// The answer to our own wish.
    AggregateAnswer {
        token: u8,
        status: u16,
        flow: u8,
        size: u16,
    },
    /// No more aggregates; `by_sender`: the one who sends them says so.
    EndAggregate {
        flow: u8,
        by_sender: bool,
    },
    Other,
}

const CATEGORY_SPECTRUM: u8 = 0;
const CATEGORY_AGGREGATE: u8 = 3;
/// "Acknowledged at once": the only policy in use.
const AT_ONCE: u16 = 1 << 1;
const CATEGORY_QUERY: u8 = 8;

impl Action<'_> {
    #[must_use]
    pub fn parse(body: &[u8]) -> Option<Action<'_>> {
        let (head, rest) = body.split_first_chunk::<2>()?;
        Some(match *head {
            [CATEGORY_QUERY, kind @ 0..=1] => {
                let number = u16::from_le_bytes(*rest.first_chunk()?);
                if kind == 0 {
                    Action::QueryRequest(number)
                } else {
                    Action::QueryResponse(number)
                }
            }
            [CATEGORY_SPECTRUM, 4] => Action::ChannelSwitch(rest),
            [CATEGORY_AGGREGATE, 0] => {
                let [token, terms @ .., _, _, low, high] = rest.first_chunk::<7>()?;
                let terms = u16::from_le_bytes(*terms);
                if terms & AT_ONCE == 0 {
                    return Some(Action::Other);
                }
                let (flow, size) = aggregate_terms(terms);
                let start = u16::from_le_bytes([*low, *high]) >> 4;
                Action::AddAggregate { token: *token, flow, size, start }
            }
            [CATEGORY_AGGREGATE, 1] => {
                let [token, status_low, status_high, low, high] = *rest.first_chunk::<5>()?;
                let status = u16::from_le_bytes([status_low, status_high]);
                let (flow, size) = aggregate_terms(u16::from_le_bytes([low, high]));
                Action::AggregateAnswer { token, status, flow, size }
            }
            [CATEGORY_AGGREGATE, 2] => {
                let terms = u16::from_le_bytes(*rest.first_chunk()?);
                Action::EndAggregate { flow: (terms >> 12) as u8, by_sender: terms & 0x800 != 0 }
            }
            _ => Action::Other,
        })
    }
}

fn aggregate_terms(terms: u16) -> (u8, u16) {
    ((terms >> 2 & 0x0f) as u8, terms >> 6)
}

fn management(subtype: Subtype, receiver: Addr, station: Addr, network: Addr) -> Vec<u8> {
    let mut frame = Vec::with_capacity(256);
    frame.extend_from_slice(&[subtype.control(), 0, 0, 0]);
    frame.extend_from_slice(&receiver.0);
    frame.extend_from_slice(&station.0);
    frame.extend_from_slice(&network.0);
    frame.extend_from_slice(&[0, 0]);
    frame
}

fn element(frame: &mut Vec<u8>, id: u8, data: &[u8]) {
    let data = data.get(..data.len().min(255)).unwrap_or(&[]);
    frame.extend_from_slice(&[id, data.len() as u8]);
    frame.extend_from_slice(data);
}

/// Rates as the elements carry them: eight in the first, the rest in the second.
pub fn write_rates(frame: &mut Vec<u8>, rates: &[u8]) {
    let (first, more) = rates.split_at(rates.len().min(8));
    element(frame, id::RATES, first);
    if !more.is_empty() {
        element(frame, id::MORE_RATES, more);
    }
}

/// A probe request to `receiver`: everybody, or one access point. An empty name asks for every
/// network.
#[must_use]
pub fn probe_request(receiver: Addr, station: Addr, name: &[u8], rates: &[u8]) -> Vec<u8> {
    let mut frame = management(Subtype::ProbeRequest, receiver, station, receiver);
    element(&mut frame, id::NAME, name);
    write_rates(&mut frame, rates);
    frame
}

/// The first frame of an open authentication (a WPA2 network uses it before the key handshake).
#[must_use]
pub fn authentication_request(station: Addr, network: Addr) -> Vec<u8> {
    authentication(station, network, &[0, 0, 1, 0, 0, 0])
}

/// An authentication frame with this body: algorithm, sequence number, status and what follows
/// them (WPA3's exchange writes its own, [`crate::sae`]).
#[must_use]
pub fn authentication(station: Addr, network: Addr, body: &[u8]) -> Vec<u8> {
    let mut frame = management(Subtype::Authentication, network, station, network);
    frame.extend_from_slice(body);
    frame
}

/// An association request: `extra` holds ready elements (security, the chip's capabilities).
#[must_use]
pub fn association_request(
    station: Addr,
    network: Addr,
    capability: u16,
    name: &Name,
    rates: &[u8],
    extra: &[u8],
) -> Vec<u8> {
    let mut frame = management(Subtype::AssociationRequest, network, station, network);
    frame.extend_from_slice(&capability.to_le_bytes());
    frame.extend_from_slice(&LISTEN_INTERVAL.to_le_bytes());
    element(&mut frame, id::NAME, name.as_bytes());
    write_rates(&mut frame, rates);
    frame.extend_from_slice(extra);
    frame
}

/// Beacons a sleeping station may miss before the access point drops what it holds for it.
const LISTEN_INTERVAL: u16 = 10;

#[must_use]
pub fn deauthentication(station: Addr, network: Addr, reason: u16) -> Vec<u8> {
    let mut frame = management(Subtype::Deauthentication, network, station, network);
    frame.extend_from_slice(&reason.to_le_bytes());
    frame
}

/// The question whether the access point still holds our keys, or the answer to its own.
#[must_use]
pub fn query(station: Addr, network: Addr, response: bool, number: u16) -> Vec<u8> {
    let mut frame = management(Subtype::Action, network, station, network);
    frame.extend_from_slice(&[CATEGORY_QUERY, u8::from(response)]);
    frame.extend_from_slice(&number.to_le_bytes());
    frame
}

/// The wish to send `flow` in aggregates of up to `size` frames, from number 0 on: it is said
/// before the first frame of the flow.
#[must_use]
pub fn aggregate_offer(station: Addr, network: Addr, token: u8, flow: u8, size: u16) -> Vec<u8> {
    let mut frame = management(Subtype::Action, network, station, network);
    let terms = AT_ONCE | u16::from(flow & 0x0f) << 2 | size.min(0x3ff) << 6;
    frame.extend_from_slice(&[CATEGORY_AGGREGATE, 0, token]);
    frame.extend_from_slice(&terms.to_le_bytes());
    frame.extend_from_slice(&[0, 0, 0, 0]);
    frame
}

/// The answer to an access point's wish; `status` 0 = yes.
#[must_use]
pub fn aggregate_answer(
    station: Addr,
    network: Addr,
    token: u8,
    status: u16,
    flow: u8,
    size: u16,
) -> Vec<u8> {
    let mut frame = management(Subtype::Action, network, station, network);
    let terms = AT_ONCE | u16::from(flow & 0x0f) << 2 | size.min(0x3ff) << 6;
    frame.extend_from_slice(&[CATEGORY_AGGREGATE, 1, token]);
    frame.extend_from_slice(&status.to_le_bytes());
    frame.extend_from_slice(&terms.to_le_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame
}

/// Reads "I gave up what is before this number" (a block acknowledgement request): the flow and
/// the number. It is a control frame, so [`Header`] does not read it.
#[must_use]
pub fn gave_up(frame: &[u8], from: Addr) -> Option<(u8, u16)> {
    let head: &[u8; 20] = frame.first_chunk()?;
    if head[0] != 0x84 || Addr::read(head, 10) != Some(from) {
        return None;
    }
    let control = u16::from_le_bytes([head[16], head[17]]);
    // One flow, compressed: the form everybody uses.
    if control & 0x001e != 0x0004 {
        return None;
    }
    Some(((control >> 12) as u8, u16::from_le_bytes([head[18], head[19]]) >> 4))
}
