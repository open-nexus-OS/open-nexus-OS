// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host/std backend for rngd — for testing and development.
//!
//! The host half: errors, the ready notifier and the wire's encode/parse helpers. Every
//! answer, host and OS, comes from the pipeline (`serve::get_entropy`); there is no mock
//! entropy here.

use crate::protocol::*;

/// Errors from the rngd service.
#[derive(Debug, thiserror::Error)]
pub enum RngdError {
    #[error("ipc: {0}")]
    Ipc(String),
    #[error("rng device unavailable")]
    DeviceUnavailable,
}

/// Result type for rngd operations.
pub type RngdResult<T> = Result<T, RngdError>;

/// Notifies init once the service reports readiness.
pub struct ReadyNotifier(Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    /// Creates a notifier from the provided closure.
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(Box::new(func))
    }

    /// Signals readiness to the caller.
    pub fn notify(self) {
        (self.0)();
    }
}

/// Parse a GET_ENTROPY request frame.
///
/// Returns `Some(n)` where n is the requested byte count, or `None` if malformed.
pub fn parse_get_entropy_request(frame: &[u8]) -> Option<usize> {
    if frame.len() != GET_ENTROPY_REQ_LEN {
        return None;
    }
    if frame[0] != MAGIC0 || frame[1] != MAGIC1 || frame[2] != VERSION {
        return None;
    }
    if frame[3] != OP_GET_ENTROPY {
        return None;
    }
    // frame[4..8] = nonce (ignored in host parsing helper)
    let n = u16::from_le_bytes([frame[8], frame[9]]) as usize;
    Some(n)
}

/// Encode a GET_ENTROPY request frame.
pub fn encode_get_entropy_request(n: u16) -> Vec<u8> {
    let mut frame = Vec::with_capacity(GET_ENTROPY_REQ_LEN);
    frame.push(MAGIC0);
    frame.push(MAGIC1);
    frame.push(VERSION);
    frame.push(OP_GET_ENTROPY);
    frame.extend_from_slice(&0u32.to_le_bytes()); // nonce
    frame.extend_from_slice(&n.to_le_bytes());
    frame
}

/// Parse a response frame.
///
/// Returns `Some((status, payload))` or `None` if malformed.
pub fn parse_response(frame: &[u8]) -> Option<(u8, Vec<u8>)> {
    if frame.len() < 9 {
        return None;
    }
    if frame[0] != MAGIC0 || frame[1] != MAGIC1 || frame[2] != VERSION {
        return None;
    }
    if frame[3] != (OP_GET_ENTROPY | OP_RESPONSE) {
        return None;
    }
    let status = frame[4];
    // frame[5..9] = nonce
    let payload = frame[9..].to_vec();
    Some((status, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_parse_request() {
        let frame = encode_get_entropy_request(32);
        let n = parse_get_entropy_request(&frame);
        assert_eq!(n, Some(32));
    }

    #[test]
    fn test_parse_malformed_request() {
        // Wrong magic
        let frame = vec![b'X', b'Y', VERSION, OP_GET_ENTROPY, 0, 32];
        assert!(parse_get_entropy_request(&frame).is_none());

        // Too short
        let frame = vec![MAGIC0, MAGIC1, VERSION];
        assert!(parse_get_entropy_request(&frame).is_none());
    }

    #[test]
    fn test_parse_response_rejects_wrong_op() {
        let mut frame = vec![MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY, STATUS_OK, 0, 0, 0, 0];
        frame.push(0xAA);
        assert!(parse_response(&frame).is_none());
    }

    #[test]
    fn test_parse_response_too_short() {
        let frame = vec![MAGIC0, MAGIC1, VERSION, OP_GET_ENTROPY | OP_RESPONSE, STATUS_OK];
        assert!(parse_response(&frame).is_none());
    }
}
