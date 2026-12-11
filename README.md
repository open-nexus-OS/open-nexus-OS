# Open Nexus OS — an independent, capability-based operating system for RISC-V, written in Rust

**Open Nexus OS is an independent, capability-based operating system for RISC-V,
from microkernel to desktop. It is early-stage: it boots to a graphical desktop
on real RISC-V hardware and in QEMU, but it is not yet a daily driver.**

The `neuron` microkernel keeps only scheduling, virtual memory, IPC and
capabilities. Everything else — drivers, filesystem, networking, the window
system — runs as userspace services under deny-by-default capability policy.

[![Software DOI](https://img.shields.io/badge/DOI-10.5281%2Fzenodo.18934993-blue)](https://doi.org/10.5281/zenodo.18934993)
[![Discussions](https://img.shields.io/badge/GitHub-Discussions-181717?logo=github)](https://github.com/open-nexus-OS/open-nexus-OS/discussions)
[![Sponsor open-nexus-OS](https://img.shields.io/badge/Sponsor-GitHub-ea4aaa?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/open-nexus-OS)

<p align="center">
  <img src="docs/assets/desktop-2026-12-11.png" alt="Open Nexus OS, a Rust RISC-V microkernel operating system, running its graphical desktop: settings window, the app launcher with calculator, chat, images, settings and the Stash file manager, a calculator window and the dock, composited by windowd" width="900">
</p>
<p align="center">
  <sub>The desktop on RISC‑V (December 2026, in QEMU) — <code>windowd</code> compositor, <code>gpud</code> GPU backend, and DSL apps (settings, launcher, calculator) on the app-host; the same image runs on the board.</sub>
</p>

## Why Open Nexus

- **Rust from kernel to apps.** Kernel, drivers, services and the desktop are
  written in Rust; userspace crates carry `#![forbid(unsafe_code)]`.
- **Drivers live in userspace.** A crashing driver, filesystem or compositor
  fails as a service, not as the kernel.
- **No ambient authority.** A service can only touch what it holds a capability
  for. Identity comes from the kernel, never from a string a caller can forge.
- **Its own desktop.** A compositor service, a GPU backend and a declarative
  `.nx` app platform — not a Linux derivative.
- **Runs on real hardware.** A RISC-V single-board computer boots it from eMMC
  on all eight cores to a 1080p desktop composited on its own GPU and driven by
  a USB keyboard and mouse; every commit is tested on it.

## At a glance

| | |
| --- | --- |
| **Status** | Early-stage. Boots to a usable desktop; not yet a daily driver. |
| **Kernel** | `neuron` — a capability microkernel in Rust (`no_std`): scheduling, virtual memory, IPC, capabilities. Drivers and policy stay out of it. |
| **Architecture** | RISC-V 64-bit — userspace `riscv64gc-unknown-none-elf` (hard float, vector), kernel `riscv64imac-unknown-none-elf`; every hart the device tree names runs, without a kernel lock |
| **Runs on** | a RISC-V single-board computer (eight cores, eMMC boot, HDMI 1080p60 on its own GPU, USB keyboard and mouse) and `qemu-system-riscv64 virt` for development (virtio-gpu 2D, virgl 3D, virtio-net) |
| **Security model** | Capability-based, deny-by-default; identity is the kernel-provided `sender_service_id`, never payload strings |
| **Desktop / GUI** | `windowd` compositor service + `gpud` GPU backend + a declarative `.nx` app platform |
| **License** | Apache-2.0 — see [LICENSE](LICENSE); third-party notices in [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES) |

## Quickstart

Supported hosts: **Debian/Ubuntu, Fedora and Arch** (and their derivatives).
The only prerequisites are `git`, `curl` and `make`:

```sh
sudo apt install -y git curl make          # Debian/Ubuntu
sudo dnf install -y git curl make          # Fedora
sudo pacman -S --needed git curl make      # Arch
```

Clone under `$HOME` and let one command install and verify everything else.
Run it as yourself, not with `sudo` — it asks for your password when it needs it.

```sh
git clone https://github.com/open-nexus-OS/open-nexus-OS.git ~/open-nexus-OS
cd ~/open-nexus-OS
make initial-setup          # toolchain, QEMU, build inputs — then `make doctor`
```

Then boot it:

```sh
just start                  # build + launch the desktop in a QEMU window
make build && make run      # or: one bounded headless boot
```

On the board: `just board-image` builds its disk, `just board-flash` writes it
over USB in the board's download mode, and `just board-log` pulls the boot trace
back — see `docs/board/`.

Setup flags, `make doctor`, the `just`/`make` entrypoints and the verification
ladder are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Current state

The system boots to an interactive graphical desktop on a real RISC-V board and
in QEMU. Every feature below is regression-gated by deterministic QEMU proof
lanes, and every commit also passes a board cycle — a stress run with 60+ windows
on the real hardware:

- **UI stack**: `windowd` compositor service + `gpud` (virtio-gpu 2D, virgl 3D,
  and the board's own GPU) + a declarative DSL app platform — apps are `.nx`
  files run by the app-host (launcher, settings, file manager, chat,
  calculator, ...).
- **Hardware**: the board boots from eMMC through its stock boot chain on all
  eight cores, composites the desktop on its own GPU, drives HDMI at
  1920x1080@60 through the SoC's display controller and takes USB keyboard and
  mouse input through the system's own xHCI driver. Its proof ladder is
  `just board-test` (see `docs/board/`).
- **Kernel and SMP**: the kernel runs without a big lock — every lock has a
  class and a measured budget; scheduling is per hart with tickless idle,
  deadline wakes and time rights; threads of a process share one capability
  table; memory is committed on first touch, and hidden apps are frozen and
  swapped out under pressure.
- **Services**: one service loop for the whole fleet — services wait on events
  and declared deadlines, never poll or yield.
- **Storage**: nxfs + VFS v2 provide persistent user-data storage (`svc.files`,
  cold-boot persistence proofs).
- **Networking**: the network driver is its own process, sockets are shared
  rings, and idle network services do not wake at all (DHCP, DNS, TCP and UDP,
  proven by `ci-os-dhcp`). The device bus (DSoftBus) runs on QUIC-v2 over UDP:
  multicast discovery, a Noise XK handshake, admission by the policy authority
  with remote devices as principals, a stream mux, a trace across two nodes and
  remote logs and metrics under ACL — proven on two QEMU machines over a lossy
  link (`ci-os-os2vm`). Networking on the board (its Ethernet MAC, then WiFi) is
  the next milestone.

Day-to-day status lives in the planning documents under `tasks/` (RFC-0115): the milestones in
`tasks/milestones/`, this week's sprint in `tasks/sprints/`, the task ledgers. `just brief` prints
the active milestone, the sprint and the open work.

## FAQ

### Is this a real operating system, or a kernel study?

It is a full OS image: the `neuron` microkernel plus a userland of services and
drivers that boots to a graphical desktop. It is **early-stage**, though —
real hardware is one RISC-V board so far (every commit is tested on it and on
`qemu-system-riscv64 virt`), and it is not a distribution you would install as
a daily driver.

### Why a microkernel written in Rust for RISC-V?

The kernel holds only scheduling, virtual memory, IPC and capabilities, so
drivers, filesystems and the window system can fail without taking the system
down. Rust removes the memory-safety class of bugs from that userspace; RISC-V
gives an open, well-specified target where the whole boot path — firmware,
kernel, services — is inspectable.

### What does "capability-based" mean in this OS?

There are no ambient rights. A service can only touch what it holds a capability
for, policy is deny-by-default, and identity is the kernel-provided
`sender_service_id` on an IPC channel rather than anything a caller can put in a
payload. See `docs/security/policyd.md`.

### Does the RISC-V desktop run on real hardware?

Yes: a RISC-V single-board computer boots the OS from its eMMC through the
stock boot chain on all eight cores, composites the desktop on its own GPU,
shows it at 1920x1080@60 on its HDMI output through the SoC's display
controller, and a USB keyboard and mouse drive it (the pointer rides the
controller's own hardware layer). The board ladder (`just board-test`,
`docs/board/`) proves it, and every commit passes a board cycle with 60+
windows. QEMU `virt` with virtio devices stays the development target for the
proof lanes; the board added drivers and SoC glue, not a new kernel. The board's
network (Ethernet, then WiFi) comes next.

### How does it relate to other RISC-V operating systems?

It sits in the capability-microkernel family rather than the monolithic one: a
small kernel, everything else in userspace, capabilities as the only authority.
It is not a Linux derivative — no Linux drivers, no X11, no Wayland; the
graphics path is this project's own compositor service.

## Contributing

- **Start here**: [CONTRIBUTING.md](CONTRIBUTING.md) — setup, verification
  ladder, how decisions are made, PR conventions.
- **Questions and ideas**: [GitHub Discussions](https://github.com/open-nexus-OS/open-nexus-OS/discussions)
  or [Discord](https://discord.gg/3sTZvH4PEq). Updates on
  [Mastodon](https://mastodon.social/@open_nexus_os) and
  [YouTube](https://www.youtube.com/@opennexusOS).
- **First issues**: look for the
  [`good first issue`](https://github.com/open-nexus-OS/open-nexus-OS/labels/good%20first%20issue) label.
- **Security policy**: [SECURITY.md](SECURITY.md) ·
  **Code of conduct**: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)

Work is tracked in task ledgers (`tasks/TASK-*.md`, the execution truth),
design contracts (`docs/rfcs/`) and architecture decisions (`docs/adr/`).

## Documentation

- **Overview and layout**: `docs/README.md`
- **Architecture** (start here for the design): `docs/architecture/README.md`
- **Testing (host-first, then QEMU lanes and the board)**: `docs/testing/README.md`
- **The board** — bring-up, flashing and its proof ladder: `docs/board/`
- **Security** — policy authority and audit: `docs/security/signing.md`,
  `docs/rfcs/RFC-0015-policy-authority-audit-baseline-v1.md`; device identity
  keys (virtio-rng → `rngd` → `keystored`): `docs/security/identity.md`
- **Updates** — OTA, delta updates and system sets: `docs/updates/README.md`
- **Observability** — logd journal and crash reports: `docs/reliability/observability.md`
- **Standards** — headers, ownership, drift rules: `docs/standards/DOCUMENTATION_STANDARDS.md`
- **CI**: `.github/workflows/ci.yml` wraps the canonical `just` recipes;
  `cla-check.yml` checks the CLA on pull requests (`.github/CLA.md`).

## Citation

If you reference Open Nexus OS or its architecture, please cite the software
record and the related architecture series. The records below are
self-archived preprints deposited on Zenodo; none of them has been peer
reviewed.

- Software DOI: [10.5281/zenodo.18934993](https://doi.org/10.5281/zenodo.18934993)
- Part I, Type-Driven Deterministic Construction of a Capability Microkernel: [10.5281/zenodo.18935402](https://doi.org/10.5281/zenodo.18935402)
- Part II, Bounded Control-Plane IPC and Explicit Bulk Data Paths: [10.5281/zenodo.18935755](https://doi.org/10.5281/zenodo.18935755)
- Part III, Service Planes and a Capability-Governed Mesh: [10.5281/zenodo.18938789](https://doi.org/10.5281/zenodo.18938789)
- Part IV, Userspace Device Services Substrate: [10.5281/zenodo.18939217](https://doi.org/10.5281/zenodo.18939217)
- Contract-Governed LLM Development: [10.5281/zenodo.18941284](https://doi.org/10.5281/zenodo.18941284)
