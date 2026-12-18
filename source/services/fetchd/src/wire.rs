// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd wire v1 (RFC-0129 "fetchd wire v1"): one request, `OP_GET`, and its reply.
//! Every length is checked before a byte behind it is read; a reply fits one IPC frame.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal — the layout is RFC-0129's
//! TEST_COVERAGE: tests/wire.rs
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

use alloc::vec::Vec;

use fetch::{FetchError, Reject};
use nexus_net::wire::WireAddr;

pub const MAGIC: [u8; 2] = *b"FE";
pub const VERSION: u8 = 1;
pub const OP_GET: u8 = 1;
/// A reply's op: the request's with this bit.
pub const OP_REPLY_BIT: u8 = 0x80;

/// The longest URL a request carries.
pub const URL_MAX: usize = 512;
/// `[F, E, ver, op, nonce:u32, via_ip:[u8;4], via_port:u16, url_len:u16]`.
pub const GET_HEAD_LEN: usize = 16;
/// `[F, E, ver, op|0x80, status, nonce:u32, reason, http_status:u16, connect_ms:u16,
/// handshake_ms:u16, total_ms:u16, body_len:u32, inline_len:u16]`.
pub const REPLY_HEAD_LEN: usize = 24;
/// The body a reply carries at most: what one IPC frame holds beyond the head.
pub const INLINE_BODY_MAX: usize = nexus_abi::IPC_PAYLOAD_MAX - REPLY_HEAD_LEN;

pub mod status {
    /// A complete response of any HTTP status (a redirect is returned, never followed).
    pub const OK: u8 = 0;
    /// The sender does not hold `net.fetch`, or policyd did not say.
    pub const DENIED: u8 = 1;
    pub const MALFORMED: u8 = 2;
    /// Refused for `reason`.
    pub const REFUSED: u8 = 3;
    /// The name did not resolve, the connection was not made or it broke.
    pub const UNREACHABLE: u8 = 4;
    /// No answer within the service's deadline.
    pub const TIMEOUT: u8 = 5;
    /// One fetch runs and the queue is full.
    pub const BUSY: u8 = 6;
    /// No stack session or no trust set.
    pub const UNAVAILABLE: u8 = 7;

    pub const fn label(status: u8) -> &'static str {
        match status {
            OK => "ok",
            DENIED => "denied",
            MALFORMED => "malformed",
            REFUSED => "refused",
            UNREACHABLE => "unreachable",
            TIMEOUT => "timeout",
            BUSY => "busy",
            UNAVAILABLE => "unavailable",
            _ => "unknown",
        }
    }
}

/// Why a request was refused: one byte per label of `nexus_tls::Reject` and `fetch::FetchError`
/// (two variants with one label share its byte). Never renumber.
pub mod reason {
    use super::{FetchError, Reject};

    pub const NONE: u8 = 0;
    pub const BAD_CHAIN: u8 = 1;
    pub const NAME_MISMATCH: u8 = 2;
    pub const EXPIRED: u8 = 3;
    pub const NOT_YET_VALID: u8 = 4;
    pub const UNPINNED: u8 = 5;
    pub const NO_TRUSTED_TIME: u8 = 6;
    pub const UNSUPPORTED_ALGORITHM: u8 = 7;
    pub const WEAK_KEY: u8 = 8;
    pub const BAD_ENCODING: u8 = 9;
    pub const OVERSIZE: u8 = 10;
    pub const PROTOCOL_VERSION: u8 = 11;
    pub const PEER_ALERT: u8 = 12;
    pub const ENTROPY: u8 = 13;
    pub const TRUNCATED: u8 = 14;
    pub const MALFORMED: u8 = 15;
    pub const PLAINTEXT_SCHEME: u8 = 16;
    pub const HOST_SYNTAX: u8 = 17;
    pub const PATH_SYNTAX: u8 = 18;
    pub const URL_TOO_LONG: u8 = 19;
    pub const HEADER_BLOCK_OVERSIZE: u8 = 20;
    pub const TOO_MANY_HEADERS: u8 = 21;
    pub const BAD_CHUNK_SIZE: u8 = 22;
    pub const BODY_OVER_CAP: u8 = 23;
    pub const NET: u8 = 24;

    /// The byte of a TLS refusal (exhaustive: a new variant does not compile without its byte).
    pub const fn of_reject(reject: Reject) -> u8 {
        match reject {
            Reject::BadChain => BAD_CHAIN,
            Reject::NameMismatch => NAME_MISMATCH,
            Reject::Expired => EXPIRED,
            Reject::NotYetValid => NOT_YET_VALID,
            Reject::Unpinned => UNPINNED,
            Reject::NoTrustedTime => NO_TRUSTED_TIME,
            Reject::UnsupportedAlgorithm => UNSUPPORTED_ALGORITHM,
            Reject::WeakKey => WEAK_KEY,
            Reject::BadEncoding => BAD_ENCODING,
            Reject::Oversize => OVERSIZE,
            Reject::ProtocolVersion => PROTOCOL_VERSION,
            Reject::PeerAlert => PEER_ALERT,
            Reject::Entropy => ENTROPY,
            Reject::Truncated => TRUNCATED,
            Reject::Malformed => MALFORMED,
        }
    }

    /// The byte of a fetch failure (exhaustive like [`of_reject`]).
    pub fn of_fetch(error: &FetchError) -> u8 {
        match error {
            FetchError::PlaintextScheme => PLAINTEXT_SCHEME,
            FetchError::HostSyntax => HOST_SYNTAX,
            FetchError::PathSyntax => PATH_SYNTAX,
            FetchError::UrlTooLong => URL_TOO_LONG,
            FetchError::HeaderBlockOversize => HEADER_BLOCK_OVERSIZE,
            FetchError::TooManyHeaders => TOO_MANY_HEADERS,
            FetchError::BadChunkSize => BAD_CHUNK_SIZE,
            FetchError::BodyOverCap => BODY_OVER_CAP,
            FetchError::Truncated => TRUNCATED,
            FetchError::Malformed => MALFORMED,
            FetchError::Tls(reject) => of_reject(*reject),
            FetchError::Net(_) => NET,
        }
    }

    /// The label of a reason byte, as the libraries spell it.
    pub const fn label(reason: u8) -> &'static str {
        match reason {
            NONE => "none",
            BAD_CHAIN => "bad_chain",
            NAME_MISMATCH => "name_mismatch",
            EXPIRED => "expired",
            NOT_YET_VALID => "not_yet_valid",
            UNPINNED => "unpinned",
            NO_TRUSTED_TIME => "no_trusted_time",
            UNSUPPORTED_ALGORITHM => "unsupported_algorithm",
            WEAK_KEY => "weak_key",
            BAD_ENCODING => "bad_encoding",
            OVERSIZE => "oversize",
            PROTOCOL_VERSION => "protocol_version",
            PEER_ALERT => "peer_alert",
            ENTROPY => "entropy",
            TRUNCATED => "truncated",
            MALFORMED => "malformed",
            PLAINTEXT_SCHEME => "plaintext_scheme",
            HOST_SYNTAX => "host_syntax",
            PATH_SYNTAX => "path_syntax",
            URL_TOO_LONG => "url_too_long",
            HEADER_BLOCK_OVERSIZE => "header_block_oversize",
            TOO_MANY_HEADERS => "too_many_headers",
            BAD_CHUNK_SIZE => "bad_chunk_size",
            BODY_OVER_CAP => "body_over_cap",
            NET => "net",
            _ => "unknown",
        }
    }
}

/// A decoded `OP_GET`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Get<'a> {
    pub nonce: u32,
    /// Where to connect instead of resolving the URL's host; the name is validated either way.
    pub via: Option<WireAddr>,
    pub url: &'a str,
}

/// The `OP_GET` frame; `None` for a URL that is empty or above `URL_MAX`.
pub fn encode_get(nonce: u32, via: Option<WireAddr>, url: &str) -> Option<Vec<u8>> {
    if url.is_empty() || url.len() > URL_MAX {
        return None;
    }
    let via = via.unwrap_or(WireAddr { ip: [0; 4], port: 0 });
    let mut out = Vec::with_capacity(GET_HEAD_LEN + url.len());
    out.extend_from_slice(&[MAGIC[0], MAGIC[1], VERSION, OP_GET]);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&via.ip);
    out.extend_from_slice(&via.port.to_le_bytes());
    out.extend_from_slice(&(url.len() as u16).to_le_bytes());
    out.extend_from_slice(url.as_bytes());
    Some(out)
}

/// Decodes an `OP_GET`. `Err` carries the nonce when the frame is long enough to hold one (the
/// refusal echoes it), else 0. The URL's own syntax is the fetch library's to judge.
pub fn decode_get(frame: &[u8]) -> Result<Get<'_>, u32> {
    let nonce = match frame.get(4..8) {
        Some(b) if frame[..2] == MAGIC => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        _ => 0,
    };
    if frame.len() < GET_HEAD_LEN
        || frame[..2] != MAGIC
        || frame[2] != VERSION
        || frame[3] != OP_GET
    {
        return Err(nonce);
    }
    let ip = [frame[8], frame[9], frame[10], frame[11]];
    let port = u16::from_le_bytes([frame[12], frame[13]]);
    let url_len = usize::from(u16::from_le_bytes([frame[14], frame[15]]));
    if url_len == 0 || url_len > URL_MAX || frame.len() != GET_HEAD_LEN + url_len {
        return Err(nonce);
    }
    let via = match (ip == [0; 4], port == 0) {
        (true, true) => None,
        (false, false) => Some(WireAddr { ip, port }),
        _ => return Err(nonce),
    };
    let url = core::str::from_utf8(&frame[GET_HEAD_LEN..]).map_err(|_| nonce)?;
    Ok(Get { nonce, via, url })
}

/// The answer to one `OP_GET`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub status: u8,
    pub nonce: u32,
    pub reason: u8,
    pub http_status: u16,
    /// Connect start to established, the handshake, acceptance to answer (saturating).
    pub connect_ms: u16,
    pub handshake_ms: u16,
    pub total_ms: u16,
    /// Body bytes received.
    pub body_len: u32,
    /// The body (complete with `OK`; the prefix received with `REFUSED body_over_cap`).
    pub inline: Vec<u8>,
}

impl Reply {
    /// An answer that carries only its status.
    pub fn plain(status: u8, nonce: u32) -> Self {
        Self { status, nonce, ..Self::default() }
    }

    /// A refusal with its reason.
    pub fn refused(nonce: u32, reason: u8) -> Self {
        Self { status: status::REFUSED, nonce, reason, ..Self::default() }
    }

    /// The frame; an inline body above `INLINE_BODY_MAX` is cut there.
    pub fn encode(&self) -> Vec<u8> {
        let inline = &self.inline[..self.inline.len().min(INLINE_BODY_MAX)];
        let mut out = Vec::with_capacity(REPLY_HEAD_LEN + inline.len());
        out.extend_from_slice(&[MAGIC[0], MAGIC[1], VERSION, OP_GET | OP_REPLY_BIT, self.status]);
        out.extend_from_slice(&self.nonce.to_le_bytes());
        out.push(self.reason);
        out.extend_from_slice(&self.http_status.to_le_bytes());
        out.extend_from_slice(&self.connect_ms.to_le_bytes());
        out.extend_from_slice(&self.handshake_ms.to_le_bytes());
        out.extend_from_slice(&self.total_ms.to_le_bytes());
        out.extend_from_slice(&self.body_len.to_le_bytes());
        out.extend_from_slice(&(inline.len() as u16).to_le_bytes());
        out.extend_from_slice(inline);
        out
    }

    /// Decodes a reply: the exact length its `inline_len` names, nothing else.
    pub fn decode(frame: &[u8]) -> Option<Self> {
        if frame.len() < REPLY_HEAD_LEN
            || frame[..2] != MAGIC
            || frame[2] != VERSION
            || frame[3] != (OP_GET | OP_REPLY_BIT)
        {
            return None;
        }
        let u16_at = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
        let u32_at = |at: usize| {
            u32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]])
        };
        let inline_len = usize::from(u16_at(22));
        if inline_len > INLINE_BODY_MAX || frame.len() != REPLY_HEAD_LEN + inline_len {
            return None;
        }
        Some(Self {
            status: frame[4],
            nonce: u32_at(5),
            reason: frame[9],
            http_status: u16_at(10),
            connect_ms: u16_at(12),
            handshake_ms: u16_at(14),
            total_ms: u16_at(16),
            body_len: u32_at(18),
            inline: frame[REPLY_HEAD_LEN..].to_vec(),
        })
    }
}
