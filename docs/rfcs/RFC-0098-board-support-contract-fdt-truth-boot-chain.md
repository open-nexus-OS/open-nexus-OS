---
schema: 1
id: RFC-0098
title: "Board support contract — the FDT is the one hardware truth, and the boot chain on hardware"
status: done
status_note: "2026-10-10 (Phases 0–5 proven on QEMU and on the board"
owners: ["@kernel-team", "@runtime", "@tools-team"]
created: 2026-09-22
updated: 2026-10-10
subsystem: hardware
tasks: [TASK-0244, TASK-0245, TASK-0245B, TASK-0286, TASK-0246, TASK-0246B, TASK-0260, TASK-0260B, TASK-0250, TASK-0251]
amends: [RFC-0074, RFC-0017, RFC-0089]
links:
  - label: "Tasks (execution + proof, in lane order)"
    target: "`tasks/TASK-0244-*` (FDT library), `tasks/TASK-0245-*` (kernel platform from the FDT), `tasks/TASK-0245B-*` (SoC clock/reset/ pinmux/power), `tasks/TASK-0286-*` (physical memory from the FDT + page-frame allocator), `tasks/TASK-0246-*` / `tasks/TASK-0246B-*` (SDHCI + the one block owner; nxboot reader), `tasks/TASK-0260-*` / `tasks/TASK-0260B-*` (image head + fastboot; nxboot as FIT payload), `tasks/TASK-0250-*` / `tasks/TASK-0251-*` (display controller scanout, mode authority)"
  - label: ADRs
    target: "`docs/adr/0066-boot-chain-on-hardware-nxboot-as-fit-payload.md`, `docs/adr/0067-one-block-owner-backend-selected-by-fdt.md`"
  - label: Amends
    target: "`docs/rfcs/RFC-0074-display-mode-authority-fwcfg.md` (display-mode authority leaves fw_cfg and the kernel), narrows `docs/rfcs/RFC-0017-device-mmio-access-model-v1.md` (device discovery) and `docs/rfcs/RFC-0089-*` (nxboot on real media)"
  - label: Related
    target: "`docs/rfcs/RFC-0085-kernel-owned-va-allocation.md`, `docs/rfcs/RFC-0093-*` (stage fence; unchanged), `docs/board/bpi-f3.md`, `docs/board/measurements/2026-09-22-stock-system/README.md` (the numbers this RFC is built on)"
---

# RFC-0098: Board support contract — the FDT is the one hardware truth, and the boot chain on hardware

> Status (migrated 2026-11-02): Done 2026-10-10 (Phases 0–5 proven on QEMU and on the board — Block 1 of the hardware fast track; the EDID read over DDC moved to the GPU lane by C7's 2026-10-10 amendment; seeded 2026-09-22, Block 1 P0)
>
> Last Updated (migrated 2026-11-02): 2026-10-10 (Block 1 closure: Phases 1, 3, 4, 5 ✅; C7 amended — the mode from the CEA timing until EDID lands with G)

## Status at a Glance

- **Phase 0 (FDT library, `nexus-fdt`, nxboot owns `/chosen`, the kernel reads the tree)**: ✅ 2026-09-22 — TASK-0244
- **Phase 1 (kernel platform from the FDT, PIE, init discovery, `/chosen`)**: ✅ 2026-10-10 — TASK-0245 ✅ 2026-09-22 (QEMU: every profile prints the platform, image and discovery markers; on the board the same markers are rungs of TASK-0327B's ladder, read from the boot trace — `KSELFTEST: platform from fdt ok`, `[PASS] board-headless` 2026-09-29); TASK-0245B (SoC clocks/resets/pinmux/power) Done 2026-10-09 — storage, display and USB through socd on the board, the GPU set and the per-class floor with G1 (RFC-0106)
- **Phase 2 (physical memory from the FDT, page-frame allocator)**: ✅ 2026-09-24 — TASK-0286 (M1): high half + direct map, frame pool, page-backed VMOs, `vmo_runs`, coherence in the device capability, user Zicbom, `DmaBuffer`, `mm_stats` (QEMU: every profile; the board's serial proof arrives with TASK-0327B once B1.6 boots it)
- **Phase 3 (one block owner, SDHCI, nxboot reader)**: ✅ 2026-10-10 — TASK-0246 P0 (measured) + P1 (a device's DMA reach in its capability; allocation within reach; `vmo_runs` in bus addresses) ✅ 2026-09-24; P2 (the SDHCI core, host-proven) ✅ 2026-09-25; P3 (the PCI ECAM device source) ✅ 2026-09-25; P4 (`blkd`, the boot disk from `/chosen`, socd first) ✅ 2026-09-25; P5 (`ci-os-sdhci` in `test-all`) ✅ 2026-09-26; TASK-0246B (nxboot's SDHCI reader) Done; **P6 ✅ on the board** (TASK-0246 Done 2026-10-09): the loader reads the eMMC at HS52, `blkd` drives it at HS400ES, the GPT and the system volume mount over it in every board boot since 2026-09-27
- **Phase 4 (boot chain: image head, fastboot, nxboot as FIT payload)**: ✅ 2026-10-10 (TASK-0260 and TASK-0260B Done; ADR-0066 Accepted) — TASK-0260 P0–P2 ✅
  2026-09-26 (our disk on the eMMC, written and read back exactly); TASK-0260B P0–P2 ✅
  2026-09-27 (the FIT; the board boots its eMMC through the vendor SPL and OpenSBI into nxboot,
  which verifies slot A and jumps to the kernel — read from the board's boot trace, RFC-0107);
  **TASK-0260B P3 ✅ 2026-09-29: the kernel boots the board into a living userspace** —
  `init: ready`, `blkd: backend ok (spacemit,k1-sdhci mode=hs400es …)`, `blkd: trace os ok`
  (the OS trace on the eMMC), bundlemgrd serving the system volume, the fleet `ready` to
  `stage: platform`. Four causes found by the LED ladder and the ring rescue, all hidden by
  QEMU: the timer re-armed through SBI while armed through `stimecmp`; `MAX_IRQ` as virt's 95;
  device blocks starting inside a page refused; no `sfence.vma` after a PTE change. Every
  bound now comes from the tree (`plic_ndev`, the timebase, the harts, the device windows).
- **Phase 5 (display controller scanout, mode authority = gpud)**: ✅ 2026-10-10 (TASK-0251 Done: the desktop at 1920x1080@60 on the board with USB input, the 1080p size sweep; the gate boot ran the `board-visible` ladder 46/46 with six of seven operator rungs, the clipboard rung accepted by the operator from its 2026-10-08 confirmation — TASK-0251 Closure; the EDID read and the CPU path's layer composite moved to the GPU lane — C7's 2026-10-09 amendment, TASK-0216 "Input from Block 1") — mode authority ✅
  2026-09-30 (TASK-0251 P1, C7): gpud decides the mode from the lane's request in the tree and
  the device's capability, owns the framebuffer and grants both to windowd; syscall 50 is
  deleted. The controller's scanout on the board: TASK-0251 P2/P3 (host half TASK-0250 P1/P2 ✅;
  the display set's glue ✅ 2026-09-30, TASK-0245B P3; first light — gpud's splash through the
  controller and the encoder — ✅ 2026-10-03 on the board, P2a step 1: `gpud: dc scanout ok
  (1920x1080@60 cea …)`, `board-visual: splash`; windowd's desktop, P2a step 2, ✅ 2026-10-04 on
  the board in its first cycle — one request loop over the virtio GPU and the controller, one
  CPU executor, the contiguous framebuffer for the controller, the splash held until the reveal
  and switched by `nexus_gfx::backend::dc::flip`; `[PASS] board-visible` with 24 rungs and
  `board-visual: desktop`, `docs/board/measurements/2026-10-04-desktop-path/`; open: the CPU
  path's picture at 1080p, the EDID form of the scanout line, P3's "real hardware: yes").

Definition: "Complete" = every phase's proof gates are green on QEMU **and** on the board
lane (`TASK-0327B`); the last QEMU-only literal is gone from the tree.

## Scope boundaries (anti-drift)

- **This RFC owns**: what the FDT must say, who writes `/chosen`, what the kernel/init/nxboot
  may read from it and from nowhere else, the position-independence of kernel and nxboot, the
  DMA-coherence rule, the block-owner rule, the display-mode authority, the boot chain on
  hardware, and the marker contract that proves each.
- **This RFC does NOT own**: the drivers' internals (SDHCI, DPU, GPU, USB — their ledgers),
  the memory object model beyond the page-frame allocator (RFC-0100, target picture M), the
  proof-lane mechanics on the board (`TASK-0327B`), firmware provenance policy (hardware rule 3
  in the order file), signed FIT / secure boot (a follow-up once nxboot rides the FIT).

### Relationship to tasks (single execution truth)

Each phase is one or two ledgers with their own stop conditions; this RFC links them and
records the contract they implement. Measurements that changed the contract are dated.

## Context

Every platform value in the tree is a QEMU-`virt` literal: CLINT `0x0200_0000`, PLIC
`0x0c00_0000`, UART `0x1000_0000`, the virtio-mmio window `0x1000_1000 × 8`, the goldfish RTC
`0x0010_1000`, `TICKS_PER_US = 10`, IRQ numbers derived from a virtio slot index, boot-mode and
display-mode read from QEMU's fw_cfg (syscalls 45/50, RFC-0074), physical memory as fixed
windows above `0x8000_0000`. nxboot passes the DTB pointer through untouched and nobody parses
one. Six of seven drivers are virtio.

The reference board (`docs/board/bpi-f3.md`) has none of those values: PLIC at
`0xe000_0000` with 159 sources, UART `spacemit,pxa-uart` at `0xd401_7000`, timebase 24 MHz,
Sstc, **RAM at physical 0** in two banks (0–2 GiB, 4–6 GiB), three SDHCI hosts, a display
controller with HDMI, a GPU, and DMA masters that are **not cache-coherent** (Zicbom/Svpbmt
present, the stock kernel bounces through swiotlb). Measured 2026-09-22 from the running stock
system, archived in `docs/board/measurements/2026-09-22-stock-system/`.

Two truths would be one too many. The device tree already exists on both machines — QEMU
generates one, the board's boot chain passes one — so the contract is: **the FDT is the one
hardware truth**, and everything that used to be a literal becomes a value read from it.

## Goals

1. No MMIO address, IRQ number, clock frequency, hart count or memory range in code outside
   the FDT parser and its direct consumers; a grep gate enforces it.
2. One binary each for kernel and nxboot, position-independent, booting QEMU `virt` and the
   board from the same source with no cfg.
3. The boot chain on hardware is ours from OpenSBI onward (ADR-0066): nxboot is the FIT
   payload, U-Boot is only the host-side flashing vehicle.
4. One block owner with a backend the FDT selects (ADR-0067); the GPT plane and every consumer
   above it are untouched.
5. The display mode has one authority — gpud, from EDID on the board (the CEA timing of the
   layout maximum until EDID lands with the GPU lane, C7 as amended 2026-10-10) and from the
   virtio display-info on QEMU — and the fw_cfg syscall path is deleted.
6. Every phase proves itself on QEMU first and then on the board with the SAME markers.

## Non-Goals

Runtime device hotplug or overlays; ACPI; a generic driver-binding framework (drivers are
services that read their node; init grants MMIO by compatible as today via RFC-0017);
per-board cfgs or feature flags; U-Boot interoperability beyond the fastboot flash path.

## Contract

### C1 — The FDT and its sources

- **QEMU `virt`**: the DTB QEMU generates (`-machine dumpdtb` is the golden for host tests).
- **Board**: `config/board/bpi-f3/board.dts`, OUR file, derived from the mainline SoC dts
  (GPL-2.0 OR MIT — used under MIT) and the measured facts; it contains only the nodes we
  consume. Compiled to a dtb by `dtc` at image-build time and carried inside the FIT
  (ADR-0066). The vendor kernel's tree is never copied into the repo.
- The DTB reaches the kernel in `a1` exactly as the previous stage handed it over; nxboot is
  the only stage that MODIFIES it, and only its `/chosen` node.

### C2 — `/chosen/nexus,*` is nxboot's, and only nxboot's

nxboot writes (in-place, with headroom reserved at FIT build time):

| Property | Meaning | Source on QEMU | Source on the board |
|---|---|---|---|
| `nexus,boot-mode` | `proof` / `interactive` — the kernel's marker folding (syscall 45) | fw_cfg `opt/org.open-nexus/selftest-mode` (read by nxboot ONLY) | absent (= proof, raw markers) |
| `nexus,boot-profile` | selftest/lane profile name | fw_cfg `opt/org.open-nexus/selftest-profile` (read by nxboot ONLY) | BSB target / default |
| `nexus,boot-slot` | `a` / `b`, the slot nxboot chose | its own selection (RFC-0089) | same |
| `nexus,display-mode` | a REQUEST (`WxH`), never the authority | fw_cfg `display-mode` | absent (EDID decides) |
| `nexus,boot-record` | the measured handoff record itself (60 bytes, ADR-0059 v1 layout) | nxboot | nxboot |
| `nexus,boot-disk` | the medium the boot volume was read from: a node path, or `<ECAM host path>/mmc@<dev>,<func>` for an SD host behind PCI (C5) | nxboot (the transport it read) | nxboot |
| `nexus,trace` | the boot trace's slot this boot writes: `"<slot's first LBA on the boot disk> <seq>"` (RFC-0107); absent when the disk has no `trace` partition | nxboot | nxboot |

The kernel's syscall 45 (`BOOT_MODE`) reads `/chosen`; every fw_cfg read in the kernel is
deleted (Phase 1). Syscall 50, the kernel's relay of the display-mode request, is deleted
(2026-09-30, C7): gpud reads the request from its own tree slot. Init and services read the FDT through a read-only VMO the kernel exposes (init: the
`VmoRo` alias the kernel injects at `nexus_abi::INIT_DEVICE_TREE_SLOT`; services: the same alias
pinned into their declared `NamedSlot::DeviceTree`), never through a syscall per value. Since
TASK-0245 P4 the harness reads its boot mode/profile there and init discovers virtio transports
and the RTC there (`init: devices from fdt ok (…)`, required in every profile).

### C3 — What the kernel derives, and how

| Value | FDT source | QEMU virt | Board |
|---|---|---|---|
| hart list, count, topology | `/cpus`, `cpu-map` | 4 (or `-smp`) | 8, two clusters |
| timebase | `/cpus/timebase-frequency` | 10 MHz | 24 MHz |
| timer | `riscv,isa-extensions` has `sstc` → `stimecmp`; else SBI TIME | SBI (or Sstc with `-cpu max`) | Sstc |
| IPI | SBI IPI extension (both) | | |
| PLIC | compatible `riscv,plic0` / `sifive,plic-1.0.0` / `spacemit,k1-plic`: `reg`, `riscv,ndev`, `interrupts-extended` → S-mode context per hart | `0x0c00_0000`, 53 sources | `0xe000_0000`, 159 sources |
| console | `/chosen/stdout-path` → node: `ns16550a` (1-byte stride) or `spacemit,pxa-uart` / `intel,xscale-uart` / `snps,dw-apb-uart` (4-byte stride) | `0x1000_0000` | `0xd401_7000` |
| memory | every `/memory@*` `reg`, minus `/reserved-memory` and the kernel's own image | one bank at `0x8000_0000` | two banks at `0x0` and `0x1_0000_0000` |
| devices for init | every node with a `compatible` init knows (virtio-mmio by `device_id`, SDHCI, DPU/HDMI, USB, GMAC, GPU, RTC) with `reg` + `interrupts`; the PLIC line travels INSIDE the device capability (`cap_query` → `irq`), no driver derives it from an address | `virtio,mmio` nodes, `google,goldfish-rtc` | the SoC nodes |

CLINT MMIO is never touched from S-mode. The kernel and nxboot are linked position-independent
and relocate themselves on entry (`R_RISCV_RELATIVE`); the load address comes from the FIT
(board) or QEMU's `-kernel` placement — no link-time machine constant.

**Amended 2026-09-24 (TASK-0246 P0): a PCI host bridge is a device source.** Measured
(`docs/board/measurements/2026-09-24-emmc-sdhci`): QEMU's only SD host on `virt` is
`sdhci-pci` behind `pci-host-ecam-generic`, and nothing before the OS assigns its BAR. A
`pci-host-ecam-generic` node is enumerated like a list of nodes: its buses read through ECAM,
every function's memory BARs sized and assigned lowest-first from the node's 32-bit memory range
(a 64-bit BAR from the 64-bit range), memory decode and bus mastering enabled, INTx routed
through the node's `interrupt-map` to the PLIC line. The result is the same `DeviceMmio`
capability (window, line; coherence and DMA reach from the host node) and the same grant by
class. ONE pure, host-tested planner does it for nxboot and init, so both see one assignment.
The board's PCIe (a DesignWare host with link training) is a driver of its own later; this is
the generic ECAM host only.

**Implemented 2026-09-25 (TASK-0246 P3), with two tightenings.** `source/libs/nexus-pci` reads
the host (`PciHost`: the ECAM window, the bus range, the windows from `ranges` in CPU
addresses, the INTx routes from `interrupt-map` under its mask, and the coherence and DMA reach
the functions inherit). `plan` walks the root bus through `ConfigSpace` and records every
function. It sizes each memory BAR with decoding off and places it largest first at the lowest
aligned address of its window; a 64-bit BAR goes to the 64-bit window and falls back below
4 GiB. It turns memory decoding on and routes each pin. The first tightening: every BAR spans
at least one page of its own, so a capability for one function never reaches another's
registers (QEMU's SD host decodes 256 bytes and gets a page). The second: bus mastering is
never turned on by the plan, only for the function a DMA driver is granted, at the grant
(`enable_bus_master`) — deny by default. Host bridges keep their decoding and PCI-to-PCI
bridges are recorded, not crossed; I/O BARs are refused (no port space is driven). init maps
each host's root-bus configuration space through a capability of its own, plans it and names
what it found: `init: devices from pci ok (hosts=… functions=… sd=…)`, required in every
profile. With QEMU's `sdhci-pci` attached it reads
`sd=00:01.0 bar=0x40000000 irq=33 caps=0x057834b4`: the capability register came through the
placed BAR, so the function decodes where the plan put it.

### C4 — Physical memory (Phase 2 = M1 of target picture M)

The page-frame allocator owns every `/memory` bank not reserved; the fixed windows
(`USER_VMO_ARENA_*`, `KERNEL_PAGE_POOL_*`) and `VmoPool` are deleted. A VMO becomes a page-backed
object with a backing kind; `contiguous-DMA` is the kind DMA masters get. **Coherence rule
(corrected 2026-09-24, TASK-0286 P4b — see below):** a device is non-coherent when its node or
an ancestor bus carries `dma-noncoherent`; `DmaBuffer` performs Zicbom maintenance around every
transfer for such a device; QEMU virt is coherent and the same code path is a no-op there.

**Amended 2026-09-22 (TASK-0286 P0): the kernel lives in the high half.** Measured: the kernel
identity-maps everything it owns as GLOBAL pages, and RAM starts at physical 0 on the board — an
identity-mapped kernel and its frames would sit inside the user VA range. Contract: a direct map
`KVA = PHYS_OFFSET + PA` (`PHYS_OFFSET = 0xffff_ffc0_0000_0000`, the Sv39 kernel half) of every
bank and every device window; the kernel image, the page tables, the frames and the tree are
reached through it and nothing kernel-owned lies below it; "user address" means
`va < KERNEL_VA_BASE`. The boot switch (fixups at the load PA → early platform at PA → a boot
table of 1 GiB pages → SATP → the high half → fixups again with the high base) is part of the
kernel's own entry, on QEMU and on the board alike; `phys_to_virt`/`virt_to_phys` are the one
seam. RFC-0085's user window is unchanged. **Implemented 2026-09-23 (TASK-0286 P2):** `phys.rs`
(seam + boot table, host-tested), the two-phase entry in `neuron-boot`, the secondary stub's
switch, `kernel_layout.rs` over banks + windows, the identity map deleted; `KINIT: kernel high
half (base=0xffffffc0…)` on every boot. **Implemented 2026-09-23 (TASK-0286 P3a):** the VMO is
a page-backed object (`mm/vmo.rs`: `Anon`, `Contiguous`, `Fixed`); `sys_vmo_create` takes the
kind in arg 2 (bit 0 = one physically contiguous block, `nexus_abi::vmo_create_contiguous`);
`cap_query` reports a physical base only for a one-run object. `VmoPool` and the arena are gone.
**2026-09-23 (P3b):** the last fixed windows (init loader pages, spawn stacks, the bootstrap
identity VMO) are frames; `scripts/check-no-fixed-windows.sh` keeps it so; the machine memory
is a lane knob (`QEMU_MEM`).

**Amended 2026-09-24 (TASK-0286 P4a): one door for a physical address.** Measured: seven DMA
consumers learned a VMO's physical base through `cap_query`, and gpud's resource backings,
windowd's framebuffer (1280 × 9600 × 4 = 49 MiB, a 64 MiB block) and app-host's surfaces were
contiguous only because `cap_query` can name one run — the virtio-gpu backing is a
scatter-gather list, and no device ever reads an app surface (windowd copies it with
`vmo_read`). Contract: a physical address leaves the kernel only through **`vmo_runs`
(syscall 60)** — `(slot, offset, len, out, max)` writes the `(pa, len)` runs that cover the
byte range of a writable `Vmo` the caller holds with MAP, physically adjacent runs merged, at
most `max ≤ 256` per call, all or nothing (a range that needs more runs is refused, never
truncated). Authority: the caller holds a device capability (`DeviceMmio`) — a physical
address is good for nothing but programming a bus master, so a task without a device has none
to learn — and a read-only alias never yields one (a device could write through the address).
`cap_query` reports a base only for `DeviceMmio` (its register window); for a VMO it reports
0. `contiguous-DMA` stays the kind for memory a device addresses by ONE base (virtio queues,
command and response pools, request buffers); memory a device reads through a list is `Anon`.

**Amended 2026-09-24 (TASK-0286 P4b): coherence travels with the device.** Measured: the rule
as first written ("a node without `dma-coherent` is non-coherent") is backwards for RISC-V — the
binding's default is coherent and a non-coherent master is marked `dma-noncoherent` (the
mainline K1 tree puts it on its `soc` bus; QEMU virt's tree carries neither property, so the
first rule would have made every virtio device non-coherent). Contract: init reads the property
walking from the device node up to the root (`nexus_fdt::Node::dma_coherent`: the nearest
`dma-noncoherent` or `dma-coherent` decides, none means coherent) and mints it INTO the device
capability (`device_cap_create` arg 4 bit 0; any other bit is refused), exactly like the
interrupt line; `cap_query` reports it (`flags` bit 0) together with the harts' cache-block
size (`cache_block`, the tree's `riscv,cbom-block-size` when the ISA lists `zicbom`, else 0) —
the query grows from 24 to 32 bytes. User-mode Zicbom is the right of a **non-coherent** device's
capability, per process (ADR-0079, amended 2026-10-23 — it was every task's on every hart, a
Flush+Reload primitive against any page two tasks share): harts boot with it off; a process
holding such a capability is granted it at its first `cbo` (the trap retries with
`senvcfg.CBCFE = 1` and `senvcfg.CBIE = 01`, so `cbo.inval` executes as a flush — a driver can
write back and drop its own lines but never discard data); every address-space switch sets the
bits from the space; any other process's `cbo` kills that process. Maintenance is the driver's, through one type: `DmaBuffer`
(`nexus-driverkit`) owns a mapped DMA object (`nexus_abi::DmaVmo`) and moves between CPU-owned
and device-owned by value — `for_device(dir)` cleans (to the device) or flushes (from or both
ways), `for_cpu()` flushes what the device may have written; the CPU cannot touch the bytes
while the device owns them (a compile-time guarantee). A non-coherent device on a machine
without Zicbom is refused (`DmaCoherence::Unmaintainable`); non-cacheable mappings through
Svpbmt are the fallback M-track work if a board ever needs it. The firmware must enable the
same bits for S-mode (`menvcfg`); OpenSBI ≥ 1.3 does — measured on the board in B1.6.

**Amended 2026-09-24 (TASK-0286 P5): what memory is used, and when it ran out.** The frame
pool, the page tables, the VMO table and every address space's region table already hold the
truth; the accounting is a read of them, never a second set of counters. **`mm_stats`
(syscall 61)** answers a fixed, versioned record (`version`, then 64-bit fields: banks, total,
free, reserved, excluded, allocs, frees, exhausted, page-table frames, live objects, their
bytes, their contiguous-DMA bytes, and the caller's own resident bytes and DMA bytes — the
Vmo- and kernel-placed regions of its address space) into a caller buffer of at least the
record's size; a shorter buffer is refused. It needs no authority because it reveals nothing
about another task; another task's residency is the OOM handoff's (M4, TASK-0287) and comes
with its own capability there. `KSELFTEST: mm frames (…)` prints the same record plus the
address-space summary (`spaces`, `rss_sum`, `rss_max`) at the ladder's late fence. **Exhaustion
is an event (RFC-0087 §1):** the defined moment is a request the pool cannot satisfy at all —
an anonymous object that falls back to smaller blocks is not exhausted, and the allocator takes
that fallback internally (`alloc_at_most`) so neither the counter nor the log sees it; the line
`MM: frames exhausted (…) event=exhaust.v1 resource=frames action=refused` is printed on the
1st, 2nd, 4th, 8th … occurrence (bounded under a storm, never silent), the counter holds all.

**Amended 2026-09-24 (TASK-0246 P0): DMA reach travels with the device.** Measured: the K1's
storage masters (the SDHCI hosts, the DWC3) sit on a `storage-bus` whose `dma-ranges` maps only
`[0, 2 GiB)` — the board's second bank at 4 GiB is out of their reach — while the camera, dma,
multimedia, network and PCIe buses TRANSLATE (bus `0x8000_0000…` → CPU `0x1_0000_0000…`). A
DMA buffer lands in reach today only because the pool fills bank 0 first: correct by luck, and
silent corruption once bank 0 is full. Contract: the tree says it (`board.dts` carries the
buses and their `dma-ranges` for every node it has); init reads a device's ranges walking up
from its node (no `dma-ranges` anywhere above means the identity over all memory) and mints them
into the device capability next to the line and the coherence — with more attributes than
argument registers, `device_cap_create` takes a versioned descriptor. A VMO made FOR a device
is allocated within its reach, and `vmo_runs` names the device it answers for: the runs come
back in that device's BUS addresses, a run outside its reach is refused (never truncated, never
silently wrong), and the caller must hold THAT device's capability (tighter than P4a's "any
device"). Amended 2026-12-22 (RFC-0134): holding it is not enough; the caller's process must have
claimed the device after its own reset (`device_claim`).

**Implemented 2026-09-24 (TASK-0246 P1).** The board tree carries the measured buses:
`storage-bus` (the three SD hosts, the DWC3, an EHCI host and the USB device controller) with
`dma-ranges` = the identity over `[0, 2 GiB)`; `network-bus` (the two GMACs) and
`multimedia-bus` (the display controller, the GPU) with that identity plus the translated
window bus `0x8000_0000` → CPU `0x1_0000_0000` (2 GiB and 14 GiB). `nexus_fdt::Node::dma_reach`
composes the ranges of every level above a node (an absent `dma-ranges` ends the walk, an
empty one is the identity, more than four windows is a malformed tree), and `Node::reg`
translates through every level, not one. The descriptor is `nexus_abi::DeviceDesc` v1 — 128
bytes, little endian: `version`, `flags` (bit 0 = `dma-noncoherent`), `base`, `len`, `irq`,
`dma_count`, four `(bus, cpu, size)` windows, unused ones zero, no window = all memory,
identity; `device_cap_create(desc_ptr, desc_len, slot)` decodes it deny-by-default (length,
version, unknown flag, unaligned or empty register window, a line the controller cannot have,
an empty, overflowing or overlapping window in CPU or bus space, a non-zero unused slot) and
the kernel keeps ONE immutable record per register window (`mm/devices.rs`, 64 records): the
same description again names the same record (init probes a window, then grants it), a
different one is refused (`EBUSY`); the capability names the record (`DeviceMmio { .., dev }`).
`vmo_create(slot, len, flags, device)` takes the device slot (`usize::MAX` = none): the frames
of an object made for a device come from inside its windows (the allocator's `alloc_within`,
first-fit per window in CPU order, a straddling free block carved, host-proven by a proptest),
and a contiguous object without a device is refused — the kernel rule replaces P4a's path gate
`dma-contiguous`, which is deleted. `vmo_runs(vmo, device, offset, len, out, max)` answers in
the device's bus addresses and refuses a byte outside its reach whole. Every driver makes its
DMA memory for its device (virtio-blk, -net, -rng, -input, gpud's queues and the backings it
reads). Consequence for Phase 5: memory another service allocates for a device to read —
windowd's framebuffer for the display controller — must be made FOR that device; TASK-0250
decides who holds the display controller's capability when the allocation happens. Proof:
`KSELFTEST: vmo reach ok (…)` (a synthetic device whose one translated window is the top of
the first bank) and `KSELFTEST: vmo runs ok (runs=… deny=4)`.

### C5 — Storage (Phase 3, ADR-0067)

`virtioblkd` becomes `blkd`: the ONE block owner, one GPT disk, partition-scoped `blockproto`;
its `BlockDevice` backend is chosen by the FDT node it is granted (`virtio,mmio` with
`device_id 2`, or `spacemit,k1-sdhci` — corrected 2026-09-24, see below). nxboot carries the same two readers. The GPT layout
SSOT (`userspace/storage/src/layout.rs`) gains the boot-ROM head partitions on the board.

**Amended 2026-09-24 (TASK-0246 P0, measured):** the board tree's compatible is the mainline
`spacemit,k1-sdhci` (the vendor tree's `spacemit,k1-x-sdhci` is not ours); on QEMU the SDHCI
backend is reached through the PCI source (C3: class `0805`, `sdhci-pci`) — one `sdhci` driver
for both, a K1 layer (vendor registers, HS400 enhanced strobe) over the standard core. **The disk
is the medium the boot came from:** nxboot writes `/chosen/nexus,boot-disk` (the node path, or
the PCI function behind a host node) for the device it read the boot volume from, and init
grants exactly that one to `blkd` — the board carries three SD hosts and a stock SD card, and a
choice by address order would be a guess. The operating point is reached without tuning: HS52
(8 bit, SDR), then HS400 enhanced strobe (PHY DLL lock) — the stock system's own mode; ADMA2
32-bit (the host's and the bus's limit). nxboot initialises the card itself (it trusts no
predecessor's controller state), with the same core in PIO mode.

**Implemented 2026-09-25 (TASK-0246 P2): the driver core, host-proven.**
`source/drivers/storage/sdhci` is the standard core plus the K1 layer over `nexus_hal::Bus`.
The mode is chosen by rule: HS400 enhanced strobe in JEDEC order (HS, 8-bit DDR with strobe,
HS400, the host's strobe and DLL), else HS52 on the widest bus, else legacy. The final bus is
verified by reading the EXT_CSD again, and a failed HS400ES falls back to HS52 with its reason
reported. Sector-addressed cards only, the volatile cache kept off, CMD23 + CMD18/25, ADMA2
through `DmaBuffer`, PIO for nxboot. It is proven against a behavioural controller and eMMC
model with an exact non-coherent cache; the QEMU lane (P5) and the board (P6) follow.

**Implemented 2026-09-25 (TASK-0246 P4a): the name.** The block owner is `blkd` in the
service id, slot table, policy row and markers (`blkd: gpt ok (parts=7)`); its partition gate
is a pure module proven over the whole sender × partition × op matrix on the host, and a gate
in `just check` keeps the retired name out of everything but dated records. The backend is
still virtio-blk; P4b chooses it by the device init grants.

**Implemented 2026-09-25 (TASK-0246 P4b): the boot disk.** The record is an absolute path —
a node, or a function on the root bus of an ECAM host named the Open Firmware way as that
host's child, `<generic name>@<device>,<function>` in canonical lower-case hex
(`/soc/pci@30000000/mmc@1,0`); the generic name is the kind, so every stage reads one kind from
one record. Three kinds: `virtio,mmio` (device id 2 checked by whoever maps it), the K1's
`spacemit,k1-sdhci`, and `mmc` behind PCI (class 0805). One codec (`storage::boot_disk`) for
the writer (nxboot) and both readers; malformed records are refused by name, never repaired.
init resolves the record, asks policyd for the kind's class (`device.mmio.blk`,
`device.mmio.mmc` — both granted to `blkd` alone), gives a PCI function bus mastering after
its grant, and makes the grant while only policyd runs, so the owner starts with its disk in
place and waits for nothing. `blkd` reads the same record from its read-only tree, refuses a
grant whose window is not the recorded disk's, and runs the backend the kind needs. Without
a record (`record=none`) the lowest virtio disk is granted and said so — since ADR-0081 a
diagnostic only, as the loader is in every chain. The SDHCI backend's glue runs first in the
P5 lane.

**Implemented 2026-09-25 (TASK-0246 P4c): the node before the controller.** socd (RFC-0106)
runs in the core plane before the disk is granted, on declared slots only — its server pair,
its route to policyd and its reply inbox are pinned before it runs, so it serves while init's
responder does not answer yet. `blkd` asks it (`nexus_ipc::socd`, its own declared route) to
bring the recorded disk's node up before it touches the controller — `NOT_NEEDED` on QEMU virt,
the power domain, resets and clocks on the board (the eMMC binds no pads) — and, for the K1 layer, for the `io`
clock's rate, the base clock the host's capability register does not name. A function behind
PCI has no node of its own and asks nothing.

**Implemented 2026-09-25 (TASK-0246B P1): the loader's reader.** nxboot finds the boot disk by
one rule — candidates in a fixed order (virtio block transports by address, SD hosts in the tree
that may hold an eMMC by address, SD hosts behind each ECAM host in the planner's order), the
first that opens and carries a valid BSB wins, every one skipped is named — and reads and writes
it through the same SDHCI core the OS runs, in PIO (`Card::read_pio`, `Card::write_pio`: the A/B
trial writes the BSB before the load), initialising the card itself. It plans QEMU's ECAM host
with the planner init runs (`nexus-pci`), so both stages see one assignment, and records the
disk (`/soc/pci@30000000/mmc@1,0` on QEMU). A manual QEMU boot with only `sdhci-pci` + `emmc`
reaches the whole storage stack over the SDHCI backend; the lane is TASK-0246 P5.

**Implemented 2026-09-26 (TASK-0246 P5): the lane.** `just ci-os-sdhci` (in `test-all`) boots
QEMU with `sdhci-pci` (spec 3.00, 8-bit) + `emmc` and no virtio disk, and requires the whole
chain: the SD host found behind the ECAM host, the loader's record, init's grant with bus
mastering, `blkd: backend ok (kind=sdhci-pci … mode=hs52 bus=8 …)`, then the full ladder over
it. The standard core is proven on a real controller model; the K1 layer waits for the board.

**Implemented 2026-09-26 (TASK-0246B P2): the board path.** "May hold an eMMC" is the standard
flag: a host the tree marks `no-mmc` may not. The board tree marks what each SD host may carry
as the stock system's live tree does (measured): the microSD slot `no-mmc` + `no-sdio`, the
SDIO WiFi host `no-mmc` + `no-sd`, the eMMC host `no-sd` + `no-sdio` with its HS400ES
capability. A K1 host marked `no-mmc` is no disk kind (`storage::boot_disk::Kind::of_node`), so
neither the loader's rule nor a record names it; on the board the eMMC host is the only SD
candidate. Before the loader opens it, it brings the host's node up and reads its `io` clock
with the node operations `socd` answers with (`nexus_soc::bring_up`, `nexus_soc::clock_rate`;
RFC-0106's loader clause). Host-proven against the golden tree, the measured register state and
the K1 machine; the board proves it in TASK-0246 P6.

### C6 — Boot chain (Phase 4, ADR-0066)

Boot ROM → vendor SPL (DDR) → OpenSBI (`fw_dynamic`) → **nxboot** as the FIT's `uboot`-slot
image → kernel. `nx image` builds ONE image with the head (`bootinfo`, `fsbl`, `env` placeholder,
`opensbi`, the FIT) and our volumes; `fastboot` is the flasher protocol (TASK-0327). The FIT is
built by `scripts/build-fit.sh` (`mkimage`) from OpenSBI + nxboot + our dtb.

**Amended 2026-09-26 (TASK-0260 P0, measured — `docs/board/measurements/2026-09-26-boot-medium/`):**
the disk the board boots is OURS byte for byte. Sector 0 carries a protective MBR, without which
the SPL sees no GPT. The GPT's backup lies at the device's last sector. The vendor flash
vehicle's `flash gpt` builds a GPT of its own from a JSON (every partition basic data, no raw
path), so it never writes the disk's GPT.

**Amended again 2026-09-26 (TASK-0260 P2, from the vendor's U-Boot source, then written and read
back):** the eMMC boots from its **boot0** hardware partition — the boot-ROM header at 0, the SPL
at `0x200` — and the SPL loads `opensbi` and `uboot` from the user area **by name**. So the user
area's head is GPT partitions 1–2 (`opensbi`, `uboot`; the FIT sits in `uboot`), sector 0 holds
the protective MBR alone, and `nx image` builds boot0 next to the disk. P0's sector-0 header and
user-area `fsbl`/`env` were the SD card's form. The flash path declares every region — the user
area in chunks, the backup GPT, boot0 — as a raw partition in the vehicle's environment (64-bit
block addresses; its JSON regions compute offsets in 32 bits), writes it, and reads it back from
the stock system: done on the desk board, every region exact.

**Amended 2026-09-27 (TASK-0260B P0–P2, measured on the desk board —
`docs/board/measurements/2026-09-27-first-emmc-boot/`):**

- **The FIT holds nxboot and our tree only.** OpenSBI stays in `opensbi`; the "OpenSBI +
  nxboot + our dtb" above named the chain.
- **The payload is nxboot padded to its whole footprint.** The SPL places the tree right after
  the payload's bytes and grows it there, and so does OpenSBI. Measured: the tree reached `a1`
  at `0x268000` = `0x200000` + nxboot's 416 KiB footprint.
- **The board tree is also the firmware's tree.** The SPL hands it to the pinned OpenSBI, so
  it carries what that firmware reads:
  - the CLINT names every hart's machine software and timer interrupt. Without that list,
    OpenSBI's timer serves no hart and it stops silently before nxboot: the first attempt.
  - the console carries the compatible the firmware's driver matches.
  A host test on the board golden holds both, and `just board-goldens` keeps the golden
  byte-equal to `board.dts`.
- **Measured:** boot ROM → SPL → OpenSBI → nxboot, which found the eMMC, verified slot A and
  jumped to the kernel. The board's boot trace kept every line
  (`nxboot: platform=bananapi,bpi-f3 tree=0x268000 …` → `nxboot: jump slot=a base=0x400000`).

### C7 — Display mode (Phase 5)

gpud is the authority: on the board it reads EDID over the HDMI encoder's DDC and picks the
highest mode the controller supports (1920×1080@60 on this SoC); on QEMU it uses
`ctrl_query_display_info`. windowd asks gpud (the existing handshake, RFC-0093); syscall 50
is deleted; RFC-0074's authority statement is amended to point here.
`/chosen/nexus,display-mode` remains a request a lane can make on QEMU.

**Amended 2026-09-30 (TASK-0251 P1 — built, QEMU-proven):**

- **The request.** It travels launcher → fw_cfg (`opt/org.open-nexus/display-mode`, read by
  nxboot only — the key stays, it is the lane's transport) → `/chosen/nexus,display-mode` →
  gpud, which holds its own read-only tree slot (`NamedSlot::DeviceTree`,
  `slots::gpud::DEVICE_TREE`) and parses it with `nexus_display_proto::parse_display_request`.
  Nobody else reads it; the kernel holds no display policy.
- **The decision.** `resolve_display_mode_sourced(request, device, LAYOUT_MAX)`: the request
  wins (race-free — a QEMU window may report its unrealized default), else the device's
  capability, else the layout maximum; gpud names it: `gpud: display mode WxH (request|device|
  maximum)`.
- **The memory.** The shared framebuffer is gpud's: made at the first grant FOR its device
  (`vmo_create_for`; the display controller takes the contiguous kind with its driver), kept
  for gpud's lifetime. windowd receives the mode and a clone of the object in ONE answer
  (RFC-0093 §5 as amended: `OP_FRAMEBUFFER_REQUEST`), builds its compositor at that mode and
  attaches without a cap. windowd allocates no framebuffer (`check-display-ssot.sh` rule 7).
- **The pointer space.** inputd asks windowd once (`OP_GET_DISPLAY_SPACE`) over its declared
  reply inbox — windowd's hit-test space is gpud's mode.
- **No display.** A stack without gpud (no display device: the board until TASK-0251 P2)
  is named — `windowd: display none (…)` — and runs display-less at the layout maximum.

**Amended 2026-10-03 (TASK-0251 P2a step 1 — first light, built):**

- **The display plane.** init grants the tree's display controller and its HDMI encoder to
  gpud as two windows of the class `device.mmio.display` (policy-checked, `slots::gpud::
  DISPLAY_CONTROLLER` / `DISPLAY_ENCODER`; the encoder's block at its node's in-page offset);
  a tree without the pair is named `init: display plane none (…)` and the GPU's window is the
  plane. gpud chooses its path by what it was granted.
- **The glue.** gpud asks socd for both nodes (RFC-0106: domain 7, `hdmi_reset`, `hmclk` at the
  demanded 491.52 MHz) over its declared route and reply inbox before it touches a register.
- **The memory.** The board's framebuffer is ONE contiguous block made for the controller
  (`DmaVmo::contiguous`: inside its reach — both banks; the bus address is the kernel's
  answer), holding the whole shared layout; the controller scans the display plane's rows.
  The controller does not snoop: the CPU's writes are cleaned out (Zicbom, the capability's
  block size) before it reads them.
- **The mode until EDID (P2b).** The decision as above (request, else the layout maximum),
  driven with the standard CEA timing of that size; the encoder runs its MEASURED sequence for
  that pixel clock (an unmeasured clock is refused).
- **The proof.** `gpud: dc scanout ok (WxH@Hz cea …)` only once the output's line counter
  moved; the boot splash on the monitor is an operator ack (`board-visual: splash`). windowd's
  desktop on this path is step 2; until then gpud refuses the framebuffer request by name.

**Amended 2026-10-10 (Block 1 closure — EDID moves to the GPU lane):**

- **The mode on the board** stays the decision above, driven with the standard CEA timing:
  1920x1080@60 (VIC 16), the layout maximum, which the desk monitor's EDID offers (measured
  2026-09-29 on the stock system, TASK-0251 D0). The scanout line names its source honestly —
  `gpud: dc scanout ok (1920x1080@60 cea …)` — and Block 1's gate (D5) is that line plus the
  desktop on the monitor, judged by the `board-visible` profile (closed 2026-10-10: the ladder
  46/46, six of seven operator rungs on the gate boot, the clipboard rung accepted by the operator
  from its 2026-10-08 confirmation — TASK-0251 Closure).
- **EDID over DDC** (the encoder's DDC pads through socd, the read, `pick_mode` from
  `nexus_gfx::backend::dc`, host-proven since TASK-0250) lands with the GPU lane's display chain
  (TASK-0216, "Input from Block 1"); its line is `gpud: dc scanout ok (WxH@Hz edid …)`. Until
  then a monitor without 1080p60 is not supported on the board — stated, not guessed.

### C8 — Proof markers (contracts; registered in the proof manifest)

| Marker | Proves | Phase |
|---|---|---|
| `KSELFTEST: platform from fdt ok (uart=… plic=… tb=…Hz harts=…)` | every platform value came from the dtb | 1 |
| `KSELFTEST: mm frames (banks=… total=… free=…)` | the allocator owns the FDT's memory | 2 |
| `KSELFTEST: vmo runs ok (runs=… deny=4)` | an address leaves the kernel only through `vmo_runs`, only to the holder of the named device, never for a read-only alias or past the object | 2 |
| `KSELFTEST: vmo reach ok (window=… bus=… runs=… deny=2)` | an object made for a device lies in its DMA reach and its runs come back in the device's bus addresses; out of reach and contiguous-without-device are refused | 2 |
| `SELFTEST: dma buffer ok (device=… block=… runs=…)` | the device capability carries its coherence; user-mode Zicbom runs through a `DmaBuffer` with every byte intact. (Removed 2026-12-22, RFC-0134: the harness drives no device, so it can claim none and name none memory; the contract is proven by `drivers/dma-model`'s suites and the drivers' ready lines) | 2 |
| `init: devices from pci ok (hosts=… functions=… sd=…)` | every ECAM host of the tree planned by the shared planner; the SD host's BAR decodes where it was placed | 3 |
| `blkd: backend=<compatible> …` | the block owner bound the FDT-selected device | 3 |
| `nxboot: platform=<root compatible> tree=0x<a1> size=<bytes>` | nxboot ran — on the board as the FIT payload — and parsed the tree that reached `a1`; the line says where that tree lies (R1). The loader's first line, as soon as it has a console, so it is also the first line of the boot trace (RFC-0107). (Amended 2026-09-27, TASK-0260B: the slot, first planned on this line, is only known after the BSB and is on `nxboot: jump slot=<s>`.) | 4 |
| `gpud: dc scanout ok (WxH@Hz cea …)` + `windowd: desktop revealed` | the first picture — `edid` in place of `cea` once EDID lands with the GPU lane (C7, amended 2026-10-10) | 5 |

Gate scripts: `scripts/check-no-platform-literals.sh` (Phase 1), `scripts/check-no-fixed-windows.sh`
(Phase 2). Board lane: `TASK-0327B`.

## Security considerations

- The FDT is TRUSTED input from the boot chain (as the kernel image itself is); it is still
  parsed with bounds on every offset and length — a malformed tree is a boot failure with a
  message, never a wild read. No `unwrap` in the parser; host tests include truncated and
  corrupt trees (`test_reject_*`).
- Only nxboot writes `/chosen/nexus,*`; the kernel treats a missing property as "absent",
  never as a default profile that enables anything.
- MMIO grants stay deny-by-default per class (RFC-0017 + policyd); the FDT adds discovery,
  not authority.
- Firmware blobs reach the image only through the provenance gate (order file, rule 3).

## Alternatives considered

- **A board cfg / feature flag per platform** — rejected: two binaries, two truths, and the
  QEMU lane would stop proving the board path.
- **Keep fw_cfg for QEMU-only knobs** — rejected: nxboot re-expresses fw_cfg in `/chosen`,
  so the kernel has ONE reader; the lanes keep their knobs.
- **Keep the vendor U-Boot and chainload nxboot** — rejected (ADR-0066): two loaders, U-Boot's
  environment as a second truth, and a stage we do not build or verify.
- **Fixed memory windows relocated by the FDT** — rejected: an interim; the page-frame
  allocator is the end state and RAM at 0 in two banks needs it anyway.
