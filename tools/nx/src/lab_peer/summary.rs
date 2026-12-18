// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — the desk side's evidence (TASK-0331 P1). What the node saw and did
//! on the real link, written as JSON for the board judge (`scripts/board-test.sh` section 3e),
//! which matches it against the board's own lines: the lab peer's id, the per-run trace id, the
//! stranger's id and both byte counts must agree, so a summary of another boot cannot pass. The
//! ids live only in this file (under the git-ignored `build/`); what the tool prints carries
//! counts only. The verdict names every rung that is missing — it is never a bare `fail`.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (the verdict), `tests.rs` (filled by two real nodes)

use serde::{Deserialize, Serialize};

/// The bulk transfer of the ladder, each way (RFC-0128 Proof: 256 KiB).
pub(crate) const BULK_BYTES: u32 = 262_144;

/// What this node served to the other end.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Served {
    /// The bytes the diag sink counted on the last finished stream.
    pub(crate) diag_bytes: u32,
    /// Every byte matched the pattern and the count was the announced one.
    pub(crate) diag_ok: bool,
    /// Streams refused because this node serves no such service.
    pub(crate) refused_streams: u32,
}

/// What this node asked of the other end.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asked {
    pub(crate) diag_bytes: u32,
    pub(crate) diag_ok: bool,
    pub(crate) kbps: u64,
    pub(crate) retransmits: u64,
    /// samgrd's status byte for the resolve (0 = the name resolves).
    pub(crate) resolve_status: Option<u8>,
    /// The trace id sent as a forced context on the resolve (decimal, as the device prints it).
    pub(crate) trace: String,
    /// The reason of the RST that answered the stream this node has no right to.
    pub(crate) right_refused: Option<String>,
    /// The reason of an RST that answered one of the calls above (a call that was not served).
    pub(crate) call_refused: Option<String>,
}

/// The stranger's attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stranger {
    pub(crate) id: String,
    pub(crate) announces_sent: u32,
    pub(crate) msg1_sent: u32,
    /// Datagrams that came back to the stranger's socket.
    pub(crate) answers: u32,
    pub(crate) ran: bool,
}

/// One run's evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Summary {
    pub(crate) verdict: String,
    /// The rungs that did not happen (empty when `verdict` is `ok`).
    pub(crate) missing: Vec<String>,
    /// `lan`, or `loopback` (two nodes of one process — never a two-device proof).
    pub(crate) link: String,
    /// How the other end learned of this node: `group` when announces went to the group only
    /// and a session came up (it accepts a session only from an announced endpoint).
    pub(crate) host_to_board: String,
    pub(crate) peer_id: String,
    pub(crate) board_announces_heard: u32,
    /// Announces of ids other than the pin.
    pub(crate) refused_unpinned: u32,
    /// MSG1s refused because no admitted peer's endpoint sent them.
    pub(crate) msg1_refused: u32,
    pub(crate) established: u32,
    pub(crate) dialed: bool,
    pub(crate) handshake_ms: u64,
    pub(crate) served: Served,
    pub(crate) asked: Asked,
    pub(crate) stranger: Stranger,
}

/// What a run is expected to do (the full ladder on the real link; the host tests ask less of
/// the node that stands in for the device).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// R6: send this many bytes to the other end's sink.
    pub(crate) ask_diag: Option<u32>,
    /// R7: resolve a name with a forced trace context.
    pub(crate) ask_resolve: bool,
    /// R8: open a stream the row grants no right to.
    pub(crate) ask_refused: bool,
    /// R4: the other end sends the bulk to this node's sink.
    pub(crate) expect_served: bool,
    /// R9: the stranger runs last.
    pub(crate) stranger: bool,
    /// Keep serving until the window closes (the host tests' stand-in for a device).
    pub(crate) stay: bool,
}

impl Plan {
    /// The nine rungs' desk side.
    pub(crate) const LADDER: Self = Self {
        ask_diag: Some(BULK_BYTES),
        ask_resolve: true,
        ask_refused: true,
        expect_served: true,
        stranger: true,
        stay: false,
    };
}

impl Summary {
    /// Sets `verdict` and `missing` from what the run recorded against `plan`.
    pub(crate) fn judge(&mut self, plan: &Plan) {
        let mut missing = Vec::new();
        let mut need = |ok: bool, rung: &str| {
            if !ok {
                missing.push(rung.to_string());
            }
        };
        need(self.board_announces_heard >= 1, "R1 discovery: no announce of the pinned id heard");
        need(self.established >= 1, "R3 session: not established");
        if plan.expect_served {
            need(
                self.served.diag_ok && self.served.diag_bytes == BULK_BYTES,
                "R4 bulk up: the sink was not served the full pattern",
            );
        }
        if let Some(total) = plan.ask_diag {
            need(
                self.asked.diag_ok && self.asked.diag_bytes == total,
                "R6 bulk down: the other end's sink did not confirm the pattern",
            );
        }
        if plan.ask_resolve {
            need(self.asked.resolve_status == Some(0), "R7 resolve: no status 0 answer");
        }
        if plan.ask_refused {
            need(
                self.asked.right_refused.as_deref() == Some("acl"),
                "R8 refused right: no RST with reason acl",
            );
        }
        if plan.stranger {
            let s = &self.stranger;
            need(s.ran && s.announces_sent >= 1 && s.msg1_sent == 1, "R9 stranger: did not run");
            need(s.answers == 0, "R9 stranger: it was answered");
        }
        self.verdict = if missing.is_empty() { "ok" } else { "fail" }.to_string();
        self.missing = missing;
    }

    /// The file's bytes.
    pub(crate) fn json(&self) -> String {
        serde_json::to_string_pretty(self).map(|s| s + "\n").unwrap_or_default()
    }

    /// The run in one line: counts only, never an id or an address.
    pub(crate) fn line(&self) -> String {
        format!(
            "lab peer: done verdict={} link={} heard={} established={} handshake_ms={} served_bytes={} asked_bytes={} kbps={} retransmits={} refused_unpinned={} stranger_answers={} missing={}",
            self.verdict,
            self.link,
            self.board_announces_heard,
            self.established,
            self.handshake_ms,
            self.served.diag_bytes,
            self.asked.diag_bytes,
            self.asked.kbps,
            self.asked.retransmits,
            self.refused_unpinned,
            self.stranger.answers,
            self.missing.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn green() -> Summary {
        Summary {
            board_announces_heard: 2,
            established: 1,
            served: Served { diag_bytes: BULK_BYTES, diag_ok: true, refused_streams: 0 },
            asked: Asked {
                diag_bytes: BULK_BYTES,
                diag_ok: true,
                resolve_status: Some(0),
                right_refused: Some("acl".into()),
                ..Asked::default()
            },
            stranger: Stranger {
                announces_sent: 2,
                msg1_sent: 1,
                ran: true,
                ..Stranger::default()
            },
            ..Summary::default()
        }
    }

    #[test]
    fn the_full_ladder_is_ok_only_with_every_rung() {
        let mut s = green();
        s.judge(&Plan::LADDER);
        assert_eq!((s.verdict.as_str(), s.missing.len()), ("ok", 0));
    }

    #[test]
    fn test_reject_a_run_with_a_missing_rung_names_it() {
        type Spoil = fn(&mut Summary);
        let cases: [(Spoil, &str); 7] = [
            (|s| s.board_announces_heard = 0, "R1"),
            (|s| s.established = 0, "R3"),
            (|s| s.served.diag_bytes -= 1, "R4"),
            (|s| s.asked.diag_ok = false, "R6"),
            (|s| s.asked.resolve_status = Some(1), "R7"),
            (|s| s.asked.right_refused = Some("unknown_service".into()), "R8"),
            (|s| s.stranger.answers = 1, "R9"),
        ];
        for (spoil, rung) in cases {
            let mut s = green();
            spoil(&mut s);
            s.judge(&Plan::LADDER);
            assert_eq!(s.verdict, "fail", "{rung}");
            assert!(s.missing.iter().any(|m| m.starts_with(rung)), "{rung}: {:?}", s.missing);
        }
    }

    #[test]
    fn the_printed_line_carries_no_id() {
        let mut s = green();
        s.peer_id = "0123456789abcdef0123456789abcdef".into();
        s.stranger.id = "fedcba9876543210fedcba9876543210".into();
        s.asked.trace = "1234567890123456789".into();
        s.judge(&Plan::LADDER);
        let line = s.line();
        assert!(!line.contains(&s.peer_id) && !line.contains(&s.stranger.id));
        assert!(!line.contains(&s.asked.trace));
        assert!(s.json().contains(&s.peer_id));
    }
}
