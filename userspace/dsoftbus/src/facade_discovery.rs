// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Discovery backend over the `nexus-net` client trait (host-first, deterministic). A
//! watch yields every announce the UDP socket holds and ends when it holds none (`WouldBlock`:
//! the socket's `READABLE` says when the next one is there) — no tick budget, no retry.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Covered by dsoftbus integration tests (facade discovery)
//!
//! TEST_SCENARIOS (implemented):
//!   - `userspace/dsoftbus/tests/facade_discovery.rs`: announce + watch yields deterministic announcement
//!   - `userspace/dsoftbus/tests/facade_discovery.rs`: watch seeds cache deterministically
//!   - `userspace/dsoftbus/tests/facade_discovery.rs`: multi-announce yields multiple peers deterministically
//!   - `userspace/dsoftbus/tests/facade_discovery.rs`: a watch over an empty socket ends at once
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;

use parking_lot::Mutex;

use identity::DeviceId;
use nexus_net::{Net, NetError, NetSocketAddrV4, UdpSocket};

use crate::discovery_packet::{decode_announce_v1, encode_announce_v1, AnnounceV1};
use crate::{Announcement, Discovery, DiscoveryError};

fn to_v4(addr: SocketAddr) -> Result<NetSocketAddrV4, DiscoveryError> {
    match addr.ip() {
        std::net::IpAddr::V4(v4) => Ok(NetSocketAddrV4::new(v4.octets(), addr.port())),
        std::net::IpAddr::V6(_) => Err(DiscoveryError::Registry("ipv6 unsupported".into())),
    }
}

/// Discovery backend that sends/receives the announce packet over a UDP socket from a `nexus-net`
/// backend (e.g. `FakeNet` in host tests).
pub struct FacadeDiscovery<N>
where
    N: Net + Send + Sync + 'static,
    N::Udp: Send + Sync + 'static,
{
    socket: Arc<Mutex<N::Udp>>,
    bus: NetSocketAddrV4,
    cache: Arc<Mutex<HashMap<String, Announcement>>>,
}

impl<N> FacadeDiscovery<N>
where
    N: Net + Send + Sync + 'static,
    N::Udp: Send + Sync + 'static,
{
    pub fn new(net: N, bind: SocketAddr, bus: SocketAddr) -> Result<Self, DiscoveryError> {
        let mut net = net;
        let local = to_v4(bind)?;
        let socket =
            net.udp_bind(local).map_err(|e| DiscoveryError::Registry(format!("udp_bind: {e}")))?;
        Ok(Self {
            socket: Arc::new(Mutex::new(socket)),
            bus: to_v4(bus)?,
            cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }
}

pub struct FacadeAnnouncementStream<N>
where
    N: Net + Send + Sync + 'static,
    N::Udp: Send + Sync + 'static,
{
    discovery: FacadeDiscovery<N>,
    seeded: VecDeque<Announcement>,
}

impl<N> Iterator for FacadeAnnouncementStream<N>
where
    N: Net + Send + Sync + 'static,
    N::Udp: Send + Sync + 'static,
{
    type Item = Announcement;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(ann) = self.seeded.pop_front() {
            return Some(ann);
        }
        let mut buf = vec![0u8; nexus_net::MAX_UDP_DATAGRAM_BYTES];
        loop {
            // Each pass takes one datagram the socket holds; an empty socket ends the watch.
            let received = self.discovery.socket.lock().recv_from(&mut buf);
            let n = match received {
                Ok((n, _from)) => n,
                Err(NetError::WouldBlock) => return None,
                Err(_) => return None,
            };
            let pkt = match decode_announce_v1(&buf[..n]) {
                Ok(p) => p,
                Err(_) => continue, // malformed packets are ignored deterministically
            };
            let device_id = match DeviceId::from_hex_sha256(&pkt.device_id) {
                Ok(id) => id,
                Err(_) => continue,
            };
            let ann = Announcement::new(device_id, pkt.services, pkt.port, pkt.noise_static);
            // Reject replay/duplicate announces deterministically: if the cache already has
            // an identical announcement for this device id, ignore it (no new yield).
            if let Some(prev) = self.discovery.cache.lock().get(ann.device_id().as_str()).cloned() {
                if prev.services() == ann.services()
                    && prev.port() == ann.port()
                    && prev.noise_static() == ann.noise_static()
                {
                    continue;
                }
            }
            self.discovery.cache.lock().insert(ann.device_id().as_str().to_string(), ann.clone());
            return Some(ann);
        }
    }
}

impl<N> Discovery for FacadeDiscovery<N>
where
    N: Net + Send + Sync + 'static,
    N::Udp: Send + Sync + 'static,
{
    type Error = DiscoveryError;
    type Stream = FacadeAnnouncementStream<N>;

    fn announce(&self, announcement: Announcement) -> Result<(), Self::Error> {
        let pkt = AnnounceV1 {
            device_id: announcement.device_id().as_str().to_string(),
            port: announcement.port(),
            noise_static: *announcement.noise_static(),
            services: announcement.services().to_vec(),
        };
        let bytes =
            encode_announce_v1(&pkt).map_err(|e| DiscoveryError::Registry(e.to_string()))?;
        self.socket
            .lock()
            .send_to(&bytes, self.bus)
            .map_err(|e| DiscoveryError::Registry(format!("udp_send_to: {e}")))?;
        Ok(())
    }

    fn get(&self, device: &DeviceId) -> Result<Option<Announcement>, Self::Error> {
        Ok(self.cache.lock().get(device.as_str()).cloned())
    }

    fn watch(&self) -> Result<Self::Stream, Self::Error> {
        // Seed the iterator with the current cache contents in stable order.
        let mut seed: Vec<Announcement> = self.cache.lock().values().cloned().collect();
        seed.sort_by(|a, b| a.device_id().as_str().cmp(b.device_id().as_str()));

        Ok(FacadeAnnouncementStream {
            discovery: FacadeDiscovery {
                socket: Arc::clone(&self.socket),
                bus: self.bus,
                cache: Arc::clone(&self.cache),
            },
            seeded: VecDeque::from(seed),
        })
    }
}
