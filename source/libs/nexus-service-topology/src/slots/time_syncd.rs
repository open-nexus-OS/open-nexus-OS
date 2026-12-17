// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's declared slots (RFC-0131, ADR-0110, TASK-0299): every time source —
//! the RTC the tree names (an MMIO window in the fleet-wide `DEVICE_MMIO_SLOT`, granted by init
//! as `device.mmio.rtc`; or an I2C function through i2cd) and SNTP over one netstackd session —
//! carried into timed through `OP_SET_WALLTIME`. One reply inbox for its four legs; the stack's
//! socket events, settingsd's watch channel and one one-shot are waitset members of its loop.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal — the numbers are the contract between init and time-syncd

use super::SlotPair;

/// The RTC nodes read over MMIO (the window is granted by init when the tree names one,
/// enabled; time-syncd reads the same node's kind from its tree).
pub const MMIO_RTC_COMPATIBLES: &[&str] = &["google,goldfish-rtc"];
/// time-syncd's own server endpoint (its loop's; it serves no time).
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The CAP_MOVE reply inbox of its outbound calls.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// The netstackd facade: one session, a UDP client socket, `IF_INFO`, `RESOLVE`.
pub const NETSTACKD: SlotPair = SlotPair::new(7, REPLY.recv);
/// timed: `OP_SET_WALLTIME` (it asks policyd for `time.set`) and `OP_CLOCK_STATE`.
pub const TIMED: SlotPair = SlotPair::new(8, REPLY.recv);
/// settingsd: `GET` and `WATCH` of `time.server`.
pub const SETTINGSD: SlotPair = SlotPair::new(9, REPLY.recv);
/// i2cd: the RTC function of a board's power chip, by tree path (`i2c.rtc`).
pub const I2CD: SlotPair = SlotPair::new(0x0A, REPLY.recv);
/// The session's socket event endpoint (RFC-0105 §2): RECV a waitset member, SEND moved with
/// `OPEN`.
pub const NET_EVENTS: SlotPair = SlotPair::new(0x0C, 0x0B);
/// The one-shot of its loop's declared deadlines (reply deadline, next query, a name's retry).
pub const TIMER: SlotPair = SlotPair::new(0x0E, 0x0D);
/// settingsd's watch channel, RECV half: a waitset member of its loop.
pub const WATCH_RECV: u32 = 0x0F;
/// settingsd's watch channel, SEND half: moved to settingsd with `OP_WATCH`.
pub const WATCH_SEND: u32 = 0x10;
/// The read-only device tree (RFC-0098 C3): which RTC this machine has.
pub const DEVICE_TREE: u32 = 0x11;
