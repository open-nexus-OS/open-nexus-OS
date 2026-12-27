// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `RADIO` (RFC-0105 §2, amendment 2026-12-26; RFC-0136): the stack introduces the driver
//! of the machine's radio. The request names the generation the client holds, the reply the one that
//! is; the driver's request endpoint moves with it when they differ. The stack relays this one
//! capability and no state of the radio's.
//!
//! | reply | meaning | moved capability |
//! |---|---|---|
//! | `OK{generation}`, another one than `have` | a driver the client does not hold yet | the SEND half of its request endpoint |
//! | `OK{generation}` = `have` | the client holds the one that is | none |
//! | `EMPTY` | no driver of a radio now | none |
//! | `DENY` | the client holds no `net.survey` | none |
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; netstackd's contract tests (custody, the gate)

use super::status;

/// Bytes of the request's body and of an `OK` reply's.
pub const RADIO_BODY_LEN: usize = 4;

/// The body of a `RADIO` request: the generation the client holds, 0 = none.
#[must_use]
pub fn encode_radio(have: u32) -> [u8; RADIO_BODY_LEN] {
    have.to_le_bytes()
}

/// The generation of a `RADIO` request's body, or the status that refuses it.
pub fn decode_radio(body: &[u8]) -> Result<u32, u8> {
    body.try_into().map(u32::from_le_bytes).map_err(|_| status::MALFORMED)
}

/// The generation of an `OK` reply's body; `None` for another length or 0, which names none.
#[must_use]
pub fn decode_radio_reply(body: &[u8]) -> Option<u32> {
    decode_radio(body).ok().filter(|generation| *generation != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generation_travels_both_ways() {
        assert_eq!(encode_radio(0x0102_0304), [4, 3, 2, 1]);
        assert_eq!(decode_radio(&encode_radio(7)), Ok(7));
        assert_eq!(decode_radio(&encode_radio(0)), Ok(0));
        assert_eq!(decode_radio_reply(&encode_radio(7)), Some(7));
    }

    #[test]
    fn test_reject_radio_body_of_a_wrong_length() {
        for body in [&[][..], &[1, 0, 0], &[1, 0, 0, 0, 0]] {
            assert_eq!(decode_radio(body), Err(status::MALFORMED));
            assert_eq!(decode_radio_reply(body), None);
        }
        assert_eq!(decode_radio_reply(&encode_radio(0)), None);
    }
}
