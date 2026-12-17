// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network-time core of time-syncd (RFC-0131): the SNTP client subset (the request,
//! the reply's checks, the sample as a pair of UTC and a monotonic instant with its
//! uncertainty), the schedule (whom to ask when, one deadline, backoff and kiss-of-death), and
//! the `time.server` setting's parser. Pure, no_std, no allocation, no clock of its own: every
//! instant is an input. time-syncd owns the sockets and the sources; timed owns the clock and
//! its bounds (ADR-0110).
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/sntp.rs (goldens, `test_reject_sntp_*`), tests/schedule.rs (generated
//!   event sequences), tests/server.rs (`test_reject_time_server_malformed`)
//! ADR: docs/adr/0110-timed-is-the-clock-time-syncd-is-every-source.md

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod candidates;
pub mod schedule;
pub mod server;
pub mod sntp;
