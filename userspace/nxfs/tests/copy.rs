// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The copy contract of the nxfs engine (RFC-0072 `OP_COPY`): a copy
//! holds every byte of its source whatever the size is, is a file of its own,
//! and leaves nothing behind when it cannot be made.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage (deterministic, public API only);
//! every cut of a copy's writes: `crash_injection.rs`

use nxfs::{MkfsOptions, Nxfs, NxfsError, LOGICAL_BLOCK_SIZE};
use storage::MemBlockDevice;

fn volume(blocks: u64) -> Nxfs<MemBlockDevice> {
    let device = MemBlockDevice::new(LOGICAL_BLOCK_SIZE, blocks);
    Nxfs::mkfs(device, MkfsOptions::default()).expect("mkfs")
}

fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Nine MiB and an odd tail: the service once read four MiB of the source,
/// wrote them and answered that it was done.
#[test]
fn a_copy_holds_every_byte_and_is_its_own_file() {
    let mut fs = volume(8192);
    fs.mkdir("/dir").expect("mkdir");
    for (at, len) in [0, 1, LOGICAL_BLOCK_SIZE, 9 * 1024 * 1024 + 77].into_iter().enumerate() {
        let (from, to) = (format!("/from-{at}"), format!("/dir/to-{at}"));
        let data = content(len);
        fs.create(&from).expect("create");
        fs.write(&from, 0, &data).expect("write");
        fs.copy(&from, &to).expect("copy");
        assert_eq!(fs.stat(&to).expect("stat").1, len as u64);
        assert!(fs.read(&to, 0, len + 1).expect("read") == data, "{len} bytes");
        fs.write(&from, 0, b"changed").expect("write");
        assert!(fs.read(&to, 0, len + 1).expect("read") == data, "{len} bytes, source changed");
        fs.remove(&from).expect("remove");
    }
    // What the next start reads from the disk is the same.
    let fs = Nxfs::mount(fs.into_device()).expect("mount");
    let len = 9 * 1024 * 1024 + 77;
    assert!(fs.read("/dir/to-3", 0, len + 1).expect("read") == content(len));
}

/// A copy that cannot be made leaves no name and no block behind.
#[test]
fn test_reject_copy_leaves_nothing_behind() {
    // 158 data blocks: the source and one copy fit, a second copy does not.
    let mut fs = volume(256);
    let data = content(60 * LOGICAL_BLOCK_SIZE);
    fs.mkdir("/dir").expect("mkdir");
    fs.create("/f").expect("create");
    fs.write("/f", 0, &data).expect("write");
    assert_eq!(fs.copy("/dir", "/other"), Err(NxfsError::IsDir));
    assert_eq!(fs.copy("/none", "/other"), Err(NxfsError::NotFound));
    assert_eq!(fs.copy("/f", "/none/f"), Err(NxfsError::NotFound));
    assert_eq!(fs.copy("/f", "/dir"), Err(NxfsError::Exists));
    assert_eq!(fs.copy("/f", "/f"), Err(NxfsError::Exists));
    fs.copy("/f", "/first").expect("it fits");
    assert_eq!(fs.copy("/f", "/second"), Err(NxfsError::NoSpace));
    assert_eq!(fs.stat("/second").map(|_| ()), Err(NxfsError::NotFound));
    fs.remove("/first").expect("remove");
    fs.copy("/f", "/second").expect("no block was lost");
    assert!(fs.read("/second", 0, data.len()).expect("read") == data);
}
