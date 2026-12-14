// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Why a connection or a trust bundle was refused: one variant, one stable label (RFC-0129
//! §Refusals). Labels are a contract like RFC-0092's refusal labels; never rename one.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// The presented chain does not lead to a trusted anchor, or a signature in it is wrong.
    BadChain,
    /// The validated end entity is not valid for the requested server name.
    NameMismatch,
    /// A certificate of the path is past its notAfter at the injected time.
    Expired,
    /// A certificate of the path is before its notBefore at the injected time.
    NotYetValid,
    /// No pin of the host matches the validated path, or a pin is required and the host has none.
    Unpinned,
    /// The clock has no trusted time.
    NoTrustedTime,
    /// A signature or key algorithm outside the v1 set (SHA-1 included).
    UnsupportedAlgorithm,
    /// A key below the v1 floor (RSA under 2048 bits).
    WeakKey,
    /// DER or a bundle that does not parse.
    BadEncoding,
    /// An input above its bound, refused before it was parsed.
    Oversize,
    /// The peer does not speak TLS 1.3.
    ProtocolVersion,
    /// The peer sent a fatal alert.
    PeerAlert,
    /// The entropy source failed.
    Entropy,
    /// The connection ended before the data was complete.
    Truncated,
    /// A protocol message or record that is structurally wrong.
    Malformed,
}

impl Reject {
    /// The stable label, as it appears in logs and refusal replies.
    pub const fn label(self) -> &'static str {
        match self {
            Self::BadChain => "bad_chain",
            Self::NameMismatch => "name_mismatch",
            Self::Expired => "expired",
            Self::NotYetValid => "not_yet_valid",
            Self::Unpinned => "unpinned",
            Self::NoTrustedTime => "no_trusted_time",
            Self::UnsupportedAlgorithm => "unsupported_algorithm",
            Self::WeakKey => "weak_key",
            Self::BadEncoding => "bad_encoding",
            Self::Oversize => "oversize",
            Self::ProtocolVersion => "protocol_version",
            Self::PeerAlert => "peer_alert",
            Self::Entropy => "entropy",
            Self::Truncated => "truncated",
            Self::Malformed => "malformed",
        }
    }
}

impl core::fmt::Display for Reject {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.label())
    }
}
