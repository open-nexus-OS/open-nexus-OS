// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a joined network costs while nobody uses it: one line for ten seconds in which
//! nearly nothing was sent to this station or by it. It says how often the chip and this process
//! woke, and for which kinds of frames. Counted at the wakes there are, closed at the first one
//! after its end: it wakes nobody itself. No address and no name is in it.
//! OWNERS: @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/join.rs (`a_quiet_network_says_what_it_costs`)

use alloc::format;
use alloc::string::String;

use crate::driver::Stats;

const WINDOW_NS: u64 = 10_000_000_000;
/// More frames than this for or from this station, and the window was not a quiet one.
const TALK: u64 = 40;
/// Lines for one stay in a network: enough to compare, and a night adds nothing.
const LINES: u8 = 6;

/// The frames of a window by whom they are for.
#[derive(Clone, Copy, Debug, Default)]
struct Kinds {
    beacons: u32,
    /// Said to an access point, or among stations without one: the chip's filter keeps them away.
    foreign: u32,
    management: u32,
    /// Data for everybody or for a group, and for this station.
    group: u64,
    own: u64,
}

/// See the module.
#[derive(Debug, Default)]
pub struct Quiet {
    /// When the window began, and what had been counted by then; `None` = no network.
    began: Option<(u64, Stats)>,
    kinds: Kinds,
    passes: u32,
    /// Passes that found nothing to do.
    empty: u32,
    said: u8,
}

impl Quiet {
    /// A frame came up from the chip.
    pub fn frame(&mut self, frame: &[u8]) {
        let (Some(control), Some(to)) = (frame.first(), frame.get(4)) else { return };
        match (control >> 2 & 0b11, control >> 4) {
            (0, 8) => self.kinds.beacons += 1,
            (0, 0 | 2 | 4 | 9) => self.kinds.foreign += 1,
            (0, _) => self.kinds.management += 1,
            _ if to & 1 != 0 => self.kinds.group += 1,
            _ => self.kinds.own += 1,
        }
    }

    /// A pass of the process is over. The line, when it closed a quiet window.
    pub fn passed(&mut self, found: bool, joined: bool, now: u64, stats: Stats) -> Option<String> {
        if !joined {
            *self = Self::default();
            return None;
        }
        self.passes += 1;
        self.empty += u32::from(!found);
        let (began, before) = *self.began.get_or_insert((now, stats));
        let lasted = now.saturating_sub(began);
        if lasted < WINDOW_NS {
            return None;
        }
        let Self { kinds, passes, empty, .. } = *self;
        let sent = stats.port.tx - before.port.tx;
        let quiet = kinds.own + sent <= TALK && self.said < LINES;
        *self = Self {
            began: Some((now, stats)),
            said: self.said + u8::from(quiet),
            ..Self::default()
        };
        quiet.then(|| {
            format!(
                "wifid: idle (ms={} irqs={} reads={} passes={passes} empty={empty} beacons={} foreign={} management={} group={} own={} sent={sent} events={})",
                lasted / 1_000_000,
                stats.irqs - before.irqs,
                stats.reads - before.reads,
                kinds.beacons,
                kinds.foreign,
                kinds.management,
                kinds.group,
                kinds.own,
                stats.events - before.events,
            )
        })
    }
}
