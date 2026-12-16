// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `RESOLVE`'s body (RFC-0105 §2 amendment 2026-12-14, the reserved op filled):
//! `{tag:u32, len:u8, name[len]}`. The name is bounded and its syntax checked HERE, before the
//! stack hands it to the protocol library: total 1..=253 bytes, labels 1..=63 of ASCII letters,
//! digits and hyphens (not at a label's ends), no empty label; one trailing dot is accepted and
//! dropped. The answer is an event (`event::RESOLVED`: `flags` = status, `a` = the tag, `b` = the
//! v4 address), as `PING`'s.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Unstable

/// The longest name on the wire (RFC 1035's 255 octets less the length and root bytes).
pub const NAME_MAX: usize = 253;
/// The longest label.
pub const LABEL_MAX: usize = 63;
/// Bytes of a `RESOLVE` body before the name.
pub const RESOLVE_HEAD_LEN: usize = 5;

/// A `RESOLVE` request: the client's tag (echoed in the event) and the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveBody<'a> {
    pub tag: u32,
    /// The name without a trailing dot, syntax-checked.
    pub name: &'a [u8],
}

/// Why a `RESOLVE` body was refused (both answered `MALFORMED`; the split names the reject).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    /// The body is not `5 + len` bytes, the name is empty or longer than [`NAME_MAX`].
    Length,
    /// An empty label, a label over [`LABEL_MAX`], a byte outside letters/digits/hyphen, or a
    /// hyphen at a label's end.
    Label,
}

impl<'a> ResolveBody<'a> {
    /// Encodes into `out`; `None` if the name does not fit or is not a valid name.
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let name = valid_name(self.name).ok()?;
        let total = RESOLVE_HEAD_LEN + name.len();
        let out = out.get_mut(..total)?;
        out[0..4].copy_from_slice(&self.tag.to_le_bytes());
        out[4] = name.len() as u8;
        out[RESOLVE_HEAD_LEN..].copy_from_slice(name);
        Some(total)
    }

    /// Decodes exactly one body, the name checked.
    pub fn decode(body: &'a [u8]) -> Result<Self, NameError> {
        if body.len() < RESOLVE_HEAD_LEN {
            return Err(NameError::Length);
        }
        let len = usize::from(body[4]);
        if body.len() != RESOLVE_HEAD_LEN + len {
            return Err(NameError::Length);
        }
        let tag = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        Ok(Self { tag, name: valid_name(&body[RESOLVE_HEAD_LEN..])? })
    }
}

/// `name` without its one trailing dot, if it is a host name the stack may send out.
pub fn valid_name(name: &[u8]) -> Result<&[u8], NameError> {
    let name = name.strip_suffix(b".").unwrap_or(name);
    if name.is_empty() || name.len() > NAME_MAX {
        return Err(NameError::Length);
    }
    for label in name.split(|b| *b == b'.') {
        let ends_ok = label.first() != Some(&b'-') && label.last() != Some(&b'-');
        let bytes_ok = label.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-');
        if label.is_empty() || label.len() > LABEL_MAX || !ends_ok || !bytes_ok {
            return Err(NameError::Label);
        }
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(tag: u32, name: &[u8]) -> Vec<u8> {
        let mut v = tag.to_le_bytes().to_vec();
        v.push(name.len() as u8);
        v.extend_from_slice(name);
        v
    }

    #[test]
    fn a_name_round_trips_and_loses_its_trailing_dot() {
        let mut out = [0u8; 300];
        let n = ResolveBody { tag: 7, name: b"example.org" }.encode(&mut out).unwrap();
        assert_eq!(
            ResolveBody::decode(&out[..n]),
            Ok(ResolveBody { tag: 7, name: b"example.org" })
        );
        let dotted = body(9, b"example.org.");
        assert_eq!(ResolveBody::decode(&dotted).unwrap().name, b"example.org");
    }

    #[test]
    fn test_reject_resolve_name_too_long() {
        let label = [b'a'; 63];
        let mut long = Vec::new();
        for _ in 0..4 {
            long.extend_from_slice(&label);
            long.push(b'.');
        }
        long.pop(); // 4 * 63 + 3 = 255 bytes
        assert_eq!(valid_name(&long), Err(NameError::Length));
        assert_eq!(valid_name(&long[..253]).map(|n| n.len()), Ok(253));
        assert_eq!(ResolveBody::decode(&body(1, b"")), Err(NameError::Length));
        // A body whose length byte disagrees with its size.
        let mut short = body(1, b"example.org");
        short.pop();
        assert_eq!(ResolveBody::decode(&short), Err(NameError::Length));
        assert_eq!(ResolveBody::decode(&[0; 4]), Err(NameError::Length));
    }

    #[test]
    fn test_reject_resolve_bad_label() {
        let label64 = [b'a'; 64];
        for bad in [
            &b"exa mple.org"[..],
            b"example..org",
            b".example.org",
            b"-example.org",
            b"example-.org",
            b"exam_ple.org",
            b"example.org..",
            &label64,
            b"\xc3\xa9.org",
            b"a\0b.org",
        ] {
            assert_eq!(valid_name(bad), Err(NameError::Label), "{bad:?}");
        }
        assert!(valid_name(b"a-b.c0.example").is_ok());
    }
}
