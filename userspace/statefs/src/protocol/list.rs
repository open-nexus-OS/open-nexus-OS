// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The list ops of the statefsd wire: `LIST` (4) and, RFC-0139,
//! `LIST_FROM` (13) — the same answer behind a key, so a list longer than
//! one answer is read whole. Both answers end in one byte `more`: a cut is
//! never silent. A decoder from before that byte reads the same keys.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Stable (v1.0) — wire bytes are a service contract
//! TEST_COVERAGE: Unit tests below + statefsd tests/read_gate_contract.rs

use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::str;

use super::{
    error_from_status, LocalRequest, Request, MAGIC0, MAGIC1, MAX_LIST_LIMIT, OP_LIST,
    OP_LIST_FROM, STATUS_OK, VERSION, VERSION_V2,
};
use crate::{StatefsError, MAX_KEY_LEN};

/// Upper bound of one list answer: what the receive buffer of every
/// client holds. A longer list is read in pages (`LIST_FROM`).
pub const MAX_LIST_RESPONSE_BYTES: usize = 4096;

/// Header of the longest answer form (v2: magic, version, op, status,
/// nonce, count) plus the trailing `more` byte.
const LIST_OVERHEAD: usize = 15 + 1;

// One answer always carries at least one key of any legal length, so
// paging makes progress.
const _: () = assert!(LIST_OVERHEAD + 2 + MAX_KEY_LEN <= MAX_LIST_RESPONSE_BYTES);

fn clamp_limit(limit: u16) -> u16 {
    if limit == 0 {
        1
    } else {
        limit.min(MAX_LIST_LIMIT)
    }
}

/// `LIST` payload: `prefix_len:u16, limit:u16, prefix` (exact length).
pub(super) fn decode_list_payload(payload: &[u8]) -> Result<Request<'_>, u8> {
    if payload.len() < 4 {
        return Err(super::STATUS_MALFORMED);
    }
    let prefix_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    let limit = u16::from_le_bytes([payload[2], payload[3]]);
    if prefix_len > MAX_KEY_LEN {
        return Err(super::STATUS_KEY_TOO_LONG);
    }
    let expected = 4usize.saturating_add(prefix_len);
    if payload.len() != expected {
        return Err(super::STATUS_MALFORMED);
    }
    let prefix = str::from_utf8(&payload[4..expected]).map_err(|_| super::STATUS_MALFORMED)?;
    Ok(Request::List { prefix, limit: clamp_limit(limit) })
}

/// `LIST_FROM` payload: `prefix_len:u16, limit:u16, after_len:u16, prefix,
/// after` (exact length; both strings bounded before they are read).
pub(super) fn decode_list_from_payload(payload: &[u8]) -> Result<LocalRequest<'_>, u8> {
    if payload.len() < 6 {
        return Err(super::STATUS_MALFORMED);
    }
    let prefix_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    let limit = u16::from_le_bytes([payload[2], payload[3]]);
    let after_len = u16::from_le_bytes([payload[4], payload[5]]) as usize;
    if prefix_len > MAX_KEY_LEN || after_len > MAX_KEY_LEN {
        return Err(super::STATUS_KEY_TOO_LONG);
    }
    let prefix_end = 6usize.saturating_add(prefix_len);
    let expected = prefix_end.saturating_add(after_len);
    if payload.len() != expected {
        return Err(super::STATUS_MALFORMED);
    }
    let prefix = str::from_utf8(&payload[6..prefix_end]).map_err(|_| super::STATUS_MALFORMED)?;
    let after =
        str::from_utf8(&payload[prefix_end..expected]).map_err(|_| super::STATUS_MALFORMED)?;
    Ok(LocalRequest::ListFrom { prefix, after, limit: clamp_limit(limit) })
}

pub fn encode_list_request(prefix: &str, limit: u16) -> Result<Vec<u8>, StatefsError> {
    if prefix.len() > MAX_KEY_LEN {
        return Err(StatefsError::KeyTooLong);
    }
    let mut out = Vec::with_capacity(8 + prefix.len());
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, OP_LIST]);
    out.extend_from_slice(&(prefix.len() as u16).to_le_bytes());
    out.extend_from_slice(&clamp_limit(limit).to_le_bytes());
    out.extend_from_slice(prefix.as_bytes());
    Ok(out)
}

/// `LIST_FROM`: keys with `prefix` greater than `after` (empty = from the
/// start), at most `limit`.
pub fn encode_list_from_request(
    prefix: &str,
    after: &str,
    limit: u16,
) -> Result<Vec<u8>, StatefsError> {
    if prefix.len() > MAX_KEY_LEN || after.len() > MAX_KEY_LEN {
        return Err(StatefsError::KeyTooLong);
    }
    let mut out = Vec::with_capacity(10 + prefix.len() + after.len());
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, OP_LIST_FROM]);
    out.extend_from_slice(&(prefix.len() as u16).to_le_bytes());
    out.extend_from_slice(&clamp_limit(limit).to_le_bytes());
    out.extend_from_slice(&(after.len() as u16).to_le_bytes());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(after.as_bytes());
    Ok(out)
}

/// The answer of `op` (`OP_LIST` or `OP_LIST_FROM`): `status, [nonce:u64,]
/// count:u16, (len:u16, key)*, more:u8`. `more` is 1 when the caller said
/// that further keys exist or when not every key of `keys` fitted
/// `max_bytes`.
pub fn encode_list_page(
    op: u8,
    status: u8,
    keys: &[String],
    more: bool,
    max_bytes: usize,
    nonce: Option<u64>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&[MAGIC0, MAGIC1]);
    out.push(if nonce.is_some() { VERSION_V2 } else { VERSION });
    out.push(op | 0x80);
    out.push(status);
    if let Some(nonce) = nonce {
        out.extend_from_slice(&nonce.to_le_bytes());
    }
    let count_pos = out.len();
    out.extend_from_slice(&0u16.to_le_bytes());
    let mut count: u16 = 0;
    let mut cut = false;
    for key in keys {
        let key_bytes = key.as_bytes();
        if key_bytes.len() > MAX_KEY_LEN {
            continue;
        }
        // One byte stays free for `more`.
        let entry_len = 2usize.saturating_add(key_bytes.len());
        if out.len().saturating_add(entry_len).saturating_add(1) > max_bytes || count == u16::MAX {
            cut = true;
            break;
        }
        out.extend_from_slice(&(key_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(key_bytes);
        count += 1;
    }
    out[count_pos..count_pos + 2].copy_from_slice(&count.to_le_bytes());
    out.push(u8::from(more || cut));
    out
}

pub fn encode_list_response(status: u8, keys: &[String], max_bytes: usize) -> Vec<u8> {
    encode_list_page(OP_LIST, status, keys, false, max_bytes, None)
}

pub fn encode_list_response_with_nonce(
    status: u8,
    keys: &[String],
    max_bytes: usize,
    nonce: Option<u64>,
) -> Vec<u8> {
    encode_list_page(OP_LIST, status, keys, false, max_bytes, nonce)
}

/// Decode the answer of `expected_op`: the keys and whether more exist.
/// An answer without the trailing byte (a server from before it) says no.
pub fn decode_list_page(
    expected_op: u8,
    frame: &[u8],
) -> Result<(Vec<String>, bool), StatefsError> {
    if frame.len() < 7 || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return Err(StatefsError::Corrupted);
    }
    if frame[3] != (expected_op | 0x80) {
        return Err(StatefsError::Corrupted);
    }
    let (count, mut pos) = match frame[2] {
        VERSION => (u16::from_le_bytes([frame[5], frame[6]]) as usize, 7usize),
        VERSION_V2 => {
            if frame.len() < 15 {
                return Err(StatefsError::Corrupted);
            }
            (u16::from_le_bytes([frame[13], frame[14]]) as usize, 15usize)
        }
        _ => return Err(StatefsError::Corrupted),
    };
    let status = frame[4];
    if status != STATUS_OK {
        return Err(error_from_status(status));
    }
    // The count is the peer's word: bound it by what the frame can hold.
    if count > frame.len() / 2 {
        return Err(StatefsError::Corrupted);
    }
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 2 > frame.len() {
            return Err(StatefsError::Corrupted);
        }
        let key_len = u16::from_le_bytes([frame[pos], frame[pos + 1]]) as usize;
        pos += 2;
        if key_len > MAX_KEY_LEN || pos + key_len > frame.len() {
            return Err(StatefsError::Corrupted);
        }
        let key = str::from_utf8(&frame[pos..pos + key_len])
            .map_err(|_| StatefsError::Corrupted)?
            .to_string();
        pos += key_len;
        keys.push(key);
    }
    let more = match frame.get(pos) {
        None | Some(0) => false,
        Some(1) => true,
        Some(_) => return Err(StatefsError::Corrupted),
    };
    Ok((keys, more))
}

pub fn decode_list_response(frame: &[u8]) -> Result<Vec<String>, StatefsError> {
    decode_list_page(OP_LIST, frame).map(|(keys, _more)| keys)
}

/// Read a whole list of at most `limit` keys page by page. `ask(after,
/// page_limit)` is one `LIST_FROM` exchange. The loop ends: every page
/// must bring a key behind the last one, or it is refused.
pub fn collect_pages<F>(limit: u16, mut ask: F) -> Result<Vec<String>, StatefsError>
where
    F: FnMut(&str, u16) -> Result<(Vec<String>, bool), StatefsError>,
{
    let want = usize::from(limit.max(1));
    let mut keys: Vec<String> = Vec::new();
    loop {
        let after = keys.last().map_or("", String::as_str);
        let page_limit = (want - keys.len()).min(usize::from(MAX_LIST_LIMIT)) as u16;
        let (page, more) = ask(after, page_limit)?;
        // The server's word is checked: ordered, behind the cursor.
        let ordered = page.first().is_none_or(|first| first.as_str() > after)
            && page.windows(2).all(|pair| pair[0] < pair[1]);
        if !ordered || (more && page.is_empty()) {
            return Err(StatefsError::Corrupted);
        }
        keys.extend(page);
        if !more || keys.len() >= want {
            keys.truncate(want);
            return Ok(keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        decode_local_request_with_nonce, decode_request, STATUS_KEY_TOO_LONG, STATUS_UNSUPPORTED,
    };
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;

    fn local(frame: &[u8]) -> Result<LocalRequest<'_>, u8> {
        decode_local_request_with_nonce(frame).map(|(request, _)| request)
    }

    fn keys(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("/state/list/k{i:03}")).collect()
    }

    #[test]
    fn list_from_request_round_trips() {
        let frame = encode_list_from_request("/state/list/", "/state/list/k041", 37).expect("enc");
        assert_eq!(
            local(&frame),
            Ok(LocalRequest::ListFrom {
                prefix: "/state/list/",
                after: "/state/list/k041",
                limit: 37
            })
        );
        // Whoever decodes the six ordinary ops (the remote gateway) does
        // not know this one.
        assert_eq!(decode_request(&frame).err(), Some(STATUS_UNSUPPORTED));
        // An empty cursor and a limit of zero are legal (zero means one).
        let frame = encode_list_from_request("/state/", "", 0).expect("enc");
        assert_eq!(
            local(&frame),
            Ok(LocalRequest::ListFrom { prefix: "/state/", after: "", limit: 1 })
        );
        // The nonce form carries the same payload.
        let mut v2 = vec![MAGIC0, MAGIC1, VERSION_V2, OP_LIST_FROM];
        v2.extend_from_slice(&7u64.to_le_bytes());
        v2.extend_from_slice(&frame[4..]);
        let (request, nonce) = decode_local_request_with_nonce(&v2).expect("v2");
        assert_eq!(request, LocalRequest::ListFrom { prefix: "/state/", after: "", limit: 1 });
        assert_eq!(nonce, Some(7));
    }

    #[test]
    fn test_reject_list_from_trailing_bytes() {
        let mut frame = encode_list_from_request("/state/list/", "/state/list/k1", 8).expect("enc");
        frame.push(0);
        assert_eq!(local(&frame), Err(super::super::STATUS_MALFORMED));
        // One byte short as well, and a header cut inside its lengths.
        frame.truncate(frame.len() - 2);
        assert_eq!(local(&frame), Err(super::super::STATUS_MALFORMED));
        assert_eq!(local(&frame[..9]), Err(super::super::STATUS_MALFORMED));
        // Not UTF-8.
        let mut frame = encode_list_from_request("/state/", "ab", 8).expect("enc");
        let last = frame.len() - 1;
        frame[last] = 0xFF;
        assert_eq!(local(&frame), Err(super::super::STATUS_MALFORMED));
    }

    #[test]
    fn test_reject_list_from_oversized_cursor() {
        let long = "k".repeat(MAX_KEY_LEN + 1);
        assert_eq!(encode_list_from_request("/state/", &long, 8), Err(StatefsError::KeyTooLong));
        assert_eq!(encode_list_from_request(&long, "", 8), Err(StatefsError::KeyTooLong));
        // A frame that only claims the length is refused before the bytes
        // are looked at.
        let mut frame = vec![MAGIC0, MAGIC1, VERSION, OP_LIST_FROM];
        frame.extend_from_slice(&7u16.to_le_bytes());
        frame.extend_from_slice(&8u16.to_le_bytes());
        frame.extend_from_slice(&((MAX_KEY_LEN + 1) as u16).to_le_bytes());
        frame.extend_from_slice(b"/state/");
        assert_eq!(local(&frame), Err(STATUS_KEY_TOO_LONG));
        // The longest legal cursor is accepted.
        let longest = "k".repeat(MAX_KEY_LEN);
        let frame = encode_list_from_request("/state/", &longest, 8).expect("enc");
        assert!(local(&frame).is_ok());
    }

    #[test]
    fn list_response_says_more_when_cut() {
        let all = keys(40);
        for nonce in [None, Some(9u64)] {
            // Everything fits: no more, unless the caller knows of more.
            let page = encode_list_page(OP_LIST_FROM, STATUS_OK, &all, false, 4096, nonce);
            assert_eq!(decode_list_page(OP_LIST_FROM, &page), Ok((all.clone(), false)));
            let page = encode_list_page(OP_LIST_FROM, STATUS_OK, &all, true, 4096, nonce);
            assert_eq!(decode_list_page(OP_LIST_FROM, &page), Ok((all.clone(), true)));
            // Cut by the byte bound: the answer says so and stays inside it.
            let page = encode_list_page(OP_LIST, STATUS_OK, &all, false, 256, nonce);
            assert!(page.len() <= 256);
            let (got, more) = decode_list_page(OP_LIST, &page).expect("decode");
            assert!(more && !got.is_empty() && got.len() < all.len());
            assert_eq!(got[..], all[..got.len()]);
            // The decoder from before the byte reads the same keys.
            assert_eq!(decode_list_response(&page), Ok(got));
        }
        // An answer without the byte (an older server) is not a cut.
        let mut old = encode_list_page(OP_LIST, STATUS_OK, &all, false, 4096, None);
        old.pop();
        assert_eq!(decode_list_page(OP_LIST, &old), Ok((all, false)));
    }

    #[test]
    fn pages_are_collected_until_the_list_ends_or_the_limit() {
        let all = keys(600);
        let serve = |after: &str, limit: u16| {
            let rest: Vec<String> = all.iter().filter(|k| k.as_str() > after).cloned().collect();
            let page: Vec<String> = rest.iter().take(usize::from(limit).min(37)).cloned().collect();
            let more = page.len() < rest.len();
            Ok((page, more))
        };
        assert_eq!(collect_pages(u16::MAX, serve), Ok(all.clone()));
        assert_eq!(collect_pages(100, serve), Ok(all[..100].to_vec()));
        assert_eq!(collect_pages(0, serve), Ok(all[..1].to_vec()));
        // A refusal on any page is the list's answer.
        let mut calls = 0;
        let refused = collect_pages(u16::MAX, |after, limit| {
            calls += 1;
            if calls == 3 {
                Err(StatefsError::Unavailable)
            } else {
                serve(after, limit)
            }
        });
        assert_eq!(refused, Err(StatefsError::Unavailable));
    }

    #[test]
    fn test_reject_pages_that_do_not_advance() {
        let stuck = |_: &str, _: u16| Ok((vec![String::from("/state/list/k000")], true));
        assert_eq!(collect_pages(u16::MAX, stuck), Err(StatefsError::Corrupted));
        let empty_more = |_: &str, _: u16| Ok((Vec::new(), true));
        assert_eq!(collect_pages(u16::MAX, empty_more), Err(StatefsError::Corrupted));
        let unordered =
            |_: &str, _: u16| Ok((vec![String::from("/state/b"), String::from("/state/a")], false));
        assert_eq!(collect_pages(u16::MAX, unordered), Err(StatefsError::Corrupted));
    }

    #[test]
    fn test_reject_list_page_of_another_op_or_shape() {
        let page = encode_list_page(OP_LIST, STATUS_OK, &keys(3), false, 4096, None);
        assert_eq!(decode_list_page(OP_LIST_FROM, &page), Err(StatefsError::Corrupted));
        // A count the frame cannot hold.
        let mut forged = page.clone();
        forged[5..7].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(decode_list_page(OP_LIST, &forged), Err(StatefsError::Corrupted));
        // A `more` byte that is neither 0 nor 1.
        let mut forged = page.clone();
        let last = forged.len() - 1;
        forged[last] = 7;
        assert_eq!(decode_list_page(OP_LIST, &forged), Err(StatefsError::Corrupted));
        // A refusal carries its status.
        let refused =
            encode_list_page(OP_LIST, super::super::STATUS_UNAVAILABLE, &[], false, 64, None);
        assert_eq!(decode_list_page(OP_LIST, &refused), Err(StatefsError::Unavailable));
    }
}
