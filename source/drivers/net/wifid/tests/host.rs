// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The WiFi driver process on the host (TASK-0248 P2, TASK-0249 P3): its real driver over
//! the real rings between the model chip, a modelled access point and the stack's side.
//! OWNERS: @drivers
//! TEST_SCENARIOS: the start to the first answer; what the queue brings afterwards; a firmware that
//!   says no, says nothing, stops; a card that goes; the host's frame and its sender; the image; a
//!   network joined, used, left, and what it costs

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "host/bench.rs"]
mod bench;
#[path = "host/control.rs"]
mod control;
#[path = "host/driver.rs"]
mod driver;
#[path = "host/join.rs"]
mod join;
