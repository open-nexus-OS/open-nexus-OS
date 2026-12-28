// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host through-test of the network stack engine (RFC-0105 §1/§2, TASK-0375 P2/P3):
//! a mock driver (`DriverSide` over the device object's peer view, a FIFO wire per direction)
//! ↔ two engines ↔ the clients' windows over the objects' client views. Proves: 1 MiB TCP echo
//! over the NIC and over `lo`, UDP echo, ping (answered and lost), DHCP against a scripted
//! server and the static profile, the copy counters (TCP ours 0/0, `tx_moved` reported, UDP
//! counted), and that a malformed or unadmitted UDP record damages only its socket. Time is
//! simulated; when nothing moves the clock jumps to the engines' ONE deadline — a stuck stack
//! with no deadline fails the test.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable

#[path = "through/kill.rs"]
mod kill;
#[path = "through/link.rs"]
mod link;
#[path = "through/net.rs"]
mod net;
#[path = "through/resolve.rs"]
mod resolve;
#[path = "through/stack.rs"]
mod stack;
#[path = "through/two_nics.rs"]
mod two_nics;
