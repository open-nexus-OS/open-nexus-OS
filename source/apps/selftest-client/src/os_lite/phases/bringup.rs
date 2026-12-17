// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 1 of 12 — bringup (keystored, qos, timed-coalesce, wait deadline, rng,
//!   device-key, statefs CRUD/persist, reply slot announce, dsoftbus
//!   readiness gate, samgrd v1 register/lookup/unknown/malformed).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — first slice.
//!
//! Extracted in Cut P2-02 of TASK-0023B. Marker order and marker strings are
//! byte-identical to the pre-cut body. `keystored` is resolved here, used by
//! `keystored_cap_move_probe`, then dropped at end-of-phase. The policy slice
//! (later P2-07) re-resolves `keystored` for `keystored_sign_denied`;
//! `resolve_keystored_client` emits no markers, so the marker ladder is
//! unchanged.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use nexus_abi::MsgHeader;
use nexus_ipc::{Client, Wait as IpcWait};

use crate::markers::{emit_byte, emit_bytes, emit_hex_u64, emit_line};
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::ipc::routing::{route_slots_from_responder, route_with_retry};
use crate::os_lite::{
    clipboard, ime_ranking, imed, imed_osk, probes, services, settings_watch, timed, walltime,
};

pub(crate) fn run(ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    // TASK-0050 PR-3..5: reset/target cycle — reset lane ONLY (raw fw_cfg
    // trigger). FIRST in bringup: phases 0/1 end in a reboot before any
    // full-graph probe runs (a recovery boot has timed/imed suspended and
    // must never walk into their probes), phase 2 falls through to the
    // normal ladder.
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::Reset)
    {
        if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
            crate::os_lite::probes::reset::reset_proof(&statefsd);
        }
    }
    // TASK-0179 crown lane: the two-boot OTA flip. Boot 1 stages the real
    // container + switches and ENDS IN A REBOOT; boot 2 proves the loader
    // chose the new slot and drives the commit. Same placement rationale
    // as the reset lane (before any full-graph probe).
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::OtaFlip)
    {
        if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
            crate::os_lite::probes::otaflip::ota_flip_proof(&statefsd);
        }
    }
    // TASK-0321 P3 bundle-set lane: os-B + the system volume + metricsd@1.0.1
    // staged as ONE set; boot 2 must run metricsd FROM the flipped volume.
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::OtaBundle)
    {
        if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
            crate::os_lite::probes::otaflip::ota_bundle_proof(&statefsd);
        }
    }
    // TASK-0035 P3 bundle-delta lane: the set's changed bundle is a kind-4
    // delta reconstructed from the ACTIVE volume's window.
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::OtaBundleDelta)
    {
        if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
            crate::os_lite::probes::otaflip::ota_bundle_delta_proof(&statefsd);
        }
    }
    // TASK-0289-B backstop lane: the four-boot tries-exhaustion proof.
    // Boot 1 stages + switches and ENDS IN A REBOOT; the bricked trial
    // boots never reach this code (init parks); the final boot verifies
    // the loader flipped back and bootctld observed the rollback.
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::OtaFallback)
    {
        if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
            crate::os_lite::probes::otafallback::ota_fallback_proof(&statefsd);
        }
    }

    // TASK-0053: .nxra break-glass chain (require → accept → replay deny),
    // every proof boot — state-neutral by construction (unstaged switch).
    if let Ok(statefsd) = crate::os_lite::ipc::routing::route_with_retry("statefsd") {
        crate::os_lite::probes::nxra::nxra_proof(&statefsd);
    }
    // TASK-0035 P1 resume lane: stage the bundle set; the harness power-cuts
    // boot 1 mid-stage, boot 2 stages again and must RESUME (the journal).
    // AFTER the nxra chain: that probe is state-neutral only while nothing
    // is staged (a staged slot turns its token switch into a real switch).
    if crate::os_lite::boot_cfg::runtime_profile_with_retry()
        == Some(crate::runtime_mode::RuntimeProfile::OtaBundleResume)
    {
        crate::os_lite::probes::otaflip::ota_bundle_resume_proof();
    }

    // keystored v1 (routing + put/get/del + negative cases)
    let keystored = match services::keystored::resolve_keystored_client() {
        Ok(client) => client,
        Err(_) => return Err(()),
    };
    emit_line(crate::markers::M_SELFTEST_IPC_ROUTING_KEYSTORED_OK);
    emit_line(crate::markers::M_SELFTEST_KEYSTORED_V1_OK);
    if probes::ipc_kernel::qos_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_QOS_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_QOS_FAIL);
    }
    if timed::timed_coalesce_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_TIMED_COALESCE_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_TIMED_COALESCE_FAIL);
    }
    // TASK-0363 P7: a waitset's and a fence's deadline end their wait in time.
    let (ok, (ws_ns, fence_ns)) = match timed::wait_deadline_probe() {
        Ok(took) => (true, took),
        Err(took) => (false, took),
    };
    emit_bytes(b"selftest: wait deadline (waitset_us=");
    crate::markers::emit_u64(ws_ns / 1_000);
    emit_bytes(b" fence_us=");
    crate::markers::emit_u64(fence_ns / 1_000);
    emit_bytes(b")\n");
    emit_line(if ok {
        crate::markers::M_SELFTEST_WAIT_DEADLINE_OK
    } else {
        crate::markers::M_SELFTEST_WAIT_DEADLINE_FAIL
    });
    // RFC-0075 identity gate: a foreign OP_KEY must be DENIED by imed.
    if imed::imed_reject_foreign_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IMED_REJECT_FOREIGN_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IMED_REJECT_FOREIGN_FAIL);
    }
    // RFC-0075 Phase 2: the DEDICATED osk endpoint accepts an authorized
    // osk-sourced key and denies a mis-tagged one (capability = authority).
    if imed_osk::imed_osk_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IME_V2_OSK_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IME_V2_OSK_FAIL);
    }
    // RFC-0075 Phase 3: the REAL jp engine + the candidate machinery
    // through the service path (fixture text; delivery stays focus-gated).
    if imed_osk::imed_cjk_jp_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IME_V2_CJK_JP_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IME_V2_CJK_JP_FAIL);
    }
    if imed_osk::imed_candidates_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IME_V2_CANDIDATES_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IME_V2_CANDIDATES_FAIL);
    }
    // TASK-0067B: the keyboard's clipboard card is one OP_INSERT on the osk endpoint.
    if imed_osk::imed_insert_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IME_INSERT_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IME_INSERT_FAIL);
    }
    // TASK-0067 (RFC-0094): the clipboard gate's deny side + the history's prefill.
    if clipboard::clipboard_gate_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_CLIPBOARD_GATE_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CLIPBOARD_GATE_FAIL);
    }
    // RFC-0075 Phase 4: the deterministic ranker runs in the OS runtime — one
    // commit lifts a table-last candidate, and that order survives an NDJSON
    // export→import (the statefs reload shape). Pure crate proof, no IPC.
    if ime_ranking::ime_ranking_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_IME_RANKING_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_IME_RANKING_FAIL);
    }
    // RFC-0131: on QEMU, time-syncd asks the lane's server (`nx lab sntp`) first — set before
    // the lease, so the server leads the candidates when the network comes up. Never on the
    // board: its time comes from the lease's server or the default.
    if !ctx.board && walltime::point_at_lab_server().is_err() {
        emit_line(crate::markers::M_SELFTEST_WALLTIME_NET_FAIL);
    }
    // RFC-0076 wall clock: RTC-anchored UTC, plausible and monotonic-consistent (awaited:
    // time-syncd reads the RTC after this harness started).
    match walltime::walltime_probe() {
        Ok(walltime::RtcVerdict::Anchored) => emit_line(crate::markers::M_SELFTEST_WALLTIME_RTC_OK),
        Ok(walltime::RtcVerdict::Unset) => emit_line(crate::markers::M_SELFTEST_WALLTIME_RTC_UNSET),
        Err(()) => emit_line(crate::markers::M_SELFTEST_WALLTIME_RTC_FAIL),
    }
    // RFC-0131: only a holder of `time.set` may set the clock; the harness holds none.
    if walltime::set_denied_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_TIME_SET_DENIED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_TIME_SET_DENIED_FAIL);
    }
    // RFC-0078 amendment 2026-12-17: only a holder of `net.configure` may switch the network.
    if settings_watch::net_config_denied_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_NET_CONFIG_DENIED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_NET_CONFIG_DENIED_FAIL);
    }
    // RFC-0076: tz-lite civil conversion (fixed epoch, two zones).
    if settings_watch::clock_tz_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_CLOCK_TZ_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CLOCK_TZ_FAIL);
    }
    // RFC-0078 watch spine: a keymap flip must arrive as a pushed OP_EVENT.
    if settings_watch::settings_watch_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_SETTINGS_WATCH_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_SETTINGS_WATCH_FAIL);
    }
    // RFC-0077 i18n switch: a ui.locale flip must arrive as a pushed OP_EVENT.
    if settings_watch::i18n_switch_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_I18N_SWITCH_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_I18N_SWITCH_FAIL);
    }
    // RNG and device identity key selftests (run early to keep QEMU marker deadlines short).
    probes::rng::rng_entropy_selftest();
    // RFC-0106: the SoC glue owner answers NotNeeded on a tree without providers.
    probes::soc::soc_glue_selftest();
    // TASK-0245B P3: on the board, the display set up through socd (domain 7, hmclk's rate).
    probes::soc::soc_glue_display_selftest();
    probes::rng::rng_entropy_oversized_selftest();
    let device_pubkey = probes::device_key::device_key_selftest();
    // statefs (basic put/get/list + unauthorized access)
    if let Ok(statefsd) = route_with_retry("statefsd") {
        if services::statefs::statefs_put_get_list(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_PUT_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_PUT_FAIL);
        }
        if services::statefs::statefs_unauthorized_access(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_UNAUTHORIZED_ACCESS_REJECTED);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_UNAUTHORIZED_ACCESS_REJECTED_FAIL);
        }
        if services::statefs::statefs_persist(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_PERSIST_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_PERSIST_FAIL);
        }
        // RFC-0072 amendment (TASK-0043): the /state byte quota at statefsd's put seam.
        match services::statefs::statefs_quota_probe(&statefsd) {
            Ok(()) => emit_line(crate::markers::M_SELFTEST_QUOTA_DENY_OK),
            Err(status) => {
                emit_bytes(crate::markers::M_SELFTEST_QUOTA_DENY_FAIL_STATUS_0X.as_bytes());
                emit_hex_u64(status as u64);
                emit_line(")");
            }
        }
        // TASK-0025 write hardening: derive the envelope MAC key through
        // keystored's sign oracle, then prove verify-on-put (accept),
        // tamper denial (status 9) and rollback denial (status 10).
        // Base seq: boot time, lifted above the stored envelope's seq —
        // nsec restarts per boot, but under NEXUS_KEEP_BLK=1 the journal
        // (and statefsd's replay-fed anti-rollback tracker) survives, so a
        // purely time-based seq would trip rollback denial on boot 2.
        if let Some(env_key) = services::statefs_hardening::derive_envelope_key() {
            let base_seq = services::statefs_hardening::next_base_seq(
                &statefsd,
                nexus_abi::nsec().unwrap_or(0).max(1),
            );
            if services::statefs_hardening::statefs_auth_put(&statefsd, &env_key, base_seq).is_ok()
            {
                emit_line(crate::markers::M_SELFTEST_STATEFS_AUTH_PUT_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_STATEFS_AUTH_PUT_FAIL);
            }
            if services::statefs_hardening::statefs_tamper_deny(&statefsd, &env_key, base_seq)
                .is_ok()
            {
                emit_line(crate::markers::M_SELFTEST_STATEFS_TAMPER_DENY_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_STATEFS_TAMPER_DENY_FAIL);
            }
            if services::statefs_hardening::statefs_rollback_deny(&statefsd, &env_key, base_seq)
                .is_ok()
            {
                emit_line(crate::markers::M_SELFTEST_STATEFS_ROLLBACK_DENY_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_STATEFS_ROLLBACK_DENY_FAIL);
            }
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_AUTH_PUT_FAIL);
            emit_line(crate::markers::M_SELFTEST_STATEFS_TAMPER_DENY_FAIL);
            emit_line(crate::markers::M_SELFTEST_STATEFS_ROLLBACK_DENY_FAIL);
        }
        // TASK-0026 journal v2: crash-atomic 2PC over the txn wire ops,
        // bounded compaction under real churn (cycle-ran proof is the
        // harness-gated `statefsd: compaction done` marker), then the
        // keep-blk cold-boot sentinel (ok only ever on a second boot
        // against a preserved image).
        if services::statefs_v2::statefs_txn_crash_atomic(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_V2_CRASH_ATOMIC_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_V2_CRASH_ATOMIC_FAIL);
        }
        if services::statefs_v2::statefs_compact_churn(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_V2_COMPACT_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_V2_COMPACT_FAIL);
        }
        match services::statefs_v2::statefs_cold_boot(&statefsd) {
            Ok(services::statefs_v2::ColdBoot::Present) => {
                emit_line(crate::markers::M_SELFTEST_STATEFS_COLD_BOOT_PERSIST_OK);
            }
            Ok(services::statefs_v2::ColdBoot::Seeded) => {
                emit_line(crate::markers::M_SELFTEST_STATEFS_COLD_BOOT_SEEDED);
            }
            Err(()) => {
                emit_line(crate::markers::M_SELFTEST_STATEFS_COLD_BOOT_PERSIST_FAIL);
            }
        }
        // TASK-0027 record encryption: enable over the wire (salt from
        // rngd, admin meta put) + plaintext roundtrip through an enrolled
        // prefix incl. the AEAD-verified replay via Sync+Reopen.
        if services::statefs_enc::statefs_enc_roundtrip(&statefsd).is_ok() {
            emit_line(crate::markers::M_SELFTEST_STATEFS_ENC_ROUNDTRIP_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_STATEFS_ENC_ROUNDTRIP_FAIL);
        }
    } else {
        emit_line(crate::markers::M_SELFTEST_STATEFS_PUT_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_UNAUTHORIZED_ACCESS_REJECTED_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_PERSIST_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_AUTH_PUT_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_TAMPER_DENY_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_ROLLBACK_DENY_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_V2_CRASH_ATOMIC_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_V2_COMPACT_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_COLD_BOOT_PERSIST_FAIL);
        emit_line(crate::markers::M_SELFTEST_STATEFS_ENC_ROUNDTRIP_FAIL);
    }
    if let Some(pubkey) = device_pubkey {
        if probes::device_key::device_key_reload_and_check(&pubkey).is_ok() {
            emit_line(crate::markers::M_SELFTEST_DEVICE_KEY_PERSIST_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_DEVICE_KEY_PERSIST_FAIL);
        }
    } else {
        emit_line(crate::markers::M_SELFTEST_DEVICE_KEY_PERSIST_FAIL);
    }
    // @reply slots are deterministically distributed by init-lite to selftest-client.
    // The slot constants live in `context::PhaseCtx::bootstrap()`.
    let reply_ok = true;
    emit_bytes(crate::markers::M_SELFTEST_REPLY_SLOTS.as_bytes());
    emit_hex_u64(ctx.reply_send_slot as u64);
    emit_byte(b' ');
    emit_hex_u64(ctx.reply_recv_slot as u64);
    emit_byte(b'\n');

    // Loopback sanity: prove the @reply send/recv slots refer to the same live endpoint.
    // This is safe (self-addressed) and helps debug CAP_MOVE reply delivery.
    if reply_ok {
        let ping = [b'R', b'P', 1, 0];
        let hdr = MsgHeader::new(0, 0, 0, 0, ping.len() as u32);
        // Best-effort send; ignore failures (still proceed with tests).
        let _ = nexus_abi::ipc_send_v1(
            ctx.reply_send_slot,
            &hdr,
            &ping,
            nexus_abi::IPC_SYS_NONBLOCK,
            0,
        );
        // The echo is queued before the send returns (self-loopback): ONE waited receive
        // proves the pair (no clock, TASK-0324 P7-d).
        let mut rb = [0u8; 8];
        let ok = matches!(
            nexus_ipc::exchange::recv_reply(ctx.reply_recv_slot, &mut rb),
            Ok(n) if n == ping.len() && rb[..n] == ping
        );
        if ok {
            emit_line(crate::markers::M_SELFTEST_REPLY_LOOPBACK_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_REPLY_LOOPBACK_FAIL);
        }
    } else {
        emit_line(crate::markers::M_SELFTEST_REPLY_LOOPBACK_FAIL);
    }

    if reply_ok {
        if services::keystored::keystored_cap_move_probe(ctx.reply_send_slot, ctx.reply_recv_slot)
            .is_ok()
        {
            emit_line(crate::markers::M_SELFTEST_KEYSTORED_CAPMOVE_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_KEYSTORED_CAPMOVE_FAIL);
        }
    } else {
        emit_line(crate::markers::M_SELFTEST_KEYSTORED_CAPMOVE_FAIL);
    }

    // TASK-0324 P7-b: the dsoftbusd "readiness gate" that stood here (a 5 s logd-query poll,
    // then a 5 s parked route ask) is DELETED — dsoftbusd never announces ready (network
    // family HOLD), so a clock-free parked ask would wait forever and the poll never saw
    // anything. Readiness is a stage-fence fact, not a harness wait.

    // samgrd v1 lookup (routing + ok/unknown/malformed)
    let samgrd = match route_with_retry("samgrd") {
        Ok(client) => client,
        Err(_) => return Err(()),
    };
    let (sam_send_slot, sam_recv_slot) = samgrd.slots();
    emit_bytes(crate::markers::M_SELFTEST_SAMGRD_SLOTS.as_bytes());
    emit_hex_u64(sam_send_slot as u64);
    emit_byte(b' ');
    emit_hex_u64(sam_recv_slot as u64);
    emit_byte(b'\n');
    let samgrd = samgrd;
    emit_line(crate::markers::M_SELFTEST_IPC_ROUTING_SAMGRD_OK);
    // Reply inbox for CAP_MOVE samgrd RPC.
    let (route_send, route_recv) = match route_slots_from_responder("vfsd") {
        Ok((send, recv)) if send != 0 && recv != 0 => {
            emit_bytes(crate::markers::M_SELFTEST_ROUTING_VFSD_ST_0X.as_bytes());
            emit_hex_u64(nexus_abi::routing::STATUS_OK as u64);
            emit_bytes(b" send=0x");
            emit_hex_u64(send as u64);
            emit_bytes(b" recv=0x");
            emit_hex_u64(recv as u64);
            emit_byte(b'\n');
            (send, recv)
        }
        _ => {
            // Fallback to the declared route (TASK-0324 P4f-5).
            emit_line(crate::markers::M_SELFTEST_ROUTING_VFSD_FALLBACK_SLOTS);
            let vfsd = nexus_service_topology::slots::selftest_client::VFSD;
            (vfsd.send, vfsd.recv)
        }
    };
    match services::samgrd::samgrd_v1_register(&samgrd, "vfsd", route_send, route_recv) {
        Ok(0) => emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_REGISTER_OK),
        Ok(st) => {
            emit_bytes(crate::markers::M_SELFTEST_SAMGRD_V1_REGISTER_FAIL_ST_0X.as_bytes());
            emit_hex_u64(st as u64);
            emit_byte(b'\n');
        }
        Err(_) => emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_REGISTER_FAIL_ERR),
    }
    match services::samgrd::samgrd_v1_lookup(&samgrd, "vfsd") {
        Ok((st, got_send, got_recv)) => {
            if st == 0 && got_send == route_send && got_recv == route_recv {
                emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_LOOKUP_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_LOOKUP_FAIL);
            }
        }
        Err(_) => emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_LOOKUP_FAIL),
    }
    match services::samgrd::samgrd_v1_lookup(&samgrd, "does.not.exist") {
        Ok((st, _send, _recv)) => {
            if st == 1 {
                emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_UNKNOWN_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_UNKNOWN_FAIL);
            }
        }
        Err(_) => emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_UNKNOWN_FAIL),
    }
    // Malformed request (wrong magic) should not return OK.
    samgrd.send(b"bad", IpcWait::Blocking).map_err(|_| ())?;
    let rsp = samgrd.recv(IpcWait::Blocking).map_err(|_| ())?;
    if rsp.len() == 13 && rsp[0] == b'S' && rsp[1] == b'M' && rsp[2] == 1 && rsp[4] != 0 {
        emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_MALFORMED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_SAMGRD_V1_MALFORMED_FAIL);
    }

    // `keystored` is intentionally dropped at end-of-phase; the policy slice
    // (later P2-07) re-resolves it via `services::keystored::resolve_keystored_client()`.
    // `route_with_retry`/`resolve_keystored_client` are silent (no markers), so
    // re-resolution preserves the marker ladder byte-identically.
    let _ = keystored;
    Ok(())
}
