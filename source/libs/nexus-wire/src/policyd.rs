// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Policyd service frames (v1/v2/v3) shared between init-lite, policyd, and
//! clients. v1 is the legacy bring-up wire (no correlation), v2 adds
//! nonce-correlated requests/responses (RFC-0019), v3 switches
//! requester/target to stable u64 service ids.

/// First magic byte (`'P'`) — crate-private: only touched via the codecs.
pub(crate) const MAGIC0: u8 = b'P';
/// Second magic byte (`'O'`).
pub(crate) const MAGIC1: u8 = b'O';

pub use crate::policyd_app_grants::{
    decode_app_grants_get, decode_app_grants_put, decode_app_grants_rsp, encode_app_grants_get,
    encode_app_grants_put, encode_app_grants_rsp, GrantList,
};
pub use crate::policyd_memory_grant::{
    memory_grant, memory_grant_mib, MEMORY_MIB_MAX, PERMISSION_MEMORY_PREFIX,
};

/// Policyd protocol version 1 (legacy bring-up, no correlation).
pub const VERSION_V1: u8 = 1;
/// Policyd protocol version 2 (nonce-correlated requests/responses).
pub const VERSION_V2: u8 = 2;
/// Policyd protocol version 3 (nonce-correlated, ID-based requester/target).
pub const VERSION_V3: u8 = 3;

/// Policy check opcode (bring-up).
pub const OP_CHECK: u8 = 1;
/// Route authorization check opcode.
pub const OP_ROUTE: u8 = 2;
/// Exec authorization check opcode.
pub const OP_EXEC: u8 = 3;
/// Capability check opcode (bring-up, service-id bound).
pub const OP_CHECK_CAP: u8 = 4;
/// ABI syscall profile fetch opcode (nonce-correlated, v2).
pub const OP_ABI_PROFILE_GET: u8 = 6;
/// RFC-0091 §6: authenticated, epoch-guarded per-subject ABI mode switch.
pub const OP_SET_ABI_MODE: u8 = 7;
/// RFC-0091 §7: an enforcement seam asks policyd to evaluate one governed
/// argument tuple for a subject (policyd holds profile, mode and learn state).
pub const OP_ABI_EVAL: u8 = 8;
/// RFC-0091 §5: the learn collector's counters for a mode-switch authority.
pub const OP_ABI_LEARN_STATS: u8 = 9;
/// RFC-0111 §6 (ADR-0084): the bundle manager publishes one installed app's manifest grants
/// (`nexus.permission.*`) to the one permission authority. Sender must hold
/// `app.grants.publish`; an unknown permission rejects the whole app (`STATUS_DENY`).
pub const OP_APP_GRANTS_PUT: u8 = 10;
/// RFC-0111 §6: the lifecycle authority / the service launcher ask an app's grants. Sender
/// must hold `app.grants.read`; an app never published answers `STATUS_DENY` (fail-closed).
pub const OP_APP_GRANTS_GET: u8 = 11;
/// ADR-0107: the bus seam asks policyd whether a remote principal (a device id) holds one right of
/// the closed remote vocabulary from a source address. Only dsoftbusd holding `policy.delegate` is
/// answered; every other sender gets `STATUS_DENY`.
pub const OP_REMOTE_EVAL: u8 = 12;
/// A remote principal's id on the wire: 32 lowercase hex characters (RFC-0128 §2).
pub const REMOTE_PEER_ID_BYTES: usize = 32;
/// Longest remote right name on the wire.
pub const MAX_REMOTE_RIGHT_BYTES: usize = 32;

/// Longest bundle id an app-grants frame carries (= the requester bound).
pub const MAX_APP_ID_BYTES: usize = 48;
/// Longest permission name (`nexus.permission.*` / `app.<bundle>.<CAP>`).
pub const MAX_GRANT_BYTES: usize = 48;
/// Most grants one app may hold — the manifest's `caps` plus the grants its other fields become.
pub const MAX_APP_GRANTS: usize = 16;
/// The grant a non-empty `background = [...]` in the manifest becomes (RFC-0111 §4/§6): an app
/// holding it is not frozen for being hidden. ONE name for the publisher (bundlemgrd), the
/// authority (policyd) and the lifecycle authority (abilitymgr) — deny-by-default without it.
pub const PERMISSION_BACKGROUND: &str = "nexus.permission.BACKGROUND";
/// The grant a `restorable = true` manifest becomes (RFC-0100 §6, ADR-0086): the app's own
/// state record in statefsd (`/state/app/@self/…`, the sender's kernel identity names the
/// owner) — its `@persist` fields come back after a kill. Derived by the publisher
/// (bundlemgrd), routed by the launcher (execd) as `svc.state`, never named in `caps`.
pub const PERMISSION_STATE: &str = "nexus.permission.STATE";

/// Status: allowed.
pub const STATUS_ALLOW: u8 = 0;
/// Status: denied.
pub const STATUS_DENY: u8 = 1;
/// Status: malformed.
pub const STATUS_MALFORMED: u8 = 2;
/// Status: unsupported op/version.
pub const STATUS_UNSUPPORTED: u8 = 3;
/// RFC-0091 §4: the request named an epoch that is not the subject's current one.
pub const STATUS_STALE: u8 = 4;

/// RFC-0091 §6 ABI modes.
/// Enforce (default every boot): decisions apply, nothing is learned.
pub const ABI_MODE_ENFORCE: u8 = 0;
/// Learn: decisions apply unchanged, would-deny evaluations emit learn records.
pub const ABI_MODE_LEARN: u8 = 1;

/// `OP_ABI_EVAL` class bytes (mirror `nexus_abi::abi_filter::SyscallClass`).
pub const ABI_CLASS_STATEFS_PUT: u8 = 1;
/// `net.bind` / listen / udp-bind.
pub const ABI_CLASS_NET_BIND: u8 = 2;
/// `net.connect`.
pub const ABI_CLASS_NET_CONNECT: u8 = 3;
/// Longest statefs path an eval request carries (mirrors `MAX_STATEFS_PATH_BYTES`).
pub const MAX_ABI_EVAL_PATH_BYTES: usize = 128;

/// Maximum encoded ABI-profile bytes carried in an ABI_PROFILE_GET response —
/// the wire bound (`nexus-abi`'s `abi_filter` decoder re-sources this value).
/// RFC-0091 §3: v2 profiles (24 rules, port ranges, CIDRs) need the larger bound.
pub const MAX_PROFILE_BYTES: usize = 1024;

/// Nonce used to correlate requests and responses (v2).
pub type Nonce = u32;

crate::frames! {
    protocol(magic0 = MAGIC0, magic1 = MAGIC1, version = VERSION_V2);

    /// v2 ROUTE request:
    /// `[P,O,ver=2,OP_ROUTE, nonce:u32le, req_len:u8, req..., tgt_len:u8, tgt...]`.
    request encode_route_v2 / decode_route_v2 (op = OP_ROUTE) {
        nonce: u32le,
        requester: bytes8(min = 1, max = 48),
        target: bytes8(min = 1, max = 48),
    }
    /// v2 EXEC request:
    /// `[P,O,ver=2,OP_EXEC, nonce:u32le, req_len:u8, req..., image_id:u8]`.
    request encode_exec_v2 / decode_exec_v2 (op = OP_EXEC) {
        nonce: u32le,
        requester: bytes8(min = 1, max = 48),
        image_id: u8,
    }
    /// v3 ROUTE request:
    /// `[P,O,ver=3,OP_ROUTE, nonce:u32le, requester_id:u64le, target_id:u64le]`.
    request encode_route_v3_id / decode_route_v3_id (op = OP_ROUTE, version = VERSION_V3) {
        nonce: u32le,
        requester_id: u64le,
        target_id: u64le,
    }
    /// v3 EXEC request:
    /// `[P,O,ver=3,OP_EXEC, nonce:u32le, requester_id:u64le, image_id:u8]`.
    request encode_exec_v3_id / decode_exec_v3_id (op = OP_EXEC, version = VERSION_V3) {
        nonce: u32le,
        requester_id: u64le,
        image_id: u8,
    }
    /// v2 ABI profile fetch request:
    /// `[P,O,ver=2,OP_ABI_PROFILE_GET, nonce:u32le, subject_id:u64le]`.
    #[must_use = "encoded/decoded profile requests must be checked before use"]
    request encode_abi_profile_get_v2 / decode_abi_profile_get_v2 (op = OP_ABI_PROFILE_GET) {
        nonce: u32le,
        subject_id: u64le,
    }
    /// v2 ABI mode switch request (RFC-0091 §6):
    /// `[P,O,ver=2,OP_SET_ABI_MODE, nonce:u32le, subject_id:u64le, mode:u8, epoch:u32le]`.
    /// Reply is the generic `encode_rsp_v2` with `STATUS_ALLOW|DENY|STALE|UNSUPPORTED`.
    request encode_set_abi_mode_v2 / decode_set_abi_mode_v2 (op = OP_SET_ABI_MODE) {
        nonce: u32le,
        subject_id: u64le,
        mode: u8,
        epoch: u32le,
    }
    /// v2 learn-collector stats request (RFC-0091 §5):
    /// `[P,O,ver=2,OP_ABI_LEARN_STATS, nonce:u32le, subject_id:u64le]`.
    request encode_abi_learn_stats_v2 / decode_abi_learn_stats_v2 (op = OP_ABI_LEARN_STATS) {
        nonce: u32le,
        subject_id: u64le,
    }
    /// v2 learn-collector stats reply:
    /// `[P,O,ver=2,OP_ABI_LEARN_STATS|0x80, nonce:u32le, status:u8, mode:u8,
    ///   admitted:u32le, emitted:u32le, dropped:u32le]` — `mode` is the subject's
    /// current mode, the counters are the (process-wide) collector's.
    reply encode_abi_learn_stats_rsp_v2 / decode_abi_learn_stats_rsp_v2 (op = OP_ABI_LEARN_STATS) {
        nonce: u32le,
        status: u8,
        mode: u8,
        admitted: u32le,
        emitted: u32le,
        dropped: u32le,
    }
    /// v2 ABI evaluation request (RFC-0091 §7), one shape for every class:
    /// `[P,O,ver=2,OP_ABI_EVAL, nonce:u32le, subject_id:u64le, class:u8, addr_class:u8,
    ///   port:u16le, addr_be:u32le, payload_len:u32le, deadline_ms:u32le, path_len:u8, path...]`.
    /// `addr_be` is the IPv4 address as big-endian `u32` (`net.connect`), `addr_class`
    /// 0 loopback / 1 any (`net.bind`), `path` the canonical statefs path (`statefs.put`).
    /// Reply is the generic `encode_rsp_v2` with `STATUS_ALLOW|DENY|MALFORMED|UNSUPPORTED`.
    #[allow(clippy::too_many_arguments)]
    request encode_abi_eval_v2 / decode_abi_eval_v2 (op = OP_ABI_EVAL) {
        nonce: u32le,
        subject_id: u64le,
        class: u8,
        addr_class: u8,
        port: u16le,
        addr_be: u32le,
        payload_len: u32le,
        deadline_ms: u32le,
        path: bytes8(min = 0, max = MAX_ABI_EVAL_PATH_BYTES),
    }
    /// v2 remote-principal evaluation request (ADR-0107):
    /// `[P,O,ver=2,OP_REMOTE_EVAL, nonce:u32le, peer_len:u8=32, peer[32], source_be:u32le,
    ///   right_len:u8, right...]`. `peer` is the device id (lowercase hex), `source_be` the IPv4
    /// source as big-endian `u32`, `right` one name of the closed remote vocabulary.
    /// Reply is the generic `encode_rsp_v2` with `STATUS_ALLOW|DENY|MALFORMED`.
    request encode_remote_eval_v2 / decode_remote_eval_v2 (op = OP_REMOTE_EVAL) {
        nonce: u32le,
        peer: bytes8(min = REMOTE_PEER_ID_BYTES, max = REMOTE_PEER_ID_BYTES),
        source_be: u32le,
        right: bytes8(min = 1, max = MAX_REMOTE_RIGHT_BYTES),
    }
    /// v2 ABI profile fetch response:
    /// `[P,O,ver=2,OP_ABI_PROFILE_GET|0x80,nonce:u32le,status:u8,_reserved:u8,profile_len:u16le,profile...]`.
    #[must_use = "encoded/decoded profile responses must be checked before use"]
    reply encode_abi_profile_rsp_v2 / decode_abi_profile_rsp_v2 (op = OP_ABI_PROFILE_GET) {
        nonce: u32le,
        status: u8,
        _reserved: pad(1),
        profile: bytes16(min = 0, max = MAX_PROFILE_BYTES),
    }
    /// v2 response: `[P,O,ver=2,op|0x80, nonce:u32le, status:u8, _reserved:u8]`.
    reply fixed encode encode_rsp_v2 (op = caller) {
        nonce: u32le,
        status: u8,
        _reserved: pad(1),
    }
    /// v3 response: `[P,O,ver=3,op|0x80, nonce:u32le, status:u8, _reserved:u8]`.
    reply fixed encode encode_rsp_v3 (op = caller, version = VERSION_V3) {
        nonce: u32le,
        status: u8,
        _reserved: pad(1),
    }
}

/// Decodes a v2/v3 response and returns (ver, op, nonce, status).
pub fn decode_rsp_v2_or_v3(frame: &[u8]) -> Option<(u8, u8, Nonce, u8)> {
    let mut r = crate::codec::Reader::new(frame);
    r.expect_u8(MAGIC0)?;
    r.expect_u8(MAGIC1)?;
    let ver = r.take_u8()?;
    if ver != VERSION_V2 && ver != VERSION_V3 {
        return None;
    }
    let op_byte = r.take_u8()?;
    if (op_byte & 0x80) == 0 {
        return None;
    }
    let nonce = r.take_u32le()?;
    let status = r.take_u8()?;
    r.skip(1)?;
    r.finish_exact()?;
    Some((ver, op_byte & !0x80, nonce, status))
}

/// Decodes a v2 response and returns (op, nonce, status).
pub fn decode_rsp_v2(frame: &[u8]) -> Option<(u8, Nonce, u8)> {
    match decode_rsp_v2_or_v3(frame)? {
        (VERSION_V2, op, nonce, status) => Some((op, nonce, status)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_v3_id_golden() {
        let mut buf = [0u8; 32];
        let n =
            encode_route_v3_id(0x11223344, 0x0102_0304_0506_0708, 0xA0A1_A2A3_A4A5_A6A7, &mut buf)
                .unwrap();
        const GOLDEN: [u8; 24] = [
            b'P', b'O', 3, 2, // magic + ver + OP_ROUTE
            0x44, 0x33, 0x22, 0x11, // nonce LE
            0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, // requester_id LE
            0xA7, 0xA6, 0xA5, 0xA4, 0xA3, 0xA2, 0xA1, 0xA0, // target_id LE
        ];
        assert_eq!(&buf[..n], &GOLDEN);
        let (nonce, req, tgt) = decode_route_v3_id(&buf[..n]).unwrap();
        assert_eq!(nonce, 0x11223344);
        assert_eq!(req, 0x0102_0304_0506_0708);
        assert_eq!(tgt, 0xA0A1_A2A3_A4A5_A6A7);
    }

    #[test]
    fn exec_v3_id_golden() {
        let mut buf = [0u8; 32];
        let n = encode_exec_v3_id(0x01020304, 0x1122_3344_5566_7788, 9, &mut buf).unwrap();
        const GOLDEN: [u8; 17] = [
            b'P', b'O', 3, 3, // magic + ver + OP_EXEC
            0x04, 0x03, 0x02, 0x01, // nonce LE
            0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, // requester_id LE
            9,    // image_id
        ];
        assert_eq!(&buf[..n], &GOLDEN);
        let (nonce, req, img) = decode_exec_v3_id(&buf[..n]).unwrap();
        assert_eq!(nonce, 0x01020304);
        assert_eq!(req, 0x1122_3344_5566_7788);
        assert_eq!(img, 9);
    }

    #[test]
    fn rsp_v3_golden() {
        let frame = encode_rsp_v3(OP_ROUTE, 0xAABBCCDD, STATUS_DENY);
        const GOLDEN: [u8; 10] = [
            b'P',
            b'O',
            3,
            (2 | 0x80),
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            1, // STATUS_DENY
            0,
        ];
        assert_eq!(frame, GOLDEN);
        let (ver, op, nonce, status) = decode_rsp_v2_or_v3(&frame).unwrap();
        assert_eq!(ver, VERSION_V3);
        assert_eq!(op, OP_ROUTE);
        assert_eq!(nonce, 0xAABBCCDD);
        assert_eq!(status, STATUS_DENY);
    }

    #[test]
    fn route_v2_roundtrip() {
        let mut buf = [0u8; 128];
        let n = encode_route_v2(0x12345678, b"bundlemgrd", b"execd", &mut buf).unwrap();
        let (nonce, req, tgt) = decode_route_v2(&buf[..n]).unwrap();
        assert_eq!(nonce, 0x12345678);
        assert_eq!(req, b"bundlemgrd");
        assert_eq!(tgt, b"execd");
    }

    #[test]
    fn exec_v2_roundtrip() {
        let mut buf = [0u8; 128];
        let n = encode_exec_v2(0x90ABCDEF, b"selftest-client", 2, &mut buf).unwrap();
        let (nonce, req, img) = decode_exec_v2(&buf[..n]).unwrap();
        assert_eq!(nonce, 0x90ABCDEF);
        assert_eq!(req, b"selftest-client");
        assert_eq!(img, 2);
    }

    #[test]
    fn rsp_v2_roundtrip() {
        let frame = encode_rsp_v2(OP_ROUTE, 0xAABBCCDD, STATUS_DENY);
        let (op, nonce, status) = decode_rsp_v2(&frame).unwrap();
        assert_eq!(op, OP_ROUTE);
        assert_eq!(nonce, 0xAABBCCDD);
        assert_eq!(status, STATUS_DENY);
        // A v3 frame is not a v2 frame.
        assert_eq!(decode_rsp_v2(&encode_rsp_v3(OP_ROUTE, 1, STATUS_ALLOW)), None);
    }

    #[test]
    fn abi_learn_stats_v2_roundtrip() {
        let mut req = [0u8; 32];
        let n = encode_abi_learn_stats_v2(3, 0x0102, &mut req).unwrap();
        assert_eq!(decode_abi_learn_stats_v2(&req[..n]).unwrap(), (3, 0x0102));
        let mut rsp = [0u8; 32];
        let m = encode_abi_learn_stats_rsp_v2(3, STATUS_ALLOW, ABI_MODE_LEARN, 5, 4, 1, &mut rsp)
            .unwrap();
        assert_eq!(
            decode_abi_learn_stats_rsp_v2(&rsp[..m]).unwrap(),
            (3, STATUS_ALLOW, ABI_MODE_LEARN, 5, 4, 1)
        );
    }

    #[test]
    fn abi_eval_v2_roundtrip() {
        let mut req = [0u8; 192];
        let n = encode_abi_eval_v2(
            9,
            0x0102_0304_0506_0708,
            ABI_CLASS_STATEFS_PUT,
            0,
            0,
            0,
            4096,
            2000,
            b"/state/app/selftest/token",
            &mut req,
        )
        .unwrap();
        let (nonce, subject, class, addr_class, port, addr_be, payload, deadline, path) =
            decode_abi_eval_v2(&req[..n]).unwrap();
        assert_eq!(nonce, 9);
        assert_eq!(subject, 0x0102_0304_0506_0708);
        assert_eq!((class, addr_class, port, addr_be, payload, deadline), (1, 0, 0, 0, 4096, 2000));
        assert_eq!(path, b"/state/app/selftest/token");
        let long = [b'a'; MAX_ABI_EVAL_PATH_BYTES + 1];
        assert!(encode_abi_eval_v2(1, 1, 1, 0, 0, 0, 0, 0, &long, &mut [0u8; 256]).is_none());
    }

    #[test]
    fn set_abi_mode_v2_roundtrip() {
        let mut req = [0u8; 32];
        let n =
            encode_set_abi_mode_v2(7, 0x0102_0304_0506_0708, ABI_MODE_LEARN, 3, &mut req).unwrap();
        let (nonce, subject_id, mode, epoch) = decode_set_abi_mode_v2(&req[..n]).unwrap();
        assert_eq!((nonce, subject_id, mode, epoch), (7, 0x0102_0304_0506_0708, ABI_MODE_LEARN, 3));
        assert_eq!(decode_set_abi_mode_v2(&req[..n - 1]), None);
        let mut truncated = req;
        truncated[3] = OP_ABI_PROFILE_GET;
        assert_eq!(decode_set_abi_mode_v2(&truncated[..n]), None);
    }

    #[test]
    fn abi_profile_v2_roundtrip() {
        let mut req = [0u8; 32];
        let n = encode_abi_profile_get_v2(0x0102_0304, 0x1122_3344_5566_7788, &mut req).unwrap();
        let (nonce, subject_id) = decode_abi_profile_get_v2(&req[..n]).unwrap();
        assert_eq!(nonce, 0x0102_0304);
        assert_eq!(subject_id, 0x1122_3344_5566_7788);

        let profile = [1u8, 2, 3, 4];
        let mut rsp = [0u8; 64];
        let m = encode_abi_profile_rsp_v2(0x1122_3344, STATUS_ALLOW, &profile, &mut rsp).unwrap();
        let (rsp_nonce, status, got_profile) = decode_abi_profile_rsp_v2(&rsp[..m]).unwrap();
        assert_eq!(rsp_nonce, 0x1122_3344);
        assert_eq!(status, STATUS_ALLOW);
        assert_eq!(got_profile, &profile);
    }

    #[test]
    fn reject_truncation_and_mutation_matrix() {
        let mut buf = [0u8; 128];
        let n = encode_route_v2(0x12345678, b"bundlemgrd", b"execd", &mut buf).unwrap();
        crate::codec::testing::assert_reject_matrix(&buf[..n], 4, &|f| {
            decode_route_v2(f).is_some()
        });
        let mut buf = [0u8; 32];
        let n = encode_route_v3_id(1, 2, 3, &mut buf).unwrap();
        crate::codec::testing::assert_reject_matrix(&buf[..n], 4, &|f| {
            decode_route_v3_id(f).is_some()
        });
    }
}
