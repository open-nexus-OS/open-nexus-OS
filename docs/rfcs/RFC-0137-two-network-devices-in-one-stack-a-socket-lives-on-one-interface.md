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

1. `MAX_IFACES` is 2: one interface per medium. Index 0 is the cable, index 1 the radio, on every
   machine; which one a driver's device is stands in the topology (`net_medium`), and a driver
   without a medium gets no interface. A second device of one medium is not served and says so; the
   machine runs on. Each interface has its own library interface, socket set, DHCP unit, name
   servers, level and switch (`net.ethernet`, `net.wlan`). The wire carries the index (`ADDR.b`,
   `LINK.b`, `IF_INFO{ifindex}`, `ifaces`); an `IF_INFO` without one answers for the interface that
   leads. A line about the radio ends in ` if=1`; the cable's lines are unchanged. `LINK` of the
   radio is also raised when its driver's desk comes or goes (RFC-0105 §2 `RADIO`).
2. A socket lives on one interface, chosen at connect: the one whose prefix holds the target, else
   the default. The default is the bound interface with a gateway, cable before radio (`net: default
   route if= medium=` when it moves). When none is bound, what waits for its link goes on waiting. Two interfaces on one subnet stay apart: each answers for its own address only.
3. The cable is pulled: new flows take the radio at once. TCP sockets on the cable's address get
   `ERROR` (`IO`) when the default moves away from an interface that is down; the move is an event,
   no timer decides. The cable returns: the default moves back once it is bound; sockets on the radio
   live on.
4. A listener gets places on an interface only when the ingress policy names that interface's medium.
   A new medium starts with none: over the radio a bound UDP socket hears only whom it spoke to, and
   no multicast group is joined there.
5. A station's address is per network, random and locally administered (RFC-0136). The stack re-reads
   the ring header's address at every link generation.
6. Name queries go to the default interface's servers. A query still out on an interface that yields
   is answered `NOT_FOUND`.

The ring's wire does not change. RFC-0105's "one interface" lines end with this RFC.

## Invariants

- No frame leaves by an interface that does not own its source address:
  `test_reject_frame_with_the_other_interface_source`.
- A socket never changes its interface: `sockets_on_a_lost_default_get_error`.
- `two_interfaces_on_one_subnet_answer_for_their_own_address`.

## Failure model

A second device of a medium: `test_reject_attach_of_a_third_device`, named, not served. An interface that loses
its driver keeps its address and sockets as RFC-0105 says; only a move of the default ends them.
Neither interface bound: `connect` answers as it does today without an address.

## Security

A radio network is less trusted than a cable: inbound places are per medium and denied by default
(`test_reject_inbound_on_a_medium_without_ingress_policy`).

## Proof

Host: the through-tests with two mock drivers. QEMU: the machine's network device and the simulated
radio, the default's move both ways. Board: TASK-0249 P4.

```bash
cargo test -p nexus-net-os -p netstackd
```

## Alternatives considered

- Moving live sockets to the other interface: TCP cannot change its address.
- A grace timer before the cable's sockets end: an event exists. Should a cable flap end flows a user
  sees, the end waits for the cable's lease check instead.
- The index by order of attach: the same machine would name its cable 0 or 1 by who was faster.
- One random address per boot: a new lease every boot, and trackable within it.
