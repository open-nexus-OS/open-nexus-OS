<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The board WiFi chip's firmware (TASK-0248 P1, ADR-0116)

The published, redistributable firmware for the board's WiFi chip, unmodified, with its licence.
The driver loads one image out of this container, and only through the chip crate's admit function:
the image's digest is on the list and its header fits the chip. The blob is never disassembled (the
licence forbids it) and never patched; `scripts/check-firmware-provenance.sh` (in `just check`)
holds it to the hash named here.

| | |
|---|---|
| File | `rtw8852b_fw-2.bin` |
| For | the chip whose SDIO function reads vendor `0x024c`, device `0xb852`, cut B |
| Size | 1 594 394 bytes |
| sha256 | `0b8b054e2e4ac0a5643bb13ad4618d0f1f369a02720602afb9ff0c8ec987aaba` |
| Version | 0.29.29.19 (the tree's commit message; the same in the image's header) |
| Source | the kernel project's firmware tree, commit `c8cfb34c05799b4a320003379b328cc2b85ce771` (2026-11-09), path `rtw89/rtw8852b_fw-2.bin`; its `WHENCE` names the file as redistributable |
| Licence | `LICENSE` beside it (at the same commit `LICENSES/LICENCE.rtlwifi_firmware.txt`): redistribution and use in binary form without modification; the copyright notice and disclaimer reproduced in the distribution's documentation; no endorsement; no reverse engineering, decompilation or disassembly; a limited patent licence for the software alone or with an OSI-approved operating system (this project is Apache-2.0) |
| Measured | it runs on this chip over SDIO: its 161 full packets seen on the bus, ready 62 ms after the download, scan and join (`docs/board/measurements/2026-12-23-wifi-public-firmware/`) |
| Not this | the image inside the stock system's driver module: its licence is unknown and it is not in this tree |

## The image the driver loads

The container holds one image per chip cut and purpose behind a table of 16-byte rows. The driver
takes the row for cut 1, type 5 (normal operation):

| | |
|---|---|
| Size | 327 080 bytes |
| sha256 | `9c11d7c7cf296c6deea77377211ac969f4f1478fd503051cd75e5f60e80e0fc3` |
| Header | 144 bytes, 80 of them go to the chip |
| Sections | 311 464 bytes, 13 424 bytes, 2 048 bytes (the signature section, no further set to choose) |
