// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The page's claim (RFC-0134, ADR-0114). The kernel knows one device per page, and more
//! than one bus master stands behind this one: a host that still holds a descriptor table's address
//! of the driver before would write into freed memory. So all of them are reset and read back, and
//! that together is the one proof the page is claimed with.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! TEST_COVERAGE: tests/host/page.rs

use nexus_hal::Bus;
use storage_sdhci::{quiesce, Error, Platform};

/// Proof that no host of the page holds an address it was told before. Only [`claimed`] makes it.
#[derive(Debug)]
pub struct PageQuiet(());

impl nexus_abi::Quiesced for PageQuiet {}

/// Why the page is not claimed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotClaimed {
    /// No host to reset: nothing is proven.
    NoHost,
    /// The reset of this host (its place in the list) did not read back complete.
    Reset { host: usize, error: Error },
    /// The kernel refused.
    Refused,
}

/// Resets every host of `hosts` and reads each back, then claims the page. The first that does not
/// come to rest ends it: the page stays unclaimed.
pub fn claimed<B: Bus, P: Platform, T>(
    hosts: impl IntoIterator<Item = B>,
    platform: &mut P,
    claim: impl FnOnce(&PageQuiet) -> Option<T>,
) -> Result<T, NotClaimed> {
    let mut n = 0;
    for bus in hosts {
        quiesce(&bus, platform).map_err(|error| NotClaimed::Reset { host: n, error })?;
        n += 1;
    }
    if n == 0 {
        return Err(NotClaimed::NoHost);
    }
    claim(&PageQuiet(())).ok_or(NotClaimed::Refused)
}
