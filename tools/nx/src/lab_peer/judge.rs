// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer judge` — the real-link proof's verdict (TASK-0331 P1; called by
//! `scripts/board-test.sh` section 3e). It reads the board's trace and the desk's summary and
//! requires that they describe the SAME boot: the lab peer's id in the board's admission,
//! binding and session lines, this run's trace id (and the root derived from the lab peer's id)
//! in the board's trace-context line, the stranger's id in the board's refusal, and 262144
//! verified bytes in each direction. A summary of another run cannot pass. Every check that
//! fails is named; what is printed says "match" or "missing" and carries counts and times only
//! — never an id or an address. A selftest line of the phase that carries one fails the proof.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (a synthetic board trace against a synthetic summary)

use dsoftbus_core::trace_ctx::root_node_of;

use super::summary::{Summary, BULK_BYTES};

/// The selftest's lines of the board's real-link step.
const SELFTEST_BULK: &str = "SELFTEST: quic data transfer ok (bytes=262144 ";
const SELFTEST_MUX: &str = "SELFTEST: mux bulk ok";
const SELFTEST_PING: &str = "SELFTEST: bus ping ok (rtt_us=";
const MSG1_REFUSED: &str = "dsoftbusd: msg1 refused (unadmitted)";

/// `true` if `text` holds a run of 32 lowercase hex digits (a device id).
fn has_id(text: &str) -> bool {
    let mut run = 0;
    for c in text.bytes() {
        run = if matches!(c, b'0'..=b'9' | b'a'..=b'f') { run + 1 } else { 0 };
        if run >= 32 {
            return true;
        }
    }
    false
}

/// `true` if `text` holds a dotted quad (an IPv4 address).
fn has_address(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.')).any(|token| {
        let parts: Vec<&str> = token.trim_matches('.').split('.').collect();
        parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3)
    })
}

/// The number after `key` on the first line that holds `marker` (digits only).
fn number_after(log: &str, marker: &str, key: &str) -> Option<u64> {
    let line = log.lines().find(|l| l.contains(marker))?;
    let rest = &line[line.find(key)? + key.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Judges `log` (the board's trace) against `summary` (the desk's JSON). `Ok`: the one line of
/// the green proof. `Err`: every check that failed.
pub(crate) fn judge(log: &str, summary: &str) -> Result<String, Vec<String>> {
    let sum: Summary = serde_json::from_str(summary)
        .map_err(|_| vec!["the desk's summary does not parse".to_string()])?;
    let mut failed = Vec::new();
    let mut need = |ok: bool, what: &str| {
        if !ok {
            failed.push(what.to_string());
        }
    };
    let has = |needle: &str| log.lines().any(|l| l.contains(needle));
    let (peer, stranger) = (sum.peer_id.as_str(), sum.stranger.id.as_str());
    let ids_ok = peer.len() == 32 && stranger.len() == 32 && peer != stranger;

    // The desk side.
    if sum.verdict != "ok" {
        need(false, &format!("the desk's verdict is not ok ({} rungs missing)", sum.missing.len()));
        for rung in &sum.missing {
            need(false, &format!("desk: {rung}"));
        }
    }
    need(sum.link == "lan", "the desk's node did not run on a LAN interface");
    need(sum.host_to_board == "group", "the board was not reached by the discovery group");
    need(
        sum.served.diag_ok && sum.served.diag_bytes == BULK_BYTES,
        "bulk up: the desk's sink did not count 262144 verified bytes",
    );
    need(
        sum.asked.diag_ok && sum.asked.diag_bytes == BULK_BYTES,
        "bulk down: the board's sink did not confirm 262144 verified bytes",
    );
    need(ids_ok, "the summary carries no well-formed peer and stranger id");

    // The board side: its own rungs.
    need(has(SELFTEST_BULK), "board: 'SELFTEST: quic data transfer ok (bytes=262144' missing");
    need(has(SELFTEST_MUX), "board: 'SELFTEST: mux bulk ok' missing");
    need(has(SELFTEST_PING), "board: 'SELFTEST: bus ping ok' missing");

    // Both sides agree on this boot.
    if ids_ok {
        need(
            has(&format!("dsoftbusd: peer admitted device={peer}")),
            "board: the lab peer's admission — missing",
        );
        need(
            has(&format!("dsoftbusd: identity bound peer={peer}")),
            "board: the lab peer's key binding — missing",
        );
        need(
            has(&format!("dsoftbusd: session up peer={peer} transport=quic")),
            "board: the session with the lab peer — missing",
        );
        let traced = format!(
            "dsoftbusd: trace context propagated root={:08x} trace={}",
            root_node_of(peer),
            sum.asked.trace
        );
        let trace_ok = !sum.asked.trace.is_empty()
            && log.lines().any(|l| {
                l.find(&traced).is_some_and(|at| {
                    !l[at + traced.len()..].starts_with(|c: char| c.is_ascii_digit())
                })
            });
        need(trace_ok, "board: this run's trace id from the lab peer — missing");
        need(
            has(&format!("dsoftbusd: peer refused (acl) device={stranger} stage=announce")),
            "board: the stranger's refusal — missing",
        );
    }
    let msg1 = log.lines().filter(|l| l.contains(MSG1_REFUSED)).count();
    need(msg1 >= 1, "board: 'dsoftbusd: msg1 refused (unadmitted)' missing");

    // The selftest never names a device or an address.
    let leak = log
        .lines()
        .filter(|l| {
            l.contains("SELFTEST: quic ")
                || l.contains("SELFTEST: mux ")
                || l.contains("SELFTEST: bus ")
        })
        .any(|l| has_id(l) || has_address(l));
    need(!leak, "board: a SELFTEST line of the real-link step carries an id or an address");

    if !failed.is_empty() {
        return Err(failed);
    }
    let show = |v: Option<u64>| v.map_or("?".to_string(), |v| v.to_string());
    Ok(format!(
        "bus: real link ok — peer, trace and stranger match; 262144 B each way; msg1_refused={msg1} rtt_us={} kbps_up={} kbps_down={} handshake_ms={} retransmits_down={} sessions={} (times best effort)",
        show(number_after(log, SELFTEST_PING, "rtt_us=")),
        show(number_after(log, SELFTEST_BULK, "kbps=")),
        sum.asked.kbps,
        sum.handshake_ms,
        sum.asked.retransmits,
        sum.established
    ))
}

#[cfg(test)]
mod tests {
    use super::super::summary::{Asked, Plan, Served, Stranger};
    use super::*;

    const PEER: &str = "0123456789abcdef0123456789abcdef";
    const STRANGER: &str = "fedcba9876543210fedcba9876543210";
    const TRACE: &str = "1234605616436508417";

    /// One change that makes a green summary describe something else.
    type Spoil = fn(&mut Summary);

    fn summary() -> Summary {
        let mut s = Summary {
            link: "lan".into(),
            host_to_board: "group".into(),
            peer_id: PEER.into(),
            board_announces_heard: 3,
            established: 1,
            dialed: true,
            handshake_ms: 9,
            served: Served { diag_bytes: BULK_BYTES, diag_ok: true, refused_streams: 0 },
            asked: Asked {
                diag_bytes: BULK_BYTES,
                diag_ok: true,
                kbps: 40_000,
                resolve_status: Some(0),
                trace: TRACE.into(),
                right_refused: Some("acl".into()),
                ..Asked::default()
            },
            stranger: Stranger {
                id: STRANGER.into(),
                announces_sent: 2,
                msg1_sent: 1,
                answers: 0,
                ran: true,
            },
            ..Summary::default()
        };
        s.judge(&Plan::LADDER);
        s
    }

    /// A board trace as the device prints it (synthetic ids, a timestamp prefix on some lines).
    fn board_log() -> String {
        format!(
            "dsoftbusd: ready\n\
             [  12.3] dsoftbusd: peer admitted device={PEER}\n\
             dsoftbusd: identity bound peer={PEER}\n\
             dsoftbusd: session up peer={PEER} transport=quic\n\
             dsoftbusd: trace context propagated root={:08x} trace={TRACE}\n\
             SELFTEST: quic transfer stats (retransmits=0 lost=0 pto=0 send_full=2)\n\
             SELFTEST: quic data transfer ok (bytes=262144 kbps=38000)\n\
             SELFTEST: mux bulk ok\n\
             SELFTEST: bus ping ok (rtt_us=412)\n\
             dsoftbusd: peer refused (acl) device={STRANGER} stage=announce\n\
             dsoftbusd: msg1 refused (unadmitted)\n",
            root_node_of(PEER)
        )
    }

    #[test]
    fn a_matching_boot_is_green_and_prints_no_id() {
        let line = judge(&board_log(), &summary().json()).expect("green");
        assert!(line.starts_with("bus: real link ok"));
        assert!(line.contains("rtt_us=412") && line.contains("kbps_up=38000"));
        assert!(line.contains("kbps_down=40000") && line.contains("msg1_refused=1"));
        assert!(!has_id(&line) && !has_address(&line) && !line.contains(TRACE));
    }

    #[test]
    fn test_reject_a_summary_of_another_boot() {
        let log = board_log();
        // Another run's trace id, another lab key, another stranger: each alone is red.
        let spoil: [(Spoil, &str); 4] = [
            (|s| s.asked.trace = "1234605616436508418".into(), "trace id"),
            (|s| s.asked.trace = "123460561643650841".into(), "trace id"),
            (|s| s.peer_id = "00000000000000000000000000000000".into(), "admission"),
            (|s| s.stranger.id = "11111111111111111111111111111111".into(), "stranger's refusal"),
        ];
        for (change, what) in spoil {
            let mut s = summary();
            change(&mut s);
            let failed = judge(&log, &s.json()).expect_err(what);
            assert!(failed.iter().any(|f| f.contains(what)), "{what}: {failed:?}");
            assert!(failed.iter().all(|f| !has_id(f) && !f.contains(TRACE)), "{failed:?}");
        }
        assert!(judge(&log, "{}").is_err() && judge(&log, "not json").is_err());
    }

    #[test]
    fn test_reject_a_board_trace_without_its_rungs() {
        let sum = summary().json();
        for (gone, what) in [
            ("SELFTEST: quic data transfer ok", "quic data transfer"),
            ("SELFTEST: mux bulk ok", "mux bulk"),
            ("SELFTEST: bus ping ok", "bus ping"),
            ("dsoftbusd: session up", "session with the lab peer"),
            ("dsoftbusd: identity bound", "key binding"),
            ("dsoftbusd: msg1 refused", "msg1 refused"),
            ("dsoftbusd: peer refused", "stranger's refusal"),
            ("dsoftbusd: trace context", "trace id"),
        ] {
            let log: String = board_log()
                .lines()
                .filter(|l| !l.contains(gone))
                .map(|l| format!("{l}\n"))
                .collect();
            let failed = judge(&log, &sum).expect_err(what);
            assert!(failed.iter().any(|f| f.contains(what)), "{what}: {failed:?}");
        }
        // A shorter transfer is not the rung.
        let short = board_log().replace("bytes=262144", "bytes=26214");
        assert!(judge(&short, &sum).is_err());
    }

    #[test]
    fn test_reject_a_desk_side_that_is_not_the_real_link() {
        let log = board_log();
        let spoil: [(Spoil, &str); 5] = [
            (|s| s.link = "loopback".into(), "LAN interface"),
            (|s| s.host_to_board = "unicast".into(), "discovery group"),
            (|s| s.served.diag_bytes = 1, "bulk up"),
            (|s| s.asked.diag_ok = false, "bulk down"),
            (
                |s| {
                    s.verdict = "fail".into();
                    s.missing = vec!["R8 refused right: no RST with reason acl".into()];
                },
                "R8 refused right",
            ),
        ];
        for (change, what) in spoil {
            let mut s = summary();
            change(&mut s);
            let failed = judge(&log, &s.json()).expect_err(what);
            assert!(failed.iter().any(|f| f.contains(what)), "{what}: {failed:?}");
        }
    }

    #[test]
    fn test_reject_a_selftest_line_that_names_a_device_or_an_address() {
        let sum = summary().json();
        for line in [
            format!("SELFTEST: bus ping ok (rtt_us=412 peer={PEER})"),
            "SELFTEST: quic data transfer ok (bytes=262144 kbps=1 to=192.168.7.20)".to_string(),
        ] {
            let log = format!("{}{line}\n", board_log());
            let failed = judge(&log, &sum).expect_err("a leak");
            assert!(failed.iter().any(|f| f.contains("carries an id or an address")), "{failed:?}");
        }
        assert!(has_address("at 10.0.0.1:34567") && !has_address("v1.2.3 took 4.5 ms"));
        assert!(has_id(PEER) && !has_id(&PEER[..31]));
    }
}
