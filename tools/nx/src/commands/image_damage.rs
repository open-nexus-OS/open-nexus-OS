// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `nx image damage` (RFC-0139) — overwrites named blocks of the
//! statefs store in a disk image's `state` partition with a fixed non-zero
//! pattern, so a QEMU lane can prove that the next boot finds the damage,
//! repairs it and says so. The blocks come from `statefs::locate()`, the
//! same reader the store mounts with; every target is located before the
//! first write, so damaging one superblock never hides the next target.
//! OWNERS: @tools-team @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/image_damage_cli.rs (process boundary); the QEMU
//!   lane `ci-os-statefs-damage` is the live proof.

use serde_json::json;

use crate::cli_image::ImageDamageArgs;
use crate::commands::image::{part, FileBlockDevice, SECTOR};
use crate::error::{ExecResult, ExitClass, NxError};

use storage::gpt::{parse_gpt, PartitionView, GUID_NEXUS_STATE};
use storage::BlockDevice;

/// What a damaged block reads as: no magic, no valid checksum, not blank.
const PATTERN: u8 = 0xA5;

pub(crate) fn handle_damage(args: ImageDamageArgs) -> ExecResult {
    if args.part != "state" {
        return Err(NxError::new(ExitClass::Usage, "image: damage knows --part state only"));
    }
    let reject = |what: String| NxError::new(ExitClass::ValidationReject, what);
    let dev = FileBlockDevice::open_rw(&args.image).map_err(|err| {
        NxError::new(
            ExitClass::MissingDependency,
            format!("image: open {}: {err}", args.image.display()),
        )
    })?;
    let parts = parse_gpt(&dev).map_err(|e| reject(format!("image: gpt parse failed ({e:?})")))?;
    let state = part(&parts, &GUID_NEXUS_STATE, "state")?;
    let mut view = PartitionView::new(dev, &state)
        .map_err(|e| reject(format!("image: state partition out of range ({e:?})")))?;
    let at = statefs::locate(&view)
        .map_err(|e| reject(format!("image: no container v3 store in `state` ({e:?})")))?;

    let mut blocks = Vec::with_capacity(args.statefs.len());
    for target in &args.statefs {
        let block = match target.as_str() {
            "sb0" => Some(at.superblock_near),
            "sb1" => Some(at.superblock_far),
            "snapshot" => at.snapshot_block(),
            "tail" => at.tail_block(),
            _ => {
                return Err(NxError::new(
                    ExitClass::Usage,
                    "image: --statefs must be sb0, sb1, snapshot or tail",
                ))
            }
        };
        let block = block.ok_or_else(|| {
            reject(format!("image: the store has no {target} block (snapshot within one block, or nothing appended)"))
        })?;
        blocks.push((target.as_str(), block));
    }
    let io = |e| NxError::new(ExitClass::Internal, format!("image: damage io ({e:?})"));
    for (_, block) in &blocks {
        view.write_block(*block, &[PATTERN; SECTOR]).map_err(io)?;
    }
    view.sync().map_err(io)?;

    let named: Vec<String> =
        blocks.iter().map(|(target, block)| format!("{target}={block}")).collect();
    Ok((
        ExitClass::Success,
        format!("image: damaged statefs gen={} ({})", at.generation, named.join(" ")),
        args.json,
        Some(json!({
            "image": args.image.display().to_string(),
            "part": args.part,
            "generation": at.generation,
            "snapshot_bytes": at.snapshot_bytes,
            "blocks": blocks
                .iter()
                .map(|(target, block)| json!({ "target": target, "block": block }))
                .collect::<Vec<_>>(),
        })),
    ))
}
