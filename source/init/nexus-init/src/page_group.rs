// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A page of registers has one owner (ADR-0114). init grants device windows by the page
//! (RFC-0017), so two devices in one page are one device to the MMU. Two pure rules. The PAGE
//! GROUP reads from the tree which window the SDIO plane's owner is offered: the host that admits
//! an SDIO function alone, with every SD host that shares its pages, described once; it is
//! refused by name when another service binds a node with a register in it. The GRANT LEDGER is
//! what init asks at its one grant site (`bootstrap::helpers::grant_mmio_cap`): the page ranges
//! it granted, each with its service, so a second service is never granted a page of one. The
//! group is a description; the ledger is the enforcement, whatever the order of grants, denials
//! and respawns. Board-blind: compatibles come from the topology, addresses from the tree.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (synthetic trees: two owners, one owner, unequal DMA, malformed
//!   and scattered registers; the board's golden tree: its one SDIO window, every grant of
//!   today's fleet through the ledger; the ledger's refusals)
//! ADR: docs/adr/0114-a-page-of-registers-is-one-device-with-one-owner.md

use core::fmt;

use nexus_fdt::{DmaReach, Fdt, Node};

use crate::service_topology::slots::sdhostd::COMPATIBLES;

const PAGE: u64 = 4096;

/// Whole pages `base .. end`: both page-aligned, never empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages {
    base: u64,
    end: u64,
}

impl Pages {
    /// The pages the bytes `addr .. addr + size` lie in. `None`: no bytes, or a range that leaves
    /// the address space.
    #[must_use]
    pub fn covering(addr: u64, size: u64) -> Option<Self> {
        if size == 0 {
            return None;
        }
        let end = addr.checked_add(size)?.checked_next_multiple_of(PAGE)?;
        Some(Self { base: addr & !(PAGE - 1), end })
    }

    /// The first page's address.
    #[must_use]
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// The bytes of the pages.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.end - self.base
    }

    /// The first page both ranges hold.
    fn common(&self, other: &Self) -> Option<u64> {
        let (low, high) = (self.base.max(other.base), self.end.min(other.end));
        (low < high).then_some(low)
    }

    fn holds(&self, other: &Self) -> bool {
        self.base <= other.base && other.end <= self.end
    }

    /// Overlapping or back to back: the two are one range.
    fn adjoins(&self, other: &Self) -> bool {
        self.base <= other.end && other.base <= self.end
    }

    fn with(&self, other: &Self) -> Self {
        Self { base: self.base.min(other.base), end: self.end.max(other.end) }
    }
}

/// Why the ledger refuses a grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// Another service holds a page of the range.
    TwoOwners {
        /// The first such page.
        page: u64,
    },
    /// The same service holds a page of it under another range: a page has one description (the
    /// kernel's device table refuses a second one too).
    Redescribed {
        /// The first such page.
        page: u64,
    },
    /// No bytes, or a range that leaves the address space.
    Empty,
    /// The ledger holds [`Ledger::MAX`] ranges.
    Full,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TwoOwners { page } => write!(f, "page 0x{page:x} has two owners"),
            Self::Redescribed { page } => write!(f, "page 0x{page:x} is described twice"),
            Self::Empty => f.write_str("no register range"),
            Self::Full => f.write_str("the grant ledger is full"),
        }
    }
}

/// The page ranges init granted, each with the service it went to (its kernel service id). A
/// range stays for the boot: a service's death frees nothing, so the page of a dead driver goes
/// to its next instance and to nobody else.
#[derive(Clone, Copy, Debug)]
pub struct Ledger {
    held: [Option<(u64, Pages)>; Ledger::MAX],
}

impl Default for Ledger {
    /// A ledger of no grants.
    fn default() -> Self {
        Self { held: [None; Self::MAX] }
    }
}

impl Ledger {
    /// Ranges it holds (the board's fleet is granted about twenty).
    pub const MAX: usize = 48;

    /// Whether `owner` may be granted the bytes `base .. base + len`. `Ok(true)`: it holds exactly
    /// these pages already (a respawn, or a repeated description); `Ok(false)`: nobody holds a
    /// page of them and there is room to record it.
    pub fn check(&self, owner: u64, base: u64, len: u64) -> Result<bool, Denied> {
        let pages = Pages::covering(base, len).ok_or(Denied::Empty)?;
        let hits = || {
            self.held.iter().flatten().filter_map(|(holder, range)| {
                range.common(&pages).map(|page| (holder, range, page))
            })
        };
        if let Some((_, _, page)) = hits().find(|(holder, _, _)| **holder != owner) {
            return Err(Denied::TwoOwners { page });
        }
        match hits().next() {
            Some((_, range, _)) if *range == pages => Ok(true),
            Some((_, _, page)) => Err(Denied::Redescribed { page }),
            None if self.held.iter().all(Option::is_some) => Err(Denied::Full),
            None => Ok(false),
        }
    }

    /// Records that `owner` holds the range (a range it holds already is held once). Refused as
    /// [`Ledger::check`] refuses it, and nothing is recorded then.
    pub fn record(&mut self, owner: u64, base: u64, len: u64) -> Result<(), Denied> {
        if self.check(owner, base, len)? {
            return Ok(());
        }
        let pages = Pages::covering(base, len).ok_or(Denied::Empty)?;
        let free = self.held.iter_mut().find(|held| held.is_none()).ok_or(Denied::Full)?;
        *free = Some((owner, pages));
        Ok(())
    }

    /// Every range held, in the order granted: `(owner, base, size)`.
    pub fn grants(&self) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
        self.held.iter().flatten().map(|(owner, pages)| (*owner, pages.base(), pages.size()))
    }
}

/// Why the SDIO plane's window is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A node with a register in the window is another service's.
    TwoOwners {
        /// The first page the two share.
        page: u64,
    },
    /// The hosts differ in DMA reach or coherence: one descriptor cannot say both.
    UnequalDma,
    /// A `reg`, or a host's `dma-ranges`, cannot be read: who has a register where is not known.
    Malformed,
    /// The hosts' pages are not one range: one window cannot name them without naming more.
    Scattered,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TwoOwners { page } => fmt::Display::fmt(&Denied::TwoOwners { page: *page }, f),
            Self::UnequalDma => f.write_str("its hosts differ in dma reach or coherence"),
            Self::Malformed => f.write_str("a reg or dma-ranges is malformed"),
            Self::Scattered => f.write_str("its hosts' pages are not one range"),
        }
    }
}

/// The window of the SDIO plane's owner, as the tree gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupWindow {
    /// The pages of every host in the group.
    pub pages: Pages,
    /// The anchor's line (0: it lists none). The other hosts' lines are not in the descriptor.
    pub irq: u32,
    /// The hosts see the CPU caches.
    pub dma_coherent: bool,
    /// What the hosts' DMA can address.
    pub reach: DmaReach,
    /// The SD hosts in the window, the anchor included.
    pub hosts: usize,
    /// Enabled nodes with a register in the window that no service binds: within the owner's
    /// reach, as a disabled node's registers are (ADR-0114's named residual).
    pub unbound: usize,
}

/// `reg` entries read per node; a node with more is refused (its pages are not known).
const MAX_REGS: usize = 8;
/// Walks of the tree: one finds the group, one more for every host that widens the window.
const MAX_PASSES: usize = 8;

/// Whether `reg` of `node` names CPU addresses: every bus between it and the root translates
/// (`ranges`). A child of an I2C controller or a flash partition has a `reg` of another space.
fn addressable(node: Node<'_>) -> bool {
    let mut bus = node.parent();
    while let Some(at) = bus {
        bus = at.parent();
        if bus.is_some() && at.prop("ranges").is_none() {
            return false;
        }
    }
    true
}

/// The pages of every register block `node` has. Fail-closed: a `reg` that cannot be read, or
/// one longer than [`MAX_REGS`], is a refusal whichever node it is on.
fn register_pages(node: Node<'_>) -> Result<[Option<Pages>; MAX_REGS], Refusal> {
    let mut pages = [None; MAX_REGS];
    if node.prop("reg").is_none() || !addressable(node) {
        return Ok(pages);
    }
    for (i, slot) in pages.iter_mut().enumerate() {
        match node.reg(i).map_err(|_| Refusal::Malformed)? {
            Some(reg) if reg.size != 0 => {
                *slot = Some(Pages::covering(reg.addr, reg.size).ok_or(Refusal::Malformed)?);
            }
            Some(_) => {}
            None => return Ok(pages),
        }
    }
    match node.reg(MAX_REGS) {
        Ok(None) => Ok(pages),
        _ => Err(Refusal::Malformed),
    }
}

/// The window the SDIO plane's owner is offered, from the tree alone. `Ok(None)`: the tree has no
/// SDIO plane.
///
/// The anchor is the first enabled SD host (`slots::sdhostd::COMPATIBLES`) that admits an SDIO
/// function alone (`no-sd` and `no-mmc`). The window starts as its pages. Every enabled node with
/// a register in the window is in the group, and by its owner: an SD host that is not the boot
/// disk is the plane's and adds its own pages (so the rule is transitive through what is
/// granted); the boot disk (`boot_disk`: the address of its first `reg`) and a node
/// `bound_elsewhere` are another service's and refuse the window; a node no service binds adds
/// nothing and refuses nothing. The hosts must agree in DMA reach and coherence, and their pages
/// must be one range.
pub fn sdio_window<'a>(
    fdt: &Fdt<'a>,
    boot_disk: Option<u64>,
    bound_elsewhere: impl Fn(Node<'a>) -> bool,
) -> Result<Option<GroupWindow>, Refusal> {
    let sdio_alone =
        |n: &Node<'a>| n.is_enabled() && n.prop("no-sd").is_some() && n.prop("no-mmc").is_some();
    let Some(anchor) = fdt.find_compatible(COMPATIBLES).find(sdio_alone) else { return Ok(None) };
    let dma_of = |n: Node<'a>| {
        n.dma_reach().map(|reach| (reach, n.dma_coherent())).map_err(|_| Refusal::Malformed)
    };
    let (reach, dma_coherent) = dma_of(anchor)?;
    let mut window =
        register_pages(anchor)?.into_iter().flatten().next().ok_or(Refusal::Malformed)?;
    for _ in 0..MAX_PASSES {
        let (mut hosts, mut unbound, mut grew, mut apart) = (0, 0, false, false);
        for node in fdt.all_nodes().filter(Node::is_enabled) {
            let pages = register_pages(node)?;
            let Some(page) = pages.iter().flatten().find_map(|p| p.common(&window)) else {
                continue;
            };
            let first = node.reg(0).ok().flatten().map(|reg| reg.addr);
            if boot_disk.is_some() && first == boot_disk {
                return Err(Refusal::TwoOwners { page });
            }
            if node.compatible().any(|c| COMPATIBLES.contains(&c)) {
                hosts += 1;
                if dma_of(node)? != (reach, dma_coherent) {
                    return Err(Refusal::UnequalDma);
                }
                for p in pages.iter().flatten() {
                    if window.holds(p) {
                        continue;
                    }
                    if window.adjoins(p) {
                        window = window.with(p);
                        grew = true;
                    } else {
                        apart = true;
                    }
                }
            } else if bound_elsewhere(node) {
                return Err(Refusal::TwoOwners { page });
            } else {
                unbound += 1;
            }
        }
        if grew {
            continue;
        }
        if apart {
            return Err(Refusal::Scattered);
        }
        let irq = anchor.interrupts().next().unwrap_or(0);
        return Ok(Some(GroupWindow { pages: window, irq, dma_coherent, reach, hosts, unbound }));
    }
    Err(Refusal::Scattered)
}

#[cfg(test)]
#[path = "page_group_tests.rs"]
mod tests;
