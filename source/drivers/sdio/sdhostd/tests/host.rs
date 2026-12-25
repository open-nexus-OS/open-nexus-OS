// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The SD host service without its system (TASK-0248 P2): the page's order before the
//! claim, what the tree says about the page, and the service against the controller model with a
//! made-up card behind it and the transport's real client in front.
//! OWNERS: @drivers
//! TEST_SCENARIOS: page (resets, claim), tree (the board's page, rejects), server (open, second
//!   open, foreign senders, a card that is gone, a client that breaks its ring, the crash request)

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "host/page.rs"]
mod page;
#[path = "host/server.rs"]
mod server;
#[path = "host/tree.rs"]
mod tree;
