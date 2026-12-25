<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0116: chip firmware, register tables and derived chip code each have one place, a digest and a notice

- Status: Proposed (TASK-0248 P1, 2026-12-23)
- Date: 2026-12-23
- Links:
  - Tasks: `tasks/TASK-0248-bringup-rv-virt-v1_2a-host-virtio-net-dhcp-stub-loopback-deterministic.md`
  - Pattern: `resources/firmware/gpu/` (image, licence, provenance row)
  - Decision source: `build/agents/arch-wlan-n1-2026-12-23.md` D8

## Context

The WiFi chip needs three things we do not write ourselves: a firmware image, about 23,000 lines of
register tables, and knowledge of the bring-up that exists in an openly licensed driver of the chip
family (dual-licensed, GPL-2.0 or BSD-3-Clause; the operator chose BSD-3-Clause, 2026-12-23). Each
has its own terms, and each must stay recognisable as not ours.

## Decision

- **Firmware**: `resources/firmware/wlan/`, the public image unmodified, its licence beside it, one
  provenance row (file, function, size, sha256, version, source tree and commit, terms). The driver
  loads an image only through one function that checks its digest against the list and its header
  against the chip.
- **Tables are data**: a host tool converts the source's arrays at a pinned commit into binary
  sections in the chip crate, with the source commit and both digests recorded. No table is Rust
  source.
- **Derived code is one crate**, `source/drivers/net/wifid/chip`, licensed BSD-3-Clause. Every file
  keeps the original copyright lines, names the file and commit it derives from, and adds our line
  for the changes. The licence text ships in the tree and in the distribution's notices.
- **Everything else of the driver is ours** and Apache-2.0: the service, its bus binding, the
  station library.
- **An image without a known licence never enters the tree.**

## Consequences

- The copyright line in a derived file names its holder. The licence requires it; the rule against
  company names is about our own prose.
- A new firmware version is a reviewed change of a digest, never a file swapped in place.
- Whoever ships a device can list every byte that is not ours from two README files.

## Alternatives

- **Tables as Rust source**: 23,000 lines nobody reviews, in every search and every build.
- **Derived code spread through the driver**: the notice would have to follow each function.
- **The image from the stock system's driver module**: its terms are unknown.
