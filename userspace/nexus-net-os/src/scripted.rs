// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the scripted peers of the host tests (feature `scripted-peers`, never in an OS
//! build): a DHCP server that leases [`LEASED`] from [`SERVER`] and may name itself the lease's
//! name server, and that name server — ARP for [`SERVER`], then DNS on port 53: `example.org`
//! has the A record [`ANSWER`], `nx.example.org` does not exist, every other name is never
//! answered. A reply is a whole Ethernet frame to deliver; an EMPTY reply means the frame was
//! swallowed (a silent server); `None` means the frame was not for these peers. Shared by
//! `tests/through.rs` and netstackd's contract suite, so the wire's peers exist once. The DHCP
//! server is a [`DhcpScript`]: its network (lease, server, times) and its mode — serving,
//! silent, or refusing every REQUEST with a NAK — so a test can move the wire to another
//! network or take the server away.
//! OWNERS: @runtime
//! STATUS: Experimental (test support)
//! API_STABILITY: Unstable

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, DhcpMessageType, DhcpOption, DhcpPacket, DhcpRepr,
    EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr, IpAddress, IpProtocol,
    Ipv4Address, Ipv4Packet, Ipv4Repr, UdpPacket, UdpRepr,
};

/// The DHCP server, the router and the name server.
pub const SERVER: [u8; 4] = [10, 0, 0, 254];
/// The address the DHCP server leases.
pub const LEASED: [u8; 4] = [10, 0, 0, 9];

/// What the scripted DHCP server does with a client's message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DhcpMode {
    /// A DISCOVER gets an OFFER, a REQUEST an ACK.
    Serve,
    /// Every DHCP message is swallowed (a server that is gone).
    Silent,
    /// A REQUEST gets a NAK; a DISCOVER is swallowed.
    Nak,
}

/// The scripted DHCP server's network: what it leases, as whom, for how long. The server is
/// also the lease's router; the mask is /24.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DhcpScript {
    pub mode: DhcpMode,
    pub lease: [u8; 4],
    pub server: [u8; 4],
    /// Options 51, 58, 59 (`None` = not sent).
    pub lease_s: Option<u32>,
    pub t1_s: Option<u32>,
    pub t2_s: Option<u32>,
    /// Option 6: the server names itself the lease's name server.
    pub name_server: bool,
    /// Option 42: the server names itself the lease's time server — only when the client's
    /// parameter request list asks for it (RFC 2132 §9.8, RFC-0131).
    pub time_server: bool,
}

/// The server of another network: it leases [`OTHER_LEASED`].
pub const OTHER_SERVER: [u8; 4] = [10, 0, 1, 254];
/// The address the other network's server leases.
pub const OTHER_LEASED: [u8; 4] = [10, 0, 1, 9];

impl DhcpScript {
    /// The home network: [`LEASED`] from [`SERVER`] for an hour.
    pub const fn home(name_server: bool) -> Self {
        Self {
            mode: DhcpMode::Serve,
            lease: LEASED,
            server: SERVER,
            lease_s: Some(3600),
            t1_s: None,
            t2_s: None,
            name_server,
            time_server: false,
        }
    }

    /// Another network: [`OTHER_LEASED`] from [`OTHER_SERVER`].
    pub const fn other() -> Self {
        Self { lease: OTHER_LEASED, server: OTHER_SERVER, ..Self::home(false) }
    }

    /// This server's answer to `frame`, broadcast: `None` = not a DHCP message for a server,
    /// an EMPTY reply = swallowed.
    pub fn reply(&self, frame: &[u8]) -> Option<Vec<u8>> {
        dhcp_reply_of(frame, self)
    }
}

/// The scripted DHCP server of the home network in [`DhcpMode::Serve`].
pub fn dhcp_reply(frame: &[u8], name_server: bool) -> Option<Vec<u8>> {
    dhcp_reply_of(frame, &DhcpScript::home(name_server))
}

fn dhcp_reply_of(frame: &[u8], script: &DhcpScript) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 || udp.dst_port() != 67 {
        return None;
    }
    let packet = DhcpPacket::new_checked(udp.payload()).ok()?;
    let req = DhcpRepr::parse(&packet).ok()?;
    let message_type = match (script.mode, req.message_type) {
        (DhcpMode::Serve, DhcpMessageType::Discover) => DhcpMessageType::Offer,
        (DhcpMode::Serve, DhcpMessageType::Request) => DhcpMessageType::Ack,
        (DhcpMode::Nak, DhcpMessageType::Request) => DhcpMessageType::Nak,
        (DhcpMode::Silent | DhcpMode::Nak, _) => return Some(Vec::new()),
        _ => return None,
    };
    let nak = message_type == DhcpMessageType::Nak;
    let server = Ipv4Address::from(script.server);
    // Option 6: the lease's name server (the scripted wire answers for it). Options 58 and 59:
    // T1 and T2 (the library's emitter writes only the lease time itself).
    let times = [script.t1_s.map(u32::to_be_bytes), script.t2_s.map(u32::to_be_bytes)];
    let mut extra = Vec::new();
    if script.name_server && !nak {
        extra.push(DhcpOption { kind: 6, data: &script.server });
    }
    let asked_time = req.parameter_request_list.is_some_and(|l| l.contains(&42));
    if script.time_server && asked_time && !nak {
        extra.push(DhcpOption { kind: 42, data: &script.server });
    }
    for (kind, time) in [58u8, 59].into_iter().zip(times.iter()) {
        if let (false, Some(data)) = (nak, time) {
            extra.push(DhcpOption { kind, data });
        }
    }
    let repr = DhcpRepr {
        message_type,
        transaction_id: req.transaction_id,
        secs: 0,
        client_hardware_address: req.client_hardware_address,
        client_ip: Ipv4Address::UNSPECIFIED,
        your_ip: if nak { Ipv4Address::UNSPECIFIED } else { Ipv4Address::from(script.lease) },
        server_ip: server,
        router: (!nak).then_some(server),
        subnet_mask: (!nak).then_some(Ipv4Address::new(255, 255, 255, 0)),
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: false,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(server),
        parameter_request_list: None,
        dns_servers: None,
        max_size: None,
        lease_duration: script.lease_s.filter(|_| !nak),
        renew_duration: None,
        rebind_duration: None,
        additional_options: &extra,
    };
    let dhcp_len = repr.buffer_len();
    let udp_repr = UdpRepr { src_port: 67, dst_port: 68 };
    let bcast = Ipv4Address::BROADCAST;
    let ip_repr = Ipv4Repr {
        src_addr: server,
        dst_addr: bcast,
        next_header: IpProtocol::Udp,
        payload_len: 8 + dhcp_len,
        hop_limit: 64,
    };
    let eth_repr = EthernetRepr {
        src_addr: EthernetAddress([2, 0, 0, 0, 0, 0xFE]),
        dst_addr: EthernetAddress::BROADCAST,
        ethertype: EthernetProtocol::Ipv4,
    };
    let mut out = vec![0u8; 14 + 20 + 8 + dhcp_len];
    let caps = ChecksumCapabilities::default();
    let mut eth_out = EthernetFrame::new_unchecked(&mut out[..]);
    eth_repr.emit(&mut eth_out);
    let mut ip_out = Ipv4Packet::new_unchecked(eth_out.payload_mut());
    ip_repr.emit(&mut ip_out, &caps);
    let (src, dst) = (IpAddress::Ipv4(server), IpAddress::Ipv4(bcast));
    let mut udp_out = UdpPacket::new_unchecked(ip_out.payload_mut());
    udp_repr.emit(
        &mut udp_out,
        &src,
        &dst,
        dhcp_len,
        |p| {
            let _ = repr.emit(&mut DhcpPacket::new_unchecked(p));
        },
        &caps,
    );
    Some(out)
}

/// The documentation address `example.org` resolves to here (RFC 5737).
pub const ANSWER: [u8; 4] = [192, 0, 2, 10];
const SERVER_MAC: EthernetAddress = EthernetAddress([2, 0, 0, 0, 0, 0xFE]);

/// The scripted name server at [`SERVER`]: ARP for it, then DNS queries on port 53.
pub fn name_server_reply(frame: &[u8]) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    match eth.ethertype() {
        EthernetProtocol::Arp => arp_reply(&eth, SERVER),
        EthernetProtocol::Ipv4 => dns_reply(&eth),
        _ => None,
    }
}

/// The scripted wire answers an ARP request for `ip` (a DHCP server that is also the router);
/// `None` = not such a request.
pub fn arp_reply_as(frame: &[u8], ip: [u8; 4]) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    (eth.ethertype() == EthernetProtocol::Arp).then(|| arp_reply(&eth, ip)).flatten()
}

fn arp_reply(eth: &EthernetFrame<&[u8]>, ip: [u8; 4]) -> Option<Vec<u8>> {
    let ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Request,
        source_hardware_addr,
        source_protocol_addr,
        target_protocol_addr,
        ..
    } = ArpRepr::parse(&ArpPacket::new_checked(eth.payload()).ok()?).ok()?
    else {
        return None;
    };
    if target_protocol_addr != Ipv4Address::from(ip) {
        return None;
    }
    let arp = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: SERVER_MAC,
        source_protocol_addr: target_protocol_addr,
        target_hardware_addr: source_hardware_addr,
        target_protocol_addr: source_protocol_addr,
    };
    let mut out = vec![0u8; 14 + arp.buffer_len()];
    let mut eth_out = EthernetFrame::new_unchecked(&mut out[..]);
    EthernetRepr {
        src_addr: SERVER_MAC,
        dst_addr: source_hardware_addr,
        ethertype: EthernetProtocol::Arp,
    }
    .emit(&mut eth_out);
    arp.emit(&mut ArpPacket::new_unchecked(eth_out.payload_mut()));
    Some(out)
}

/// The question's name as text, and the offset just past the question.
fn question(q: &[u8]) -> Option<(String, usize)> {
    let mut at = 12;
    let mut name = Vec::new();
    loop {
        let len = usize::from(*q.get(at)?);
        at += 1;
        if len == 0 {
            break;
        }
        name.push(String::from_utf8(q.get(at..at + len)?.to_vec()).ok()?);
        at += len;
    }
    Some((name.join("."), at + 4))
}

fn dns_reply(eth: &EthernetFrame<&[u8]>) -> Option<Vec<u8>> {
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    if ip.dst_addr() != Ipv4Address::from(SERVER) || udp.dst_port() != 53 {
        return None;
    }
    let q = udp.payload();
    let (name, end) = question(q)?;
    let answer: Option<[u8; 4]> = match name.as_str() {
        "example.org" => Some(ANSWER),
        "nx.example.org" => None,
        // Never answered: the client gives up by its own deadline.
        _ => return Some(Vec::new()),
    };
    let mut dns = q[..end].to_vec();
    // QR, RD, RA; NXDOMAIN when there is no such name.
    let rcode = if answer.is_some() { 0 } else { 3 };
    dns[2..4].copy_from_slice(&(0x8180u16 | rcode).to_be_bytes());
    dns[6..12].copy_from_slice(&[0, u8::from(answer.is_some()), 0, 0, 0, 0]);
    if let Some(addr) = answer {
        dns.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0x0E, 0x10, 0, 4]);
        dns.extend_from_slice(&addr);
    }
    let client_ip = ip.src_addr();
    let udp_repr = UdpRepr { src_port: 53, dst_port: udp.src_port() };
    let ip_repr = Ipv4Repr {
        src_addr: Ipv4Address::from(SERVER),
        dst_addr: client_ip,
        next_header: IpProtocol::Udp,
        payload_len: 8 + dns.len(),
        hop_limit: 64,
    };
    let mut out = vec![0u8; 14 + 20 + 8 + dns.len()];
    let caps = ChecksumCapabilities::default();
    let mut eth_out = EthernetFrame::new_unchecked(&mut out[..]);
    EthernetRepr {
        src_addr: SERVER_MAC,
        dst_addr: eth.src_addr(),
        ethertype: EthernetProtocol::Ipv4,
    }
    .emit(&mut eth_out);
    let mut ip_out = Ipv4Packet::new_unchecked(eth_out.payload_mut());
    ip_repr.emit(&mut ip_out, &caps);
    let (src, dst) = (IpAddress::Ipv4(Ipv4Address::from(SERVER)), IpAddress::Ipv4(client_ip));
    let mut udp_out = UdpPacket::new_unchecked(ip_out.payload_mut());
    udp_repr.emit(&mut udp_out, &src, &dst, dns.len(), |p| p.copy_from_slice(&dns), &caps);
    Some(out)
}
