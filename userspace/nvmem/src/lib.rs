// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the cells of a non-volatile memory as the tree's `nvmem-layout` names them
//! (RFC-0130). Today one layout: the ONIE TLV container (`onie,tlv-layout`) the board's identity
//! EEPROM carries — an 11-byte header (`TlvInfo\0`, version 1, a big-endian length of the TLV
//! area), then type/length/value records, the last one the CRC-32 (type 0xfe) over everything
//! before its value. The cells: `mac-address` (TLV 0x24, the base address; the cell's index
//! argument is added to it and must stay below `num-macs`, TLV 0x2a) and `num-macs`.
//! Pure and bounded: the container is checked whole (magic, version, length within the bytes
//! read, every record inside the area, the CRC) before any cell is read. Values are never
//! formatted here; an error names what was wrong, never the bytes (the EEPROM holds the
//! serial and the MAC address — RFC-0130 Security).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/onie.rs (a synthetic container as golden; `test_reject_tlv_*`)

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod onie;
