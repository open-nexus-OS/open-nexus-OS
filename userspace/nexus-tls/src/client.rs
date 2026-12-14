// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The client context (RFC-0129 §Contract): one per process, built from the injected entropy,
//! clock, trust store and pins. It fixes the v1 protocol set (TLS 1.3 only, no resumption, no
//! early data) explicitly, so a host build that unifies rustls's own defaults in changes nothing.

use crate::stream::TlsStream;
use crate::{
    crypto_provider, server_cert_verifier, Clock, Entropy, PinPolicy, PinSet, Reject, TrustStore,
};
use alloc::sync::Arc;
use core::fmt;
use rustls::client::{Resumption, UnbufferedClientConnection};
use rustls::pki_types::{ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use rustls::ClientConfig;

pub struct ClientContext {
    config: Arc<ClientConfig>,
    clock: Arc<dyn Clock>,
}

impl ClientContext {
    /// Builds the provider and the configuration once. The provider leaks three small objects
    /// (rustls wants them `'static`): build one context per process, not one per connection.
    pub fn new(
        entropy: &'static dyn Entropy,
        clock: Arc<dyn Clock>,
        store: TrustStore,
        pins: PinSet,
        policy: PinPolicy,
    ) -> Result<Self, Reject> {
        let verifier = server_cert_verifier(clock.clone(), store, pins, policy);
        let time: Arc<dyn TimeProvider> = Arc::new(InjectedTime(clock.clone()));
        let mut config =
            ClientConfig::builder_with_details(Arc::new(crypto_provider(entropy)), time)
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|_| Reject::ProtocolVersion)?
                .dangerous()
                .with_custom_certificate_verifier(verifier)
                .with_no_client_auth();
        config.resumption = Resumption::disabled();
        config.enable_early_data = false;
        config.enable_sni = true;
        Ok(Self { config: Arc::new(config), clock })
    }

    /// Starts a connection to `server_name` over an already connected `tcp`. Refuses before a
    /// single byte is written when there is no trusted time or the name is not a valid server
    /// name; the handshake itself runs in `TlsStream::handshake`.
    pub fn connect<S: nexus_net::TcpStream>(
        &self,
        server_name: &str,
        tcp: S,
    ) -> Result<TlsStream<S>, Reject> {
        if self.clock.unix_now().is_none() {
            return Err(Reject::NoTrustedTime);
        }
        let name = ServerName::try_from(server_name).map_err(|_| Reject::BadEncoding)?.to_owned();
        let conn = UnbufferedClientConnection::new(self.config.clone(), name)
            .map_err(|e| crate::reject_from_rustls(&e))?;
        Ok(TlsStream::new(tcp, conn))
    }
}

/// rustls's time comes from the same injected clock as the verifier's.
struct InjectedTime(Arc<dyn Clock>);

impl fmt::Debug for InjectedTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InjectedTime")
    }
}

impl TimeProvider for InjectedTime {
    fn current_time(&self) -> Option<UnixTime> {
        self.0.unix_now().map(|s| UnixTime::since_unix_epoch(core::time::Duration::from_secs(s)))
    }
}
