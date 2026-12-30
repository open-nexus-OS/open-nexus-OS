---
schema: 1
title: "WiFi: the layers and the station"
role: guide
subsystem: networking
sources: [userspace/nexus-wlan, source/drivers/net/wlan-driver, source/drivers/net/wlansimd, source/services/app-host/src/wlan_feed.rs, source/services/settingsd/src/nets.rs]
contracts: [RFC-0135, RFC-0136, RFC-0137, ADR-0114, ADR-0115]
verified: 2026-12-29
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# WiFi: the layers and the station

> **Use this when** you work on joining a network, or want to know which layer a change belongs to.
> **Read next** — [wifi-wpa3.md](wifi-wpa3.md), [wifi-chip.md](wifi-chip.md) (the chip, its
> driver, its bus, its firmware), [authority.md](authority.md), [../testing/layers.md](../testing/layers.md)

## Shape

The board's chip is a softmac on an SDIO bus: it sends and receives frames, everything above that
is ours. Its SD host shares one page of registers with the microSD host, so one service owns both
(ADR-0114) and the WiFi driver is that service's client.

| Layer | Crate | Knows |
|---|---|---|
| the SD controller and the card behind it | `storage-sdhci` (`sdio`) | commands, timing, voltage; no function's registers |
| the transport between the two processes | `nexus-driverkit` (`sdio`) | sequences of register work in a shared ring (RFC-0135); no chip |
| the page of both SD hosts | `sdhostd` (`source/drivers/sdio/sdhostd`) | the machine's hosts out of the tree, their power and reset, one session per function; no chip |
| the 802.11 station | `nexus-wlan` (`userspace/nexus-wlan`) | networks, keys, the country's rules, the data path of the network joined (`traffic`); no chip, no bus, no board |
| the driver's half that knows no chip | `wlan-driver` (`source/drivers/net/wlan-driver`) | the settings, the vault, the surfaces, the stack's device ring (`port`), the process's loop; no register, no bus |
| the chip's host side | `wlan-chip` (`source/drivers/net/wifid/chip`) | this chip's registers, firmware, commands and events; no endpoint, no service |
| the chip's driver | `wifid` (`source/drivers/net/wifid`) | the process around the chip code: one pass, one deadline, its death |

`wlansimd` (`source/drivers/net/wlansimd`) is a radio without a chip for the QEMU lanes: the model's
access points behind the same driver half.

Another chip replaces the last two rows, another board's controller the first.

## The station

`nexus-wlan` is a library of state machines: events and an instant go in, actions come out. It
sends nothing, waits for nothing and asks no clock, so it runs whole on the host.

| Module | Does |
|---|---|
| `control` | which network: the user's choice (searched for first when unheard, still connected), else the strongest known one; its own scans and their gaps; what became of an attempt |
| `record` | the state record the surfaces read (RFC-0136) |
| `station` | one attempt to join, and the connection that comes of it |
| `sae` | WPA3: the password proven to the access point and its proof checked, a key out of it |
| `rsn` | the key handshake, from the network's key to the keys the chip installs |
| `secret` | what a save leaves for the driver: the key of WPA2, the point of WPA3, or both |
| `receive` | order of received frames: repeats out, aggregates in order, packet numbers checked |
| `data` | 802.11 frames to Ethernet frames and back, in place |
| `scan`, `regulatory` | what was heard, bounded; where the radio may send, and how strong |

A chip whose firmware joins by itself links only `control` and `record`.

**What a driver does.** It carries out `station::Action` in its order, hands every management and key
frame to `Station::handle`, and calls it again at `next_deadline`. It holds its own
copy of the rules (`Action::Rules`) and asks it before a frame or a channel reaches the chip.
`model/src/radio.rs` is such a driver in 400 lines.

**A goodbye before the answer is no refusal.** An access point that still counts this station in, as
after a driver that ended without a word, ends the old connection first and then answers the new
request (measured 2026-12-27, every time). While the station waits for that answer it lets the goodbye
pass; a refusal comes with a status of its own.

**What the station refuses.** A key a second time, a forged goodbye on a network with protected
management frames, a frame in the clear on an encrypted one, a repeated packet number, an
aggregate that is a plain packet relabelled, a frame on a channel the country does not allow. Each
has its `test_reject_*`.

**Why a join failed.** Our proof went out and nothing valid came back: the key is wrong
(`WrongKey`), and it is not tried again before the user changes something or asks for a scan. No
answer at all is `Timeout`, a "no" of the access point is `Refused`, a channel the rules close is
`Rules`.

**The way back.** After a loss `control` asks for a *look* (`station/survey.rs`: a scan of at most
four channels the network stood on, by the same rules), then a full scan, then a look every
3 s for 10 minutes beside the scan's growing gap. A join takes only an access point the
last scan or look heard; a look removes no row. Lines: `look (stops=)`,
`look heard (after_ms=)`, `looks over`.

WPA3 has its own page: [wifi-wpa3.md](wifi-wpa3.md).

**Its proof.** `nexus-wlan-model` is an access point, a radio and an air that loses, repeats and
delays, under a clock that is a number. The access point's side of the handshake is written on its
own, and so is its side of WPA3's exchange; that both agree with the rest of the
world is proven by a handshake recorded from an independent implementation
(`userspace/nexus-wlan/tests/vectors/`) and the standard's published vectors.

## From the page to the radio and back

| Step | Who | Where |
|---|---|---|
| a tap, a passphrase | the page | `svc.wlan` ([services.md](../dev/dsl/services.md)) |
| may this app? derive the key and the point, keep them and the passphrase, know the network | settingsd | the vault ([vault.md](../security/vault.md)); the watched keys say "something changed", never a name |
| choose, fetch the one key, join | the driver | `wlan-driver`: `asks` (what it may ask others), `desk` (what it decides), `os` (the loop) |
| a lease, a second interface | netstackd | RFC-0137: the cable leads while it is bound |
| what the page shows | app-host | the driver's record as the event `WlanEvent` ([runtime.md](../dev/dsl/runtime.md)) |

An app asks the stack for the machine's driver; the stack holds its
endpoint and asks policyd for `net.survey` before it hands out a copy. The driver ended: the record is
`absent`, at the latest when the stack answers that there is none (RFC-0105 §2). The next one
needs no restart of the app.

**Where to look when nothing is joined**: `netstackd: radio desk (gen=)` missing = no driver; `settingsd:
net save` missing = the wish was refused (`net denied`, `net save refused`); `join (…)` missing = nothing
known is in reach; `join failed (reason=)` = the radio's answer; `joined` without `net: dhcp bound … if=1` = the
network gave no address.

## Tests

```bash
cargo test -p nexus-wlan           # vectors, elements, rules, order, control, the handshake
cargo test -p nexus-wlan-model     # joins, losses, forged frames, against the access point
cargo test -p wlan-driver -p wlansimd    # settings, vault and radio against the driver's half
just ci-os-wlan-sim                # joined from Settings on QEMU, again after a boot
```
