---
schema: 1
id: TASK-0375
title: "The network data path: the device driver leaves the stack, packets and socket data move by reference over shared rings, the stack sleeps until a frame, a request or its own deadline"
status: done
owner: ["@runtime"]
created: 2026-12-08
updated: 2026-12-10
subsystem: networking
kind: protocol
novelty: first
estimate: 7
started: 2026-12-09
done: 2026-12-10
active_days: 2
dates_source: recorded
variance_note: "estimate 7d, took 2 active days as one package with TASK-0370 P1: the architect's work order cut every decision up front and seven bounded writers built in sequence; lanes found three real bugs (UDP READABLE edge, NotifyTimer stale re-arm on SMP, DNS probe name) fixed same day"
goal:
  metric: "copies per payload byte; idle wakeups per second of the network services; yield call sites in netstackd"
  baseline: "rx 4 / tx 5 copies, every read a 480-byte request/reply, STATUS_WOULD_BLOCK makes the client poll (smoltcp_virtio.rs:753-857, handlers/read.rs); a 5 ms periodic poll timer = 200 wakeups/s idle (facade/runtime.rs:33-49); 65 yield sites; the virtio-net driver inside netstackd"
  target: "1 copy per direction (inside the stack, where frames become a byte stream); 0 wakeups/s on an idle link; 0 yield sites; one driver process per NIC"
  instrument: "a copy counter in the host through-test; the kernel's wake count per task over a 10 s steady window; the wait-not-poll gate"
  result: "rx 1 / tx 1 copies (TCP, the library's only; UDP 2/2), 0 copies of ours across process boundaries (through-test); idle wakeups netstackd ~400/s -> 0, ingressd ~730/s -> 0 (QEMU wake top); 0 yield sites in netstackd; one driver process per NIC (virtionetd); throughput 17.6 -> 22.3 Mbit/s (480 B blocks) and 84 Mbit/s (window), headless"
consumer: TASK-0370/P1
phases:
  - id: P0
    story: "the data path is measured before the cut: idle wakeups per task, the stack library's in-place socket windows, the notify hop's cost on the board, where the 2-VM discovery dies, heapless in the OS graph"
    state: done
    gate: "M2 wakeups per task (QEMU, board), M3 bulk TCP Mbit/s today, M4 notify-hop p50/p99 on the board, M6 cargo tree — each written to a result file"
    started: 2026-12-09
    done: 2026-12-09
    evidence: build/agents/m2-wakeups-per-task-2026-12-09.md
    note: "2026-12-09: M2 (wake top, QEMU idle ingressd ~730/s, netstackd ~400/s), M3 (smoltcp window feasible w/ caveats; bench 17 566 kbit/s facade loopback), M4 (hop ~20-25 us board, split not refuted), M6 (heapless single) — build/agents/m{2,3,4,6}-*-2026-12-09.md; design build/agents/arch-net-package-2026-12-09.md"
  - id: P1
    story: "one ring carries a stream between two processes: a shared memory object with a fixed header, event suppression and one notify endpoint per direction, no kernel call per item while both sides run"
    state: done
    gate: "host tests incl. test_reject_descriptor_index_out_of_range, test_reject_descriptor_len_beyond_buffer, test_reject_buffer_returned_twice, test_reject_consumed_beyond_published; miri on the ring; a two-thread stress"
    started: 2026-12-09
    done: 2026-12-10
    evidence: build/logs/board--2026-12-10T13-07-45
    note: "2026-12-10: package network without polling — QEMU headless/smp/many-apps green, dhcp (known one-hart reds), board cycle green (FAIL set = board--2026-12-09T14-48-42)."
  - id: P2
    story: "the network card's driver is its own process and the stack sleeps until a frame, a request or its own deadline: the device ring, DHCP as an event, the bootstrap loops deleted"
    state: done
    gate: "host through-test driver mock to stack; QEMU net ladder (dhcp, ping, tcp, udp, dns) green; 0 yield sites in netstackd; netstackd idle wakeups 0/s in a 10 s window; the NIC driver holds a time right of its own (a small share derived from init's root, RFC-0120) and drains its rings under a CPU-hog load with 0 rx drops; netstackd runs on its callers' loaned time, holding none"
    started: 2026-12-10
    done: 2026-12-10
    evidence: build/logs/board--2026-12-10T13-07-45
    note: "2026-12-10: package network without polling — QEMU headless/smp/many-apps green, dhcp (known one-hart reds), board cycle green (FAIL set = board--2026-12-09T14-48-42)."
  - id: P3
    story: "a client reads and writes its socket where the stack keeps it: socket contract v2, one event ring per client, the clients migrated and the 480-byte facade operations deleted"
    state: done
    gate: "host copy counter rx 1 / tx 1; test_reject_kick_for_a_socket_of_another_session, test_reject_udp_record_to_unadmitted_destination; QEMU just ci-os-dhcp and the headless ladder; bulk transfer Mbit/s before and after; board cycle as regression; ingressd and every other migrated client off the wait ratchet (0 yield, 0 self-bound timer: its dial retry and 5 ms service timer become socket events); the nexus-net trait without deadline parameters (accept/read/write), NetError::TimedOut only as the protocol giving up"
    started: 2026-12-10
    done: 2026-12-10
    evidence: build/logs/board--2026-12-10T13-07-45
    note: "2026-12-10: package network without polling — QEMU headless/smp/many-apps green, dhcp (known one-hart reds), board cycle green (FAIL set = board--2026-12-09T14-48-42)."
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

Who asked, in their words, and the outcome they want.

## Measured before the cut

What the code and the system do today — numbers, log paths, the measurement folder. A plan
that names no measurement is a guess.

## Three lenses

- **Scope** — in: … · out: … (with where each "out" goes).
- **Invariant** — what must hold, and the `test_reject_*` that proves it.
- **Contract** — the RFC/ADR this implements or seeds.

## Not doing here

The scope firewall: what is deliberately left out, and which task or milestone step takes it.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
