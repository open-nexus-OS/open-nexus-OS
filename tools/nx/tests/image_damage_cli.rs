// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `nx image damage` at the process boundary (RFC-0139): a store
//! written into a built image's `state` partition is damaged where the
//! command says, the next mount finds exactly that damage and loses
//! nothing; a blank partition and an unknown target are refused without a
//! write. Synthetic keys and values only.
//! OWNERS: @tools-team @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Output};

use statefs::{JournalEngine, SuperblockState};
use storage::{BlockDevice, BlockError};

#[path = "common/payload_fixture.rs"]
mod payload_fixture;

fn run_nx(args: &[&str], cwd: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nx")).args(args).current_dir(cwd).output().expect("nx runs")
}

/// The `state` partition of an image file as a block device (never the
/// whole image in memory).
struct StatePart {
    file: RefCell<File>,
    first: u64,
    blocks: u64,
}

impl StatePart {
    fn open(image: &Path) -> Self {
        let layout = storage::layout::plan().expect("layout");
        let state = layout.iter().find(|p| p.name == "state").expect("state in the layout");
        let file = OpenOptions::new().read(true).write(true).open(image).expect("open image");
        Self {
            file: RefCell::new(file),
            first: state.first_lba,
            blocks: state.last_lba - state.first_lba + 1,
        }
    }
    fn seek(&self, block: u64) -> Result<(), BlockError> {
        if block >= self.blocks {
            return Err(BlockError::OutOfRange);
        }
        let at = SeekFrom::Start((self.first + block) * 512);
        self.file.borrow_mut().seek(at).map(|_| ()).map_err(|_| BlockError::IoError)
    }
}

impl BlockDevice for StatePart {
    fn block_size(&self) -> usize {
        512
    }
    fn block_count(&self) -> u64 {
        self.blocks
    }
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), BlockError> {
        self.seek(block)?;
        self.file.borrow_mut().read_exact(buf).map_err(|_| BlockError::IoError)
    }
    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), BlockError> {
        self.seek(block)?;
        self.file.borrow_mut().write_all(buf).map_err(|_| BlockError::IoError)
    }
    fn sync(&mut self) -> Result<(), BlockError> {
        Ok(())
    }
}

fn build_image(dir: &Path) {
    std::fs::write(dir.join("os.seed"), "0b".repeat(32)).expect("os seed");
    std::fs::write(dir.join("kernel.bin"), payload_fixture::payload(300_000, 0)).expect("kernel");
    let args = ["image", "build", "--kernel", "kernel.bin", "--out", "d.img", "--sign", "os.seed"];
    let out = run_nx(&[&args[..], &["--build-id", "dev-A"]].concat(), dir);
    assert!(out.status.success(), "build: {out:?}");
}

fn damage(dir: &Path, targets: &[&str]) -> Output {
    let mut args = vec!["image", "damage", "--image", "d.img", "--part", "state", "--json"];
    for target in targets {
        args.extend(["--statefs", target]);
    }
    run_nx(&args, dir)
}

#[test]
fn damage_hits_the_named_blocks_and_the_next_mount_repairs_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    build_image(dir.path());
    let image = dir.path().join("d.img");

    // A blank partition holds no store: refused, nothing written.
    let out = damage(dir.path(), &["sb0"]);
    assert!(!out.status.success(), "blank store: {out:?}");

    // Two generations: the snapshot (four blocks) and a record behind it.
    let mut engine = JournalEngine::open(StatePart::open(&image)).expect("open");
    engine.put("/state/test/wide", &[0x57; 1500]).expect("put");
    engine.put("/state/test/a", b"one").expect("put");
    engine.compact_now().expect("compact");
    engine.put("/state/test/b", b"two").expect("put");
    drop(engine);

    // An unknown target is refused before any write.
    let out = damage(dir.path(), &["sb0", "everything"]);
    assert!(!out.status.success(), "unknown target: {out:?}");
    let engine = JournalEngine::open(StatePart::open(&image)).expect("mount");
    assert!(!engine.mount_report().damaged(), "a refused call wrote nothing");
    drop(engine);

    let out = damage(dir.path(), &["sb0", "snapshot"]);
    assert!(out.status.success(), "damage: {out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(v["data"]["blocks"][0]["block"], 0);
    assert_eq!(v["data"]["generation"], 2);

    // What the lane's second boot sees.
    let mut engine = JournalEngine::open(StatePart::open(&image)).expect("mount");
    let report = engine.mount_report().clone();
    assert_eq!((report.bad_blocks, report.gaps, report.exact), (1, 1, true), "{report:?}");
    assert_eq!(report.superblock, SuperblockState::PrimaryBad);
    assert_eq!(engine.get("/state/test/wide").expect("get"), [0x57u8; 1500]);
    assert_eq!(engine.get("/state/test/b").expect("get"), b"two");
    engine.heal_now().expect("heal");
    drop(engine);
    let mut engine = JournalEngine::open(StatePart::open(&image)).expect("mount");
    assert!(!engine.mount_report().damaged());
    // Nothing is appended yet: there is no tail block to damage.
    assert!(!damage(dir.path(), &["tail"]).status.success());
    // A record long enough to end in a block behind the snapshot's last.
    engine.put("/state/test/c", &[0x43; 700]).expect("put");
    drop(engine);

    // The far copy and the tail block: the record in it is the only loss.
    let out = damage(dir.path(), &["sb1", "tail"]);
    assert!(out.status.success(), "damage: {out:?}");
    let engine = JournalEngine::open(StatePart::open(&image)).expect("mount");
    assert_eq!(engine.mount_report().superblock, SuperblockState::SecondaryBad);
    assert_eq!(engine.get("/state/test/a").expect("get"), b"one");
    assert_eq!(engine.get("/state/test/b").expect("get"), b"two");
    assert!(engine.get("/state/test/c").is_err(), "the record in the damaged block is gone");
}
