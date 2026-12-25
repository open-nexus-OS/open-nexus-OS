---
schema: 1
id: RFC-0137
title: "Two network devices in one stack: a socket lives on one interface, the cable leads"
status: draft
owners: ["@runtime"]
created: 2026-12-23
subsystem: networking
tasks: [TASK-0249]
depends_on: [RFC-0105, RFC-0136]
links:
  - label: ADR
    target: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md
  - label: "Decision (architect, 2026-12-23)"
    target: build/agents/arch-wlan-n1-2026-12-23.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0137: Two network devices in one stack: a socket lives on one interface, the cable leads

## Why

RFC-0105 gives the stack one interface and asks for this RFC before a second (its amendment of
2026-12-14; `MAX_IFACES` is asserted to 1). WiFi is the second: it stands beside the cable, takes
over when the cable is pulled, and both may sit in one subnet.

## Scope

- **Owns:** how the stack holds two devices, which one a socket uses, what happens to flows when the
  default moves, which medium accepts inbound connections.
- **Does not own:** the device ring (RFC-0105 §1, unchanged), what the user wants of WiFi
  (RFC-0136), IPv6, a metric a user sets, a bridge.

## Contract (normative)

1. `MAX_IFACES` is 2, asserted against the declared drivers. A third device is not served and says
   so; the machine runs on. Each interface has its own library interface, socket set, DHCP unit and
   name servers. The index is given at a driver's first attach and kept for the boot; the wire
   already carries it (`ADDR.b`, `LINK.b`, `IF_INFO{ifindex}`, `ifaces`).
2. A socket lives on one interface, chosen at connect: the one whose prefix holds the target, else
   the default. The default is the bound interface with a gateway and the best medium class, cable
   before radio. Two interfaces on one subnet stay apart: each answers for its own address only.
3. The cable is pulled: new flows take the radio at once. TCP sockets on the cable's address get
   `ERROR` (`IO`) when the default moves away from an interface that is down; the move is an event,
   no timer decides. The cable returns: the default moves back once it is bound; sockets on the radio
   live on.
4. A listener on `0.0.0.0` gets places on an interface only when the ingress policy names that
   interface's medium. A new medium starts with none.
5. A station's address is per network, random and locally administered (RFC-0136). The stack re-reads
   the ring header's address at every link generation.
6. Name queries go to the default interface's servers.

The ring's wire does not change. RFC-0105's "one interface" lines end with this RFC.

## Invariants

- No frame leaves by an interface that does not own its source address:
  `test_reject_frame_with_the_other_interface_source`.
- A socket never changes its interface: `sockets_on_a_lost_default_get_error`.
- `two_interfaces_on_one_subnet_answer_for_their_own_address`.

## Failure model

A third device: `test_reject_attach_of_a_third_device`, named, not served. An interface that loses
its driver keeps its address and sockets as RFC-0105 says; only a move of the default ends them.
Neither interface bound: `connect` answers as it does today without an address.

## Security

A radio network is less trusted than a cable: inbound places are per medium and denied by default
(`test_reject_inbound_on_a_medium_without_ingress_policy`).

## Proof

Host: the through-tests with two mock drivers. QEMU: the machine's network device and the simulated
radio, the default's move both ways. Board: TASK-0249 P4.

```bash
cargo test -p nexus-net-os
```

## Alternatives considered

- Moving live sockets to the other interface: TCP cannot change its address.
- A grace timer before the cable's sockets end: an event exists. Should a cable flap end flows a user
  sees, the end waits for the cable's lease check instead.
- One random address per boot: a new lease every boot, and trackable within it.
