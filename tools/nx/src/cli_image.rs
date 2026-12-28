// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `clap` arg structs for `nx image build/verify/patch/ota`
//! (TASK-0260, RFC-0089) — split from `cli.rs` under the structure
//! ratchet; re-exported there so `crate::cli::Image*` paths stay stable.
//! OWNERS: @tools-team @reliability
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/image_cli.rs (process boundary)
//! ADR: docs/adr/0058-boot-selection-block-dual-actor-discipline.md

use clap::{Args, Subcommand};
use std::path::PathBuf;

/// `nx image …` — the deterministic RFC-0089 disk/OTA artifact authority
/// (TASK-0260): GPT assembler + NXBD signer + factory BSB + `.nxs` v2
/// container emission.
#[derive(Args, Debug)]
pub(crate) struct ImageArgs {
    #[command(subcommand)]
    pub(crate) action: ImageAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ImageAction {
    /// Assemble the full GPT disk (`build/nexus.img` by default).
    Build(ImageBuildArgs),
    /// Re-parse + verify a built disk (GPT, BSB, NXBD signature, digest).
    Verify(ImageVerifyArgs),
    /// Refresh ONE boot partition without touching bsb/state/data.
    Patch(ImagePatchArgs),
    /// Emit the `.nxs` v2 OTA container for a boot image.
    Ota(ImageOtaArgs),
    /// Emit the QEMU fixture set (TASK-0179): trusted/untrusted/tampered/
    /// downgrade containers + the real-kernel os-B container, packed into
    /// an nxfs data-partition seed image under `/updates/`.
    Fixtures(ImageFixturesArgs),
    /// Arm a loader-backstop trial on a built disk (TASK-0289-B): write a
    /// boot-b image `nxboot` MUST reject (tampered payload behind a valid
    /// NXBD, or a validly-signed downgrade) and point the BSB at it.
    Backstop(ImageBackstopArgs),
    /// The flash plan of a board image (TASK-0260 P2): the raw regions the
    /// flash vehicle writes — the user area in chunks, the backup GPT, boot0
    /// — each with its file and digest.
    FlashPlan(ImageFlashPlanArgs),
    /// The boot trace of a disk (RFC-0107): each kept boot's console text.
    Trace(ImageTraceArgs),
    /// The boot payload a slot carries (ADR-0081): the flat kernel and the bootfs of every
    /// program the manifest names, behind one header — the bytes `--kernel` takes everywhere.
    Payload(ImagePayloadArgs),
    /// Overwrite named blocks of the statefs store in a disk image (RFC-0139): what a QEMU
    /// lane damages before the boot that must find and repair it.
    Damage(ImageDamageArgs),
}

#[derive(Args, Debug)]
pub(crate) struct ImageDamageArgs {
    /// Built disk image to damage in place.
    #[arg(long, default_value = "build/nexus.img")]
    pub(crate) image: PathBuf,
    /// The partition that holds the store (`state`).
    #[arg(long, default_value = "state")]
    pub(crate) part: String,
    /// What to overwrite, once per target: `sb0` / `sb1` (a superblock copy), `snapshot` (a
    /// block holding only snapshot bytes), `tail` (the block of the last appended byte).
    #[arg(long, required = true)]
    pub(crate) statefs: Vec<String>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImagePayloadArgs {
    /// The kernel ELF (the static PIE `neuron-boot`); its `PT_LOAD`s become the kernel item.
    #[arg(long)]
    pub(crate) kernel_elf: PathBuf,
    /// JSON: `{"files":[{"name":"init-lite","path":"…","stack_pages":16}, …]}` — the bootfs's
    /// programs in order; `init-lite` first (the kernel spawns the first file).
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Where the payload goes.
    #[arg(short, long)]
    pub(crate) out: PathBuf,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageTraceArgs {
    /// A disk image, or a dump of its `trace` partition alone (what `just board-log` pulls).
    #[arg(long)]
    pub(crate) image: PathBuf,
    /// Every kept boot, oldest first (default: the latest).
    #[arg(long)]
    pub(crate) all: bool,
    /// Every kept boot from this sequence number on, oldest first — one run's boots (the
    /// harness takes the number from the run's first `nxboot: trace` line).
    #[arg(long, conflicts_with = "all")]
    pub(crate) since: Option<u64>,
    /// Exactly the boot with this sequence number.
    #[arg(long, conflicts_with_all = ["all", "since"])]
    pub(crate) seq: Option<u64>,
    /// The loader's text only.
    #[arg(long, conflicts_with = "os")]
    pub(crate) loader: bool,
    /// The OS text only (what the block owner kept from the kernel console).
    #[arg(long)]
    pub(crate) os: bool,
    /// Write the text here, byte for byte (default: print it).
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageFlashPlanArgs {
    /// A board image built with `--target <board>` (its boot0 next to it: `<image>.boot0`).
    #[arg(long)]
    pub(crate) image: PathBuf,
    /// Where the region files and `plan.json` go.
    #[arg(long)]
    pub(crate) out_dir: PathBuf,
    /// The largest single write the vehicle takes (its `max-download-size`).
    #[arg(long, default_value = "256M")]
    pub(crate) chunk_bytes: String,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageBuildArgs {
    /// The boot payload (ADR-0081: the flat kernel and the bootfs in one container, from
    /// `nx image payload`) — the slot image under the NXBD digest.
    #[arg(long)]
    pub(crate) kernel: PathBuf,
    /// Output disk image.
    #[arg(short, long, default_value = "build/nexus.img")]
    pub(crate) out: PathBuf,
    /// OS-image signing key: 64 hex chars (Ed25519 seed).
    #[arg(long)]
    pub(crate) sign: PathBuf,
    /// Deterministic build id (ASCII, ≤ 32 chars; printed at boot).
    #[arg(long)]
    pub(crate) build_id: String,
    /// Anti-downgrade index for this build (RFC-0089 §10).
    #[arg(long, default_value_t = 0)]
    pub(crate) rollback_index: u32,
    /// Optional statefs journal seed image (copied into `state`).
    #[arg(long)]
    pub(crate) state: Option<PathBuf>,
    /// Optional nxfs seed image (copied into `data`).
    #[arg(long)]
    pub(crate) data: Option<PathBuf>,
    /// RFC-0089 §12 (TASK-0321): directory of `.nxb` bundle directories
    /// (`<dir>/<name>/{manifest.nxb,payload.elf,meta/}`) assembled into the
    /// pkgimg v3 system volume on `system-a` (signed NXSV, paired with
    /// boot-a). The volume bytes are also written next to `--out` as
    /// `<out>.system-a.pkgimg` for the image-budget gate.
    #[arg(long)]
    pub(crate) system_bundles: Option<PathBuf>,
    /// TASK-0260 P1: the disk the image is for — `qemu` (the image file is the disk) or a
    /// board (`bpi-f3`: its profile names the disk and the boot-ROM head's contents). The GPT
    /// is built for that disk: its backup at the disk's last sector.
    #[arg(long, default_value = "qemu")]
    pub(crate) target: String,
    /// The disk's size for `--target qemu` (bytes, or with a K/M/G suffix), e.g. the SDHCI
    /// lane's 4G; at least the layout's `NEXUS_DISK_BYTES` (448 MiB, the default).
    #[arg(long)]
    pub(crate) disk_bytes: Option<String>,
    /// A board's image profile (default: `config/board/<target>/image.toml`).
    #[arg(long)]
    pub(crate) board_profile: Option<PathBuf>,
    /// The loader's FIT for a board's `uboot` slot (TASK-0260B); without it the slot is zero.
    #[arg(long)]
    pub(crate) fit: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageVerifyArgs {
    /// Disk image to verify.
    #[arg(long, default_value = "build/nexus.img")]
    pub(crate) image: PathBuf,
    /// Expected OS-image verifying key (64 hex chars pubkey) OR a seed
    /// file via --key.
    #[arg(long, conflicts_with = "key")]
    pub(crate) pubkey: Option<String>,
    /// Seed file (64 hex chars) to derive the verifying key from.
    #[arg(long)]
    pub(crate) key: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImagePatchArgs {
    /// Disk image to patch in place.
    #[arg(long, default_value = "build/nexus.img")]
    pub(crate) image: PathBuf,
    /// Target boot partition: boot-a | boot-b.
    #[arg(long)]
    pub(crate) part: String,
    /// Flat boot image to write.
    #[arg(long)]
    pub(crate) kernel: PathBuf,
    /// OS-image signing key: 64 hex chars (Ed25519 seed).
    #[arg(long)]
    pub(crate) sign: PathBuf,
    /// Build id for the refreshed NXBD.
    #[arg(long)]
    pub(crate) build_id: String,
    /// Anti-downgrade index for the refreshed NXBD.
    #[arg(long, default_value_t = 0)]
    pub(crate) rollback_index: u32,
    /// RFC-0089 §12: re-pair the system volume with the refreshed boot
    /// image (`--part boot-a` ⇒ `system-a`, `boot-b` ⇒ `system-b`) from
    /// this bundle directory — the keep-blk/flasher write shape, so a
    /// kept disk never carries a volume the new NXBD digest unpairs.
    #[arg(long)]
    pub(crate) system_bundles: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageOtaArgs {
    /// Flat boot image to package.
    #[arg(long)]
    pub(crate) kernel: PathBuf,
    /// RFC-0090: emit a `boot-image-delta` container (kind 3) whose
    /// payload is the deterministic `.nxdelta` stream from THIS base
    /// image to `--kernel`. The base must be the image the device is
    /// RUNNING (the stream binds to the active NXBD's digest).
    #[arg(long)]
    pub(crate) delta_from: Option<PathBuf>,
    /// Output `.nxs` v2 container path.
    #[arg(short, long)]
    pub(crate) out: PathBuf,
    /// Publisher signing key (64 hex chars seed) — must be in the DEVICE
    /// anchor (policies/update-trust.toml) for the container to stage.
    #[arg(long)]
    pub(crate) sign_publisher: PathBuf,
    /// OS-image signing key (64 hex chars seed) for the embedded NXBD.
    #[arg(long)]
    pub(crate) sign_os: PathBuf,
    /// Deterministic build id (ASCII, ≤ 32 chars).
    #[arg(long)]
    pub(crate) build_id: String,
    /// Anti-downgrade index carried by manifest AND NXBD (must match).
    #[arg(long, default_value_t = 0)]
    pub(crate) rollback_index: u32,
    /// RFC-0089 §12 (TASK-0321): bundle-set container — the components
    /// become `[boot-image(-delta), system-volume, bundle…]`, the volume
    /// built from this directory of `.nxb` bundle directories and paired
    /// with `--kernel` through the NXSV.
    #[arg(long)]
    pub(crate) bundle_set: Option<PathBuf>,
    /// TASK-0035 P2: the ACTIVE volume (a bundle directory or a built disk
    /// image whose `system-a` is the device's volume) — bundles whose window
    /// digest is unchanged are left out of the set; the device reuses them.
    #[arg(long, requires = "bundle_set")]
    pub(crate) reuse_from: Option<PathBuf>,
    /// TASK-0035 P3: emit every CHANGED bundle as a `bundle-delta` (kind 4,
    /// RFC-0090 `.nxdelta` against the ACTIVE volume's window of the same
    /// bundle) instead of a full window; implies `--reuse-from` for the
    /// unchanged ones. Bundles new to the volume still ship in full.
    #[arg(long, requires = "bundle_set")]
    pub(crate) delta_from_volume: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageFixturesArgs {
    /// Flat boot image for the REAL os-B container (the crown-proof flip
    /// boots these bytes — a build-id trailer sector makes them genuinely
    /// different from the running slot-A image).
    #[arg(long)]
    pub(crate) kernel: PathBuf,
    /// Output nxfs data-partition seed image (consumed by `image build
    /// --data`).
    #[arg(long)]
    pub(crate) data_out: PathBuf,
    /// Data partition size in MiB (must match the layout SSOT).
    #[arg(long, default_value_t = 128)]
    pub(crate) data_mib: u64,
    /// OS-image signing key seed (NXBDs).
    #[arg(long)]
    pub(crate) sign_os: PathBuf,
    /// Publisher signing key seed (manifests; the device anchor).
    #[arg(long)]
    pub(crate) sign_publisher: PathBuf,
    /// Build id of the RUNNING image (os-B derives `<id>-B`).
    #[arg(long)]
    pub(crate) build_id: String,
    /// TASK-0321 P3: bundle directories (`<dir>/<svc>/bundle.toml` +
    /// payloads) of the NEXT system volume; emits `bundle-set.nxs` =
    /// os-B + system-volume + bundles (RFC-0089 §12.4).
    #[arg(long)]
    pub(crate) system_bundles: Option<PathBuf>,
    /// TASK-0321 P4: the FACTORY bundle directories (the volume the device
    /// runs); bundles whose window digest is unchanged are left out of
    /// `bundle-set.nxs` so the device reuses them from its active volume.
    #[arg(long, requires = "system_bundles")]
    pub(crate) reuse_from: Option<PathBuf>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ImageBackstopArgs {
    /// Built disk image to arm in place.
    #[arg(long, default_value = "build/nexus.img")]
    pub(crate) image: PathBuf,
    /// Backstop kind: `tamper` (valid NXBD, one payload byte flipped AFTER
    /// the descriptor landed → loader rejects `digest`) or `downgrade`
    /// (fully valid slot at rollback index 0, below the factory floor →
    /// loader rejects `rollback 0 < min <floor>`).
    #[arg(long)]
    pub(crate) kind: String,
    /// Flat boot image to plant in boot-b.
    #[arg(long)]
    pub(crate) kernel: PathBuf,
    /// OS-image signing key: 64 hex chars (Ed25519 seed).
    #[arg(long)]
    pub(crate) sign: PathBuf,
    /// Build id for the planted NXBD (distinct from the boot-a id so the
    /// uart names which image the loader rejected).
    #[arg(long)]
    pub(crate) build_id: String,
    #[arg(long)]
    pub(crate) json: bool,
}
