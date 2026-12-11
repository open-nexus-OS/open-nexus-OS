// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: DSoftBus selftest seam (os_lite, RFC-0128, TASK-0331 P0 S9): the client of
//! dsoftbusd's local API (`bus`), the bounded re-ask (`pace`), node A's remote file and
//! observability reads (`remote_fs`, `obs`) and node B's intruder burst (`intruder`). The os2vm
//! phase (`phases::remote`) drives them; the single-VM profiles have no bus peer and use none.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`, both nodes)
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md, docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

pub(crate) mod bus;
pub(crate) mod intruder;
pub(crate) mod obs;
pub(crate) mod pace;
pub(crate) mod remote_fs;
