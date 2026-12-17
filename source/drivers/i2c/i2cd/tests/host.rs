// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: i2cd's host suites (TASK-0138 P2, TASK-0299 P2) — one target: the transfer machine
//! against a model of the controller built from the fact sheet with an EEPROM on its bus, the
//! order of the checks against the board's tree, and several buses on one notify endpoint.
//! OWNERS: @runtime @drivers

#[path = "host/model.rs"]
mod model;

#[path = "host/buses.rs"]
mod buses;
#[path = "host/controller.rs"]
mod controller;
#[path = "host/device.rs"]
mod device;
#[path = "host/engine.rs"]
mod engine;
