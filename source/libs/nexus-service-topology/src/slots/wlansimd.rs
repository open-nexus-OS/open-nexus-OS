// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The simulated radio's driver process (`wlansimd`, RFC-0136, TASK-0249 P3): every WiFi
//! driver's slots (`slots/radiodriver.rs`) and no device. Its line's endpoint is declared and never
//! bound: the modelled chip lives in the process and is driven by the deadline alone.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal — the numbers are the contract between init and wlansimd

pub use super::netdriver::IRQ_NOTIFY;
pub use super::radiodriver::*;
