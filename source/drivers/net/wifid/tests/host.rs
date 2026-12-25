// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The WiFi driver process on the host (TASK-0248 P2): its real driver over the real rings
//! against the model chip, and its request frames.
//! OWNERS: @drivers
//! TEST_SCENARIOS: the start to the first answer; what the queue brings afterwards; a firmware that
//!   says no, says nothing, stops; a card that goes; the frames and their senders; the image

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "host/control.rs"]
mod control;
#[path = "host/driver.rs"]
mod driver;
