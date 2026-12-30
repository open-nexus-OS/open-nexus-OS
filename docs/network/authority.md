---
schema: 1
title: "Networking authority"
role: guide
subsystem: networking
sources: [source/drivers/net/virtionetd, source/drivers/net/emacd, source/drivers/i2c/i2cd, source/services/time-syncd, source/services/netstackd, source/services/dsoftbusd, source/services/ingressd, source/services/fetchd, source/apps/selftest-client/proof-manifest/profiles/harness.toml, tools/os2vm.sh]
contracts: [RFC-0006, RFC-0007, RFC-0092, RFC-0137, ADR-0025, ADR-0026]
verified: 2026-12-29
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Networking authority

> **Purpose** — which service owns the network stack, which paths are canonical, and the rules that keep parallel implementations from drifting.
> **Owns** — `source/drivers/net/virtionetd/`, `source/drivers/net/emacd/`, `source/drivers/net/wifid/`, `source/drivers/sdio/sdhostd/`, `source/services/netstackd/`, `source/services/dsoftbusd/`, `source/services/ingressd/`
> **Contracts** — [RFC-0006](../rfcs/RFC-0006-userspace-networking-v1.md) (userspace networking), [RFC-0105](../rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md) (driver process, socket contract v2), [RFC-0007](../rfcs/RFC-0007-dsoftbus-os-transport-v1.md) (DSoftBus OS transport), [RFC-0092](../rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md) (one inbound gateway), [RFC-0137](../rfcs/RFC-0137-two-network-devices-in-one-stack-a-socket-lives-on-one-interface.md) (two devices in one stack), [ADR-0025](../adr/0025-qemu-smoke-proof-gating.md) (smoke proof gating), [ADR-0026](../adr/0026-network-address-profiles-and-validation.md) (address profiles)
> **Invariants** — one stack: one net driver per medium owns its device (cable: `virtionetd` on QEMU, `emacd` on the board, the one whose device the tree names), netstackd owns the stack and every socket; a socket lives on one interface (RFC-0137). One inbound gateway: ingressd. Addresses are normative only in [address-matrix.md](address-matrix.md).
> **Read next** — [dsoftbus.md](dsoftbus.md), [address-matrix.md](address-matrix.md), [../security/network-policy.md](../security/network-policy.md)

## The canonical stack

| Service | Owns | Holds |
|---|---|---|
| `virtionetd` | the virtio-net device: MMIO, IRQ, DMA; attaches to netstackd with three frames (`ND 01 01/02/03`, RFC-0105 §1) | `device.mmio.net`, `ipc.core` |
| `emacd` | the board's Ethernet MAC: MMIO, IRQ, DMA, the PHY over MDIO; node and PHY up through socd, the MAC address from the tree or from the identity EEPROM through i2cd (RFC-0130); the same attach and pass rule as virtionetd (RFC-0105 §1) | `device.mmio.net`, `ipc.core`, `soc.glue.net`, `i2c.eeprom` |
| `sdhostd` | the page of registers both SD hosts of the board lie in (ADR-0114): the controller, the card's start and reset, its DMA memory and its interrupt; one client per function over a shared ring (RFC-0135). It knows no 802.11 and no file system; the microSD host stays reset and idle | `device.mmio.sdio`, `ipc.core`, `soc.glue.storage` |
| `wifid` | the WiFi chip: firmware, radio, one joined network and its keys ([wifi-chip.md](wifi-chip.md), [wifi-packets.md](wifi-packets.md)); towards the stack a net driver like `emacd` (RFC-0105 §1). No register window, no DMA memory. It reads the known networks and one key at a time | `ipc.core`, `net.station`, `vault.use`, `rng.entropy` |
| `wlansimd` | a radio without a chip, on the `wlan-sim` lanes only: made-up networks behind the driver half every WiFi driver links ([wifi.md](wifi.md)) | `net.station`, `vault.use`, `rng.entropy` |
| `i2cd` | the SoC's I2C controllers, one owner of every enabled bus (one engine each, one interrupt endpoint): a queue of transfers, each checked against policyd by the asker's kernel id; a chip's function (the power chip's RTC) is a device of its own whose register windows bound every read and write (RFC-0130) | `device.mmio.i2c`, `ipc.core`, `policy.delegate`, `soc.glue.i2c` |
| `time-syncd` | every time source (RFC-0131): the RTC (an MMIO window, or the power chip's function through i2cd — read at start, written back once network time is known) and SNTP over one client socket of the stack to the `time.server` setting, the lease's option 42 or the default; offers timed each reading through its one door | `ipc.core`, `device.mmio.rtc`, `i2c.rtc`, `time.set`, `net.session`; `net.connect` UDP 53/123 |
| `netstackd` | smoltcp, the socket contract v2 (control by `exchange`, one event ring per session, sockets as shared objects, 64 MiB of them a session, then smaller ones; loopback its own interface); `OPEN` asks policyd for the session's kind: `net.session` full, `net.status` link, addressed and medium only, else `DENY`; one interface per medium, 0 the cable, 1 the radio; the one that leads carries what is new (RFC-0137); policy seam for `net.connect`/`net.bind`; no device capability. It follows each interface's switch (settings keys `net.ethernet`, `net.wlan`) by a settingsd watch and enforces it: held until the key's first value; while not on no frame passes (`net: admin held (settings)` → `net: admin up` \| `down`; `net: admin up (no settings)` where the watch could not be registered; the radio's lines end in ` if=1`) | `ipc.core`, `policy.delegate` |
| `dsoftbusd` | discovery, Noise XK sessions, mux, remote gateway — all through netstackd's socket contract, no MMIO | `ipc.core`, `statefs.read`, `statefs.write`, `net.session` |
| `ingressd` | a NIC-facing front; exposure intents → loopback backends | `ipc.core`, `policy.delegate`, `net.session` |
| `fetchd` | outbound HTTPS for a caller without a connection of its own (ADR-0112): one GET per request over its own client session, TLS in its process, the image's trust set and pins | `ipc.core`, `policy.delegate`, `rng.entropy`, `net.session`; callers need `net.fetch` |

No other path exists in the tree: there are no `net-canonical` / `net-bringup-lite` features and no `*-lite` network services.

The network services stand on the network plane (`nexus_service_topology::planes::PLANE_NEEDS`): on a machine whose device tree names no network device init leaves them suspended and says so (`init: withheld svc=<name> (no net plane)`) — none of them starts and probes for a device that is not there.

## Authority rules

1. **One stack.** A new networking feature extends netstackd's socket contract or sits above it. It never opens a second NIC driver or socket layer.
2. **No raw NIC for apps.** `device.mmio.net` is the NIC, held by the net driver whose device it is (`virtionetd` or `emacd`; not by netstackd, not by the selftest). The radio's driver holds no window at all (ADR-0114). Granting it elsewhere bypasses every network policy check ([network-policy.md](../security/network-policy.md)).
3. **Inbound only through a front.** Only the NIC-facing fronts (`ingressd` for exposure intents, `dsoftbusd` for DSoftBus discovery and sessions) may bind `address = "any"`, each on the ports its profile names; the policy grammar enforces it (ADR-0061). A client socket — a TCP connect, a UDP socket on an ephemeral port — is no bind: it hears only from the remotes it was admitted to reach.
4. **One driver process shape.** A net driver is its device behind `NetDriver` (driverkit `netring::shell`), run by `nexus_ipc::netdev::serve`: the pass rule, the attach, the two control requests and the chain's lines exist once. A driver of its own shape, or a second bring-up path beside the canonical stack, is not added.
5. **State the path.** Every networking task names its path and links here.
6. **Addresses.** A subnet, IP, gateway or DNS target is normative only in [address-matrix.md](address-matrix.md). Changing one needs the ADR, the matrix and the harness gates in the same change.
7. **No two paths forever.** A second path either replaces the canonical one by an explicit deprecation or stays opt-in with a stated use case.

## Proof lanes

| Lane | Recipe | Profile | Proves |
|---|---|---|---|
| single-VM smoke | `just test-os headless` | `headless` | `net: smoltcp iface up …` is the default "interface configured" proof; the address comes from DHCP, or on the 2-VM nodes from the declared MAC-to-address table; there is no fallback by deadline |
| DHCP | `just ci-os-dhcp` / `just ci-os-dhcp-strict` | `dhcp` / `dhcp-strict` | DHCP lease + dependent L3/L4 proofs; `REQUIRE_QEMU_DHCP_STRICT=1` enforces them; icount off (real host I/O) |
| WiFi without a chip | `just ci-os-wlan-sim` | `wlan-sim`, then `wlan-sim-again` | joined from Settings, a second lease, the default's move both ways, a scan, drivers and access points gone and back, joined at the next boot |
| 2-VM | `just ci-os-os2vm` | `os2vm` (runner `tools/os2vm.sh`) | both nodes' bus ladders over the lossy relay: discovery, sessions, remote packagefs + statefs; QUIC only, never slirp DHCP |
| all | `just ci-network` | — | dhcp, net-kill, wlan-sim, os2vm |
