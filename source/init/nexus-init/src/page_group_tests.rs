// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host tests of the page group and the ledger of granted pages (ADR-0114), over synthetic
//!   trees: no board's addresses.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use alloc::vec::Vec;

use super::*;
use crate::service_topology::slots;

const BOARD: &[u8] = include_bytes!("../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
const VIRT: &[u8] = include_bytes!("../../../libs/nexus-fdt/tests/goldens/virt.dtb");

/// A flattened tree written by hand (spec v17): two address and two size cells everywhere.
#[derive(Default)]
struct Tree {
    structure: Vec<u8>,
    strings: Vec<u8>,
}

impl Tree {
    /// A token with its words and bytes, padded to a cell.
    fn put(&mut self, words: &[u32], bytes: &[u8]) -> &mut Self {
        self.structure.extend(words.iter().flat_map(|w| w.to_be_bytes()));
        self.structure.extend_from_slice(bytes);
        self.structure.resize(self.structure.len().next_multiple_of(4), 0);
        self
    }

    fn begin(&mut self, name: &str) -> &mut Self {
        self.put(&[1], &[name.as_bytes(), &[0u8][..]].concat())
    }
    fn end(&mut self) -> &mut Self {
        self.put(&[2], &[])
    }
    fn cells(&mut self, name: &str, cells: &[u32]) -> &mut Self {
        let value: Vec<u8> = cells.iter().flat_map(|c| c.to_be_bytes()).collect();
        self.prop(name, &value)
    }
    fn prop(&mut self, name: &str, value: &[u8]) -> &mut Self {
        let at = self.strings.len() as u32;
        self.strings.extend_from_slice(&[name.as_bytes(), &[0u8][..]].concat());
        self.put(&[3, value.len() as u32, at], value)
    }

    /// A bus that translates one to one; `dma` is the size of its one `dma-ranges` window
    /// from address 0, in units of 4 GiB (0: a window of no bytes, which is malformed).
    fn bus(&mut self, name: &str, dma: Option<u32>) -> &mut Self {
        self.begin(name).cells("#address-cells", &[2]).cells("#size-cells", &[2]);
        if let Some(size) = dma {
            self.cells("dma-ranges", &[0, 0, 0, 0, size, 0]);
        }
        self.prop("ranges", &[])
    }

    /// A node of `compatible` with one register block and the given flag properties.
    fn node(&mut self, compatible: &str, reg: &[u32], line: u32, flags: &[&str]) -> &mut Self {
        self.begin("n").prop("compatible", &[compatible.as_bytes(), &[0u8][..]].concat());
        self.cells("reg", reg).cells("interrupts", &[line]);
        flags.iter().fold(self, |tree, flag| tree.prop(flag, &[])).end()
    }

    fn host(&mut self, addr: u32, line: u32, flags: &[&str]) -> &mut Self {
        self.node(COMPATIBLES[0], &[0, addr, 0, 0x200], line, flags)
    }

    fn finish(&mut self) -> Vec<u8> {
        self.put(&[9], &[]);
        let (structure, strings) = (self.structure.len() as u32, self.strings.len() as u32);
        let header = [0xd00d_feed, 56 + structure + strings, 56, 56 + structure, 40, 17, 16, 0];
        let mut out: Vec<u8> =
            header.into_iter().chain([strings, structure]).flat_map(u32::to_be_bytes).collect();
        out.resize(56, 0);
        [out.as_slice(), &self.structure, &self.strings].concat()
    }
}

const SDIO: &[&str] = &["no-sd", "no-mmc"];
const CARD: &[&str] = &["no-mmc", "no-sdio"];

/// A tree with one translating bus, filled by `devices`.
fn tree(devices: impl FnOnce(&mut Tree)) -> Vec<u8> {
    let mut t = Tree::default();
    t.begin("").cells("#address-cells", &[2]).cells("#size-cells", &[2]).bus("soc", None);
    devices(&mut t);
    t.end().end().finish()
}

fn window(dtb: &[u8], boot_disk: Option<u64>) -> Result<Option<GroupWindow>, Refusal> {
    let fdt = Fdt::new(dtb).expect("a tree");
    sdio_window(&fdt, boot_disk, |node| node.is_compatible("test,bound"))
}

#[test]
fn a_page_shared_by_nodes_of_one_owner_is_one_window() {
    // The card host first in the tree, the SDIO host 0x800 behind it: one page, the SDIO
    // host's line. A disabled neighbour and an unbound one refuse nothing.
    let dtb = tree(|t| {
        t.host(0x5000_0000, 7, CARD).host(0x5000_0800, 9, SDIO);
        t.node("test,nobody", &[0, 0x5000_0c00, 0, 0x10], 3, &[]);
        t.begin("off").prop("status", b"disabled\0").cells("reg", &[0, 0x5000_0400, 0, 4]);
        t.prop("compatible", b"test,bound\0").end();
        // A register of another address space (a child of a bus without `ranges`).
        t.begin("i2c").cells("#address-cells", &[2]).cells("#size-cells", &[2]);
        t.node("test,bound", &[0, 0x5000_0000, 0, 0x100], 5, &[]).end();
    });
    let w = window(&dtb, None).expect("granted").expect("a plane");
    assert_eq!((w.pages.base(), w.pages.size(), w.irq), (0x5000_0000, 0x1000, 9));
    assert_eq!((w.hosts, w.unbound, w.reach, w.dma_coherent), (2, 1, DmaReach::All, true));
    // A host that crosses into the next page takes it along, and what lies there with it.
    let dtb = tree(|t| {
        t.host(0x5000_0800, 9, SDIO).node(COMPATIBLES[0], &[0, 0x5000_0f00, 0, 0x200], 7, CARD);
        t.host(0x5000_1800, 8, CARD);
    });
    let w = window(&dtb, None).expect("granted").expect("a plane");
    assert_eq!((w.pages.base(), w.pages.size(), w.hosts), (0x5000_0000, 0x2000, 3));
    // No host for an SDIO function alone: no plane, and that is no refusal.
    let dtb = tree(|t| {
        t.host(0x5000_0000, 7, CARD);
    });
    assert_eq!(window(&dtb, None), Ok(None));
    assert_eq!(window(VIRT, None), Ok(None));
}

#[test]
fn test_reject_page_shared_by_two_owners() {
    let two = Err(Refusal::TwoOwners { page: 0x5000_0000 });
    // Another service's device in the SDIO host's page.
    let dtb = tree(|t| {
        t.host(0x5000_0800, 9, SDIO).node("test,bound", &[0, 0x5000_0000, 0, 0x100], 4, &[]);
    });
    assert_eq!(window(&dtb, None), two);
    // Its second register block there is enough.
    let dtb = tree(|t| {
        t.host(0x5000_0800, 9, SDIO);
        t.node("test,bound", &[0, 0x2000_0000, 0, 0x100, 0, 0x5000_0ffc, 0, 4], 4, &[]);
    });
    assert_eq!(window(&dtb, None), two);
    // The machine boots from the card host in that page: the page is the block owner's.
    let dtb = tree(|t| {
        t.host(0x5000_0000, 7, CARD).host(0x5000_0800, 9, SDIO);
    });
    assert_eq!(window(&dtb, Some(0x5000_0000)), two);
    assert!(window(&dtb, Some(0x3000_0000)).expect("the disk is elsewhere").is_some());
    // Reached through a host that widened the window.
    let dtb = tree(|t| {
        t.host(0x5000_0800, 9, SDIO).node(COMPATIBLES[0], &[0, 0x5000_0f00, 0, 0x200], 7, CARD);
        t.node("test,bound", &[0, 0x5000_1800, 0, 0x100], 4, &[]);
    });
    let far = Refusal::TwoOwners { page: 0x5000_1000 };
    assert_eq!(window(&dtb, None), Err(far));
    assert_eq!(alloc::format!("{far}"), "page 0x50001000 has two owners");
}

#[test]
fn test_reject_page_group_with_unequal_reach_or_coherence() {
    let under = |a: Option<u32>, b: Option<u32>, flags: &'static [&'static str]| {
        tree(|t| {
            t.bus("a", a).host(0x5000_0800, 9, SDIO).end();
            t.bus("b", b).node(COMPATIBLES[0], &[0, 0x5000_0000, 0, 0x200], 7, flags).end();
        })
    };
    assert!(window(&under(Some(2), Some(2), CARD), None).expect("equal").is_some());
    assert_eq!(window(&under(Some(2), None, CARD), None), Err(Refusal::UnequalDma));
    assert_eq!(window(&under(Some(2), Some(4), CARD), None), Err(Refusal::UnequalDma));
    let noncoherent: &[&str] = &["no-mmc", "no-sdio", "dma-noncoherent"];
    assert_eq!(window(&under(Some(2), Some(2), noncoherent), None), Err(Refusal::UnequalDma));
    // A `dma-ranges` that cannot be read, a `reg` cut short (on whichever node), and a host
    // whose second block lies apart: the window is not known, so there is none.
    assert_eq!(window(&under(Some(0), Some(0), CARD), None), Err(Refusal::Malformed));
    let dtb = tree(|t| {
        t.host(0x5000_0800, 9, SDIO).node("test,nobody", &[0, 0x5000_0000, 0], 4, &[]);
    });
    assert_eq!(window(&dtb, None), Err(Refusal::Malformed));
    let dtb = tree(|t| {
        t.node(COMPATIBLES[0], &[0, 0x5000_0800, 0, 0x200, 0, 0x5000_4000, 0, 4], 9, SDIO);
    });
    assert_eq!(window(&dtb, None), Err(Refusal::Scattered));
}

#[test]
fn the_board_tree_gives_the_sdio_page_as_one_window() {
    let fdt = Fdt::new(BOARD).expect("the golden tree");
    let w = sdio_window(&fdt, None, |_| false).expect("granted").expect("a plane");
    assert_eq!((w.pages.base(), w.pages.size(), w.irq), (0xd428_0000, 0x1000, 0x64));
    let dma = (w.dma_coherent, w.reach.windows().len());
    assert_eq!((w.hosts, w.unbound, dma), (2, 0, (false, 1)));
}

/// The nodes of the board's tree that today's fleet is granted, by owner, in boot order
/// (the glue owner, the disk, the device planes): each first `reg`, as `window_of` reads it.
fn board_grants(fdt: &Fdt<'static>) -> Vec<(u64, u64, u64)> {
    const SOCD: &[&str] = &[
        "spacemit,k1-syscon-apbc",
        "spacemit,k1-syscon-apmu",
        "spacemit,k1-syscon-mpmu",
        "spacemit,k1-syscon-apbc2",
        "spacemit,k1-pll",
        "spacemit,k1-pinctrl",
        "spacemit,k1-gpio",
    ];
    const GPUD: &[&str] = &["spacemit,dpu-online2", "spacemit,hdmi", "img,rgx"];
    const XHCID: &[&str] = &["snps,dwc3", "spacemit,usb2-phy", "spacemit,k1x-combphy"];
    let emmc = |n: &Node<'static>| n.prop("no-sd").is_some() && n.prop("no-sdio").is_some();
    let first = |n: Node<'static>| n.reg(0).ok().flatten().map(|reg| (reg.addr, reg.size));
    let disk = fdt.find_compatible(COMPATIBLES).filter(emmc).find_map(first).expect("eMMC");
    let sdio = sdio_window(fdt, Some(disk.0), |_| false).expect("granted").expect("a plane");
    let by = |owner: u64, list: &'static [&'static str]| {
        let nodes = fdt.find_compatible(list).filter(Node::is_enabled).filter_map(first);
        nodes.map(move |(addr, size)| (owner, addr, size)).collect::<Vec<_>>()
    };
    let mut grants = by(1, SOCD);
    grants.push((2, disk.0, disk.1));
    grants.extend(by(3, slots::emacd::COMPATIBLES));
    grants.push((4, sdio.pages.base(), sdio.pages.size()));
    grants.extend(by(5, slots::i2cd::COMPATIBLES));
    grants.extend(by(6, slots::rngd::TRNG_COMPATIBLES));
    grants.extend(by(7, GPUD));
    grants.extend(by(8, XHCID));
    grants
}

#[test]
fn every_grant_the_board_tree_leads_to_fits_the_ledger() {
    let fdt = Fdt::new(BOARD).expect("the golden tree");
    let grants = board_grants(&fdt);
    assert_eq!(grants.len(), 19, "seven providers, the disk, MAC, SDIO page, 2 I2C, …");
    let mut ledger = Ledger::default();
    for (owner, base, size) in &grants {
        assert_eq!(ledger.record(*owner, *base, *size), Ok(()), "owner {owner} at {base:#x}");
    }
    assert_eq!(ledger.grants().count(), grants.len());
    for (owner, base, size) in &grants {
        // Its next instance is granted again; nobody else gets a byte of it.
        assert_eq!(ledger.check(*owner, *base, *size), Ok(true));
        let page = base & !(PAGE - 1);
        assert_eq!(ledger.check(99, *base, 4), Err(Denied::TwoOwners { page }));
    }
    // The case the rule exists for: the card host alone, 0x200 bytes of the SDIO page.
    let sdio = grants[9];
    assert_eq!(ledger.check(2, sdio.1, 0x200), Err(Denied::TwoOwners { page: sdio.1 }));
}

#[test]
fn test_reject_second_grant_into_a_granted_page() {
    let (a, b) = (11, 22);
    let mut ledger = Ledger::default();
    assert_eq!(ledger.check(a, 0x5000_0800, 0x200), Ok(false));
    assert_eq!(ledger.record(a, 0x5000_0800, 0x200), Ok(()));
    // Another service, any byte of the page, however the two are ordered in it.
    let two = Denied::TwoOwners { page: 0x5000_0000 };
    assert_eq!(ledger.check(b, 0x5000_0000, 0x200), Err(two));
    assert_eq!(ledger.record(b, 0x4fff_f000, 0x3000), Err(two));
    // The refusal recorded nothing: the neighbours are free, and b may hold them.
    assert_eq!(ledger.record(b, 0x4fff_f000, 0x1000), Ok(()));
    assert_eq!(ledger.record(b, 0x5000_1000, 0x1000), Ok(()));
    assert_eq!(ledger.grants().count(), 3);
    // The same service: the range it had (its respawn, by any bytes of the same pages) is
    // granted and held once; another range over its page is a second description.
    assert_eq!(ledger.check(a, 0x5000_0800, 0x200), Ok(true));
    assert_eq!(ledger.record(a, 0x5000_0000, 0x1000), Ok(()));
    assert_eq!(ledger.grants().count(), 3);
    let twice = Denied::Redescribed { page: 0x5000_1000 };
    assert_eq!(ledger.check(b, 0x5000_1000, 0x2000), Err(twice));
    // Whoever came first holds the page: the order of grants decides who, never whether.
    let mut other = Ledger::default();
    assert_eq!(other.record(b, 0x5000_0000, 0x200), Ok(()));
    assert_eq!(other.record(a, 0x5000_0800, 0x200), Err(two));
    // No bytes, a range past the address space, and a full ledger are refusals too.
    assert_eq!(ledger.check(a, 0x5000_0000, 0), Err(Denied::Empty));
    assert_eq!(ledger.check(a, u64::MAX - 8, 0x100), Err(Denied::Empty));
    let mut full = Ledger::default();
    for n in 0..Ledger::MAX as u64 {
        assert_eq!(full.record(n, n * PAGE, 1), Ok(()));
    }
    assert_eq!(full.record(a, 0x9000_0000, 1), Err(Denied::Full));
    assert_eq!(full.check(0, 0, PAGE), Ok(true), "what it holds is still granted again");
}
