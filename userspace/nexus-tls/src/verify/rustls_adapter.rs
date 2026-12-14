// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The verifier as rustls sees it, and the way a refusal travels through rustls and back.
//!
//! rustls carries a verifier's refusal as its own `Error`. Each label the verifier produces has
//! exactly one carrier here, and `reject_from_rustls` reads every carrier back to its label:
//! `Unpinned` is `CertificateError::ApplicationVerificationFailure` and nothing else is, so a
//! pin failure is told apart from every other refusal after the handshake has failed.
//! `WeakKey` has no rustls variant and travels as a fixed `Error::General` text.
//!
//! Handshake signatures are TLS 1.3 only, verified with the provider's algorithms.

use super::validate;
use crate::{Clock, PinPolicy, PinSet, Reject, TrustStore};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    AlertDescription, CertificateError, DigitallySignedStruct, Error, InvalidMessage,
    PeerIncompatible, SignatureScheme,
};

/// What precedes a label that travels as `Error::General`.
const GENERAL_PREFIX: &str = "nexus-tls: ";
/// The labels without a rustls variant of their own; `WeakKey` is the one the verifier produces.
const CARRIED_AS_TEXT: [Reject; 3] = [Reject::WeakKey, Reject::Truncated, Reject::Malformed];

/// The rustls verifier over `verify_server`'s steps: time from `clock` alone, the chain against
/// `store`, the host's pins under `policy`.
pub fn server_cert_verifier(
    clock: Arc<dyn Clock>,
    store: TrustStore,
    pins: PinSet,
    policy: PinPolicy,
) -> Arc<dyn ServerCertVerifier> {
    Arc::new(ServerVerifier {
        clock,
        store,
        pins,
        policy,
        algorithms: crate::provider::signature_algorithms(),
    })
}

pub(crate) struct ServerVerifier {
    clock: Arc<dyn Clock>,
    store: TrustStore,
    pins: PinSet,
    policy: PinPolicy,
    algorithms: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for ServerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerVerifier")
            .field("anchors", &self.store.len())
            .field("pinned_hosts", &self.pins.len())
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for ServerVerifier {
    /// `_rustls_now` is not read: the only time is the injected clock's, and without one the
    /// chain is not looked at.
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _rustls_now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let now = self.clock.unix_now().ok_or_else(|| rustls_from_reject(Reject::NoTrustedTime))?;
        validate(&self.store, &self.pins, self.policy, now, server_name, end_entity, intermediates)
            .map_err(rustls_from_reject)?;
        Ok(ServerCertVerified::assertion())
    }

    /// v1 offers TLS 1.3 only (RFC-0129 §Algorithms): a TLS 1.2 handshake signature is refused
    /// whatever it says.
    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(rustls_from_reject(Reject::ProtocolVersion))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// The rustls error that carries `reject`. One carrier per label, read back by
/// `reject_from_rustls`.
fn rustls_from_reject(reject: Reject) -> Error {
    match reject {
        Reject::BadChain => CertificateError::UnknownIssuer.into(),
        Reject::NameMismatch => CertificateError::NotValidForName.into(),
        Reject::Expired => CertificateError::Expired.into(),
        Reject::NotYetValid => CertificateError::NotValidYet.into(),
        Reject::Unpinned => CertificateError::ApplicationVerificationFailure.into(),
        Reject::UnsupportedAlgorithm => CertificateError::UnsupportedSignatureAlgorithmContext {
            signature_algorithm_id: Vec::new(),
            supported_algorithms: Vec::new(),
        }
        .into(),
        Reject::BadEncoding => CertificateError::BadEncoding.into(),
        Reject::NoTrustedTime => Error::FailedToGetCurrentTime,
        Reject::Oversize => InvalidMessage::CertificatePayloadTooLarge.into(),
        Reject::ProtocolVersion => PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig.into(),
        Reject::PeerAlert => Error::AlertReceived(AlertDescription::HandshakeFailure),
        Reject::Entropy => Error::FailedToGetRandomBytes,
        Reject::WeakKey | Reject::Truncated | Reject::Malformed => {
            let mut text = String::from(GENERAL_PREFIX);
            text.push_str(reject.label());
            Error::General(text)
        }
    }
}

/// The label of a rustls error: what the verifier refused with, or what rustls itself reports
/// about the handshake. An error without a label of its own is `Malformed`.
pub fn reject_from_rustls(err: &Error) -> Reject {
    match err {
        Error::InvalidCertificate(cert) => from_certificate_error(cert),
        Error::NoCertificatesPresented | Error::InvalidCertRevocationList(_) => Reject::BadChain,
        Error::UnsupportedNameType => Reject::NameMismatch,
        Error::FailedToGetCurrentTime => Reject::NoTrustedTime,
        Error::FailedToGetRandomBytes => Reject::Entropy,
        Error::InvalidMessage(InvalidMessage::CertificatePayloadTooLarge) => Reject::Oversize,
        Error::PeerIncompatible(_) => Reject::ProtocolVersion,
        Error::AlertReceived(_) => Reject::PeerAlert,
        Error::General(text) => text
            .strip_prefix(GENERAL_PREFIX)
            .and_then(|label| CARRIED_AS_TEXT.into_iter().find(|r| r.label() == label))
            .unwrap_or(Reject::Malformed),
        _ => Reject::Malformed,
    }
}

fn from_certificate_error(err: &CertificateError) -> Reject {
    match err {
        // The one carrier of a pin failure. Nothing else may ever map here.
        CertificateError::ApplicationVerificationFailure => Reject::Unpinned,
        CertificateError::BadEncoding => Reject::BadEncoding,
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => Reject::Expired,
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            Reject::NotYetValid
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            Reject::NameMismatch
        }
        CertificateError::UnsupportedSignatureAlgorithmContext { .. }
        | CertificateError::UnsupportedSignatureAlgorithmForPublicKeyContext { .. } => {
            Reject::UnsupportedAlgorithm
        }
        // Unknown issuer, a wrong signature (the handshake's included), a wrong purpose,
        // revocation, and what a later rustls adds.
        _ => Reject::BadChain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Reject; 15] = [
        Reject::BadChain,
        Reject::NameMismatch,
        Reject::Expired,
        Reject::NotYetValid,
        Reject::Unpinned,
        Reject::NoTrustedTime,
        Reject::UnsupportedAlgorithm,
        Reject::WeakKey,
        Reject::BadEncoding,
        Reject::Oversize,
        Reject::ProtocolVersion,
        Reject::PeerAlert,
        Reject::Entropy,
        Reject::Truncated,
        Reject::Malformed,
    ];

    #[test]
    fn every_label_survives_the_round_trip() {
        for reject in ALL {
            assert_eq!(reject_from_rustls(&rustls_from_reject(reject)), reject, "{reject}");
        }
    }

    #[test]
    fn only_a_pin_failure_is_carried_as_application_verification_failure() {
        let carrier = Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure);
        for reject in ALL {
            assert_eq!(rustls_from_reject(reject) == carrier, reject == Reject::Unpinned);
        }
    }

    #[test]
    fn test_reject_rustls_errors_never_read_as_a_pin_failure() {
        let others = [
            CertificateError::UnknownIssuer,
            CertificateError::BadSignature,
            CertificateError::InvalidPurpose,
            CertificateError::Revoked,
            CertificateError::UnhandledCriticalExtension,
            CertificateError::UnknownRevocationStatus,
            CertificateError::InvalidOcspResponse,
        ];
        for cert in others {
            assert_eq!(reject_from_rustls(&Error::InvalidCertificate(cert)), Reject::BadChain);
        }
        assert_eq!(reject_from_rustls(&Error::DecryptError), Reject::Malformed);
        assert_eq!(reject_from_rustls(&Error::General(String::from("x"))), Reject::Malformed);
        assert_eq!(
            reject_from_rustls(&Error::General(String::from("nexus-tls: unpinned"))),
            Reject::Malformed
        );
    }
}
