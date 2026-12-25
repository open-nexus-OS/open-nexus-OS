<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Where the rule table comes from

`table.rs` is generated; the text of the public regulatory database is its only input.

| | |
|---|---|
| Source | the public wireless regulatory database, release 2026.09.03 (`wireless-regdb-2026.09.03.tar.xz` at kernel.org) |
| Archive sha256 | `b22e0901227b820cd1c280abe681a15b773a5103a5e10dc442e94ebb34cbf58d` (the same in the release's signed checksum list) |
| Input | its `db.txt`, sha256 `b71c815bd90c284131a27ab5af6fb4951b3580dc8af83345f31fcd34c5cd0581` |
| Licence | ISC, `LICENSE` beside this file |
| Command | `tools/gen-wlan-rules.py db.txt 2026.09.03 > userspace/nexus-wlan/src/regulatory/table.rs` |

Kept: 2.4 and 5 GHz, the edges, the widest channel, the power limit (quarter decibels, rounded
down), and the flags "radar", "listen only", "no OFDM", "may join its neighbour". The world row's
limit on channels 1 to 11 is the lowest of all countries. The script stops at a rule it cannot read.

One country (TG) carries the radar flag on 2.4 GHz too. The row is kept as the database has it: a
station that knows it is there listens for a beacon first.
