// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the world the station of `nexus-wlan` is proven in, on the host: access points, a
//! radio that does what a driver does with the station's actions, and an air that loses, repeats
//! and delays. Time is a number, chance has a seed: a run is the same every time.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1); host only: a panic here is a red test
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/ (join, link, air, whole) prove the station with it; a fault planted in
//!   the station turns them red

#![forbid(unsafe_code)]
// A model of hardware in tests: a broken invariant panics.
#![allow(clippy::unwrap_used, clippy::expect_used)]

pub mod access_point;
pub mod air;
pub mod radio;
