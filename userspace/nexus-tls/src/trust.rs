// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The trust store (RFC-0129 §Trust bundle, kind 1): the X.509 anchors a server chain must lead
//! to. Loaded from a bundle, bounded before parsing; every root must parse as an anchor.
//! TLS anchors only: TASK-0160's code-signing roots are another domain and never land here.

use crate::bundle::{self, Reader, KIND_ROOTS};
use crate::Reject;
use alloc::vec::Vec;
use rustls::pki_types::{CertificateDer, TrustAnchor};

/// At most this many roots in one store.
pub const MAX_ROOTS: usize = 256;
/// At most this many bytes per root certificate.
pub const MAX_ROOT_DER: usize = 4096;
// The root count and each root's length travel as u16 in the bundle.
const _: () = assert!(MAX_ROOTS <= u16::MAX as usize);
const _: () = assert!(MAX_ROOT_DER <= u16::MAX as usize);

/// The anchors, owned: the DER as loaded and the anchor fields extracted from it.
#[derive(Clone, Debug)]
pub struct TrustStore {
    anchors: Vec<TrustAnchor<'static>>,
}

impl TrustStore {
    /// Loads a roots bundle. Refuses a bad header, a count or a root above its bound, a root that
    /// is not a parseable certificate, and trailing bytes.
    pub fn from_bundle(bytes: &[u8]) -> Result<Self, Reject> {
        let (count, mut r) = Reader::open(bytes, KIND_ROOTS)?;
        let count = usize::from(count);
        if count > MAX_ROOTS {
            return Err(Reject::Oversize);
        }
        let mut anchors = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(r.u16()?);
            if len > MAX_ROOT_DER {
                return Err(Reject::Oversize);
            }
            anchors.push(anchor(r.take(len)?)?);
        }
        r.finish()?;
        Ok(Self { anchors })
    }

    /// Builds a store from root certificates directly (the same bounds as a bundle).
    pub fn from_roots(roots: &[&[u8]]) -> Result<Self, Reject> {
        Self::from_bundle(&Self::encode_bundle(roots)?)
    }

    /// Writes a roots bundle; refuses what `from_bundle` would refuse to read back.
    pub fn encode_bundle(roots: &[&[u8]]) -> Result<Vec<u8>, Reject> {
        if roots.len() > MAX_ROOTS {
            return Err(Reject::Oversize);
        }
        let mut out = bundle::header(KIND_ROOTS, roots.len())?;
        for der in roots {
            if der.len() > MAX_ROOT_DER {
                return Err(Reject::Oversize);
            }
            anchor(der)?;
            out.extend_from_slice(&(der.len() as u16).to_le_bytes());
            out.extend_from_slice(der);
        }
        Ok(out)
    }

    pub fn anchors(&self) -> &[TrustAnchor<'static>] {
        &self.anchors
    }

    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }
}

fn anchor(der: &[u8]) -> Result<TrustAnchor<'static>, Reject> {
    let cert = CertificateDer::from(der);
    webpki::anchor_from_trusted_cert(&cert).map(|a| a.to_owned()).map_err(|_| Reject::BadEncoding)
}
