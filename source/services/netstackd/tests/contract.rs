// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd's host contract tests (socket contract v2, RFC-0105 §1–§2): the real
//! `Stack` over the real engine, driven through its control plane and its drained hook; only
//! the kernel (capabilities, policyd, the UART) is the recorder in `contract/common.rs`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `contract/sessions.rs` (identity, sessions, bounds), `contract/policy.rs` (the
//!   seam), `contract/attach.rs` (the driver's three frames, the address), `contract/sockets.rs`
//!   (the data path over `lo`), `contract/multicast.rs` (`UDP_JOIN`: admission, refcount, bound),
//!   `contract/resolve.rs` (`RESOLVE`: bounds, authority, the table, the event),
//!   `contract/link.rs` (the configuration role: flaps, expiry, NAK, the driver's restart),
//!   `contract/radio.rs` (the radio driver's desk: custody, `RADIO`, the `net.survey` gate),
//!   `contract/status.rs` (the session's kind at `OPEN`, the status session's rejects and ring),
//!   `contract/undelivered.rs` (an answer that cannot be handed over is answered all the same),
//!   `contract/budget.rs` (a session's sockets inside their budget, the grant, the `SIZES` word)

#[path = "contract/attach.rs"]
mod attach;
#[path = "contract/budget.rs"]
mod budget;
#[path = "contract/common.rs"]
mod common;
#[path = "contract/level.rs"]
mod level;
#[path = "contract/link.rs"]
mod link;
#[path = "contract/multicast.rs"]
mod multicast;
#[path = "contract/policy.rs"]
mod policy;
#[path = "contract/radio.rs"]
mod radio;
#[path = "contract/resolve.rs"]
mod resolve;
#[path = "contract/sessions.rs"]
mod sessions;
#[path = "contract/sockets.rs"]
mod sockets;
#[path = "contract/status.rs"]
mod status;
#[path = "contract/two_ifaces.rs"]
mod two_ifaces;
#[path = "contract/undelivered.rs"]
mod undelivered;
