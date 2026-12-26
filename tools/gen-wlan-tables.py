#!/usr/bin/env python3
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
"""CONTEXT: turns the tables of the openly licensed driver of the WiFi chip's family (C sources) into
the files `wlan-chip` embeds (source/drivers/net/wifid/chip/tables): numbers only, little-endian,
read where they lie. Nothing is changed or left out, except the widths and bands the chip has not.

  baseband, gain, radio_a, radio_b, calibration   pairs of 32-bit words: address, value
  steps          the calibration's register steps and what its test packet is made of: a directory of 32 bytes a list (name of 24 bytes,
                 first step, number), then steps of 16 bytes (kind | path << 8, address, mask, value)
  rate_power     5 bytes and one word a row: band, streams, section, shift, length, 0 0 0, value
  limit_*        signed bytes, [width][streams][section][beam][domain][channel]
  limit_ru_*     signed bytes, [unit][streams][domain][channel]
  shape          bytes, [band][section][domain], then [band][domain] for the triggered ones
  swing          signed bytes, 30 a row: 5 GHz b-, b+, a-, a+ (three rows each), then 2.4 GHz b-, b+,
                 a-, a+ and the same four for the oldest rates
  domains        4 bytes a country: two letters, the domain at 2.4 and at 5 GHz; ordered

OWNERS: @runtime @drivers
STATUS: Functional
USAGE: tools/gen-wlan-tables.py <directory with the C sources> <commit> <output directory>
       writes the files and prints the provenance rows for the README beside them
"""

import hashlib
import re
import struct
import sys
from pathlib import Path

DOMAINS = ("WW ETSI FCC MKK NA IC KCC ACMA NCC MEXICO CHILE UKRAINE CN QATAR UK THAILAND NZ BR AR").split()
NAMES = {f"RTW89_{name}": number for number, name in enumerate(DOMAINS)}
NAMES |= {"RF_PATH_A": 0, "RF_PATH_B": 1}
CHANNELS = {"2g": 14, "5g": 53}
WIDTHS = {"2g": 2, "5g": 3}
SOURCES = ("rtw8852b_table.c", "rtw8852b_rfk_table.c", "regd.c", "rtw8852b_rfk.c", "rtw8852b_common.c")
KINDS = {"WRF": 0, "WM": 1, "WS": 2, "WC": 3, "DELAY": 4}


def bit(text):
    text = re.sub(r"\bBIT\((\d+)\)", lambda m: str(1 << int(m[1])), text)
    return re.sub(r"\bGENMASK\((\d+), *(\d+)\)", lambda m: str((2 << int(m[1])) - (1 << int(m[2]))), text)


def number(text):
    text = bit(text.strip())
    if text in NAMES:
        return NAMES[text]
    if not re.fullmatch(r"-?(0[xX][0-9a-fA-F]+|\d+)( *\| *(0[xX][0-9a-fA-F]+|\d+))*", text):
        sys.exit(f"a number this script cannot read: {text}")
    value = 0
    for part in text.split("|"):
        value |= int(part, 0)
    return value


def body(source, name):
    head = re.search(rf"\b{name}(\[[^=;]*\])+\s*=\s*\{{", source)
    if head is None:
        sys.exit(f"no table {name}")
    return source[head.end():source.index("};", head.end())]


def pairs(source, name):
    rows = re.findall(r"\{\s*([^,{}]+),\s*([^,{}]+?),?\s*\}", body(source, name))
    return b"".join(struct.pack("<2I", number(a), number(v)) for a, v in rows)


def array(source, name, dims):
    size = 1
    for dim in dims:
        size *= dim
    cells = bytearray(size)
    for index, value in re.findall(r"((?:\[[^\]]+\])+)\s*=\s*(-?\d+)", body(source, name)):
        at, inside = 0, True
        for dim, part in zip(dims, re.findall(r"\[([^\]]+)\]", index), strict=True):
            part = number(part)
            inside &= part < dim
            at = at * dim + part
        if inside:
            cells[at] = int(value) & 0xFF
    return bytes(cells)


def steps(source, more):
    lists, rows = [], []
    for head in re.finditer(r"rtw89_reg5_def rtw8852b_(\w+)\[\] = \{(.*?)\n\};", source, re.S):
        first = len(rows)
        for kind, args in re.findall(r"RTW89_DECL_RFK_(\w+)\((.*)\),?\s*$", head[2], re.M):
            args = [number(arg) for arg in re.split(r",(?![^(]*\))", args)]
            path = args.pop(0) if kind == "WRF" else 0
            if kind == "DELAY":
                args = [0, 0, *args]
            args += [0] * (3 - len(args))
            rows.append(struct.pack("<4I", KINDS[kind] | path << 8, *args))
        name = head[1].replace("_defs", "").encode()
        if len(name) > 24 or len(rows) == first:
            sys.exit(f"a list this script cannot read: {head[1]}")
        lists.append(name.ljust(24, b"\0") + struct.pack("<2I", first, len(rows) - first))
    for name, own in more.items():
        lists.append(name.encode().ljust(24, b"\0") + struct.pack("<2I", len(rows), len(own)))
        rows += own
    return struct.pack("<2I", len(lists), len(rows)) + b"".join(lists) + b"".join(rows)


def fields(source, name):
    """A list of fields to write, as steps."""
    rows = [struct.pack("<4I", KINDS["WM"], *map(number, row))
            for row in re.findall(r"\{([^{},]+),([^{},]+),([^{},]+)\}", body(source, name))]
    return rows or sys.exit(f"{name}: no rows")


def rates(source):
    rows = re.findall(r"\{([^{}]+)\}", body(source, "rtw89_8852b_txpwr_byrate"))
    out = b""
    for row in rows:
        *head, value = [number(cell) for cell in row.split(",") if cell.strip()]
        out += struct.pack("<8BI", *head, 0, 0, 0, value)
    return out


def swing(source):
    out = b""
    for name in ("5gb_n", "5gb_p", "5ga_n", "5ga_p", "2gb_n", "2gb_p", "2ga_n", "2ga_p",
                 "2g_cck_b_n", "2g_cck_b_p", "2g_cck_a_n", "2g_cck_a_p"):
        cells = [int(cell) for cell in re.findall(r"-?\d+", body(source, f"_txpwr_track_delta_swingidx_{name}"))]
        if len(cells) != (90 if name.startswith("5") else 30):
            sys.exit(f"{name}: {len(cells)} cells")
        out += struct.pack(f"{len(cells)}b", *cells)
    return out


def domains(source):
    rows = re.findall(r'COUNTRY_REGD\("([A-Z]{2})", *(\w+), *(\w+),', source)
    if len({row[0] for row in rows}) != len(rows):
        sys.exit("a country twice")
    return b"".join(code.encode() + bytes((number(low), number(high))) for code, low, high in sorted(rows))


def main():
    where, commit, out = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
    files = {name: (where / name).read_bytes() for name in SOURCES}
    table, step, regd, calibration, common = (raw.decode() for raw in files.values())
    more = {
        "iqk_begin": fields(calibration, "rtw8852b_set_nondbcc_path01"),
        "iqk_end": fields(calibration, "rtw8852b_restore_nondbcc_path01"),
        "test_packet": fields(common, "rtw8852bx_pmac_ht20_mcs7_tbl"),
    }
    count = len(DOMAINS)
    made = {
        "baseband": pairs(table, "rtw89_8852b_phy_bb_regs"),
        "gain": pairs(table, "rtw89_8852b_phy_bb_reg_gain"),
        "radio_a": pairs(table, "rtw89_8852b_phy_radioa_regs"),
        "radio_b": pairs(table, "rtw89_8852b_phy_radiob_regs"),
        "calibration": pairs(table, "rtw89_8852b_phy_nctl_regs"),
        "steps": steps(step, more),
        "rate_power": rates(table),
        "shape": array(table, "rtw89_8852b_tx_shape_lmt", (2, 2, count))
                 + array(table, "rtw89_8852b_tx_shape_lmt_ru", (2, count)),
        "swing": swing(table),
        "domains": domains(regd),
    }
    for band, channels in CHANNELS.items():
        made[f"limit_{band}"] = array(table, f"rtw89_8852b_txpwr_lmt_{band}", (WIDTHS[band], 2, 3, 2, count, channels))
        made[f"limit_ru_{band}"] = array(table, f"rtw89_8852b_txpwr_lmt_ru_{band}", (3, 2, count, channels))
    print(f"Commit `{commit}`.\n\n| Source | sha256 |\n|---|---|")
    for name, raw in files.items():
        print(f"| `{name}` | `{hashlib.sha256(raw).hexdigest()}` |")
    print("\n| File | Bytes | sha256 |\n|---|---|---|")
    for name, raw in sorted(made.items()):
        (out / f"{name}.bin").write_bytes(raw)
        print(f"| `{name}.bin` | {len(raw)} | `{hashlib.sha256(raw).hexdigest()}` |")


if __name__ == "__main__":
    main()
