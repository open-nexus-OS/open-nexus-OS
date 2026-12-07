// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the example pictures of a home (RFC-0123 §7): three landscapes and a sign with a
//! transparent ground, drawn by `tools/make-home-pictures.py` — real JPEG and PNG files, so
//! the picture viewer and the file manager's thumbnails have something to decode on a new
//! system. One of them has the reference size of the open gate (24 MP), larger than a picture
//! kept whole: zoomed in, it is shown in tiles. A home made before them receives them once
//! ([`LAYOUT`]); pictures a user removed are never brought back.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 3 unit tests here (a home made as an image, once per home, a home too small);
//!   QEMU line `nxfsd: home pictures (n=)`; the files decode in the decoder's corpus test
//!   (`picture-decode/tests/home_pictures.rs`)

use nxfs::Nxfs;
use storage::BlockDevice;

/// The version of the home's example content. A home records the one it holds in [`MARK`].
pub const LAYOUT: u8 = b'2';
/// Where a home records its layout version (a dot-file: not listed unless asked for).
pub const MARK: &str = "/.home-layout";

/// The pictures, by their path in the home.
pub const PICTURES: &[(&str, &[u8])] = &[
    ("/Bilder/Bergsee.jpg", include_bytes!("seed/Bergsee.jpg")),
    ("/Bilder/Gipfel.jpg", include_bytes!("seed/Gipfel.jpg")),
    ("/Bilder/Abendsee.jpg", include_bytes!("seed/Abendsee.jpg")),
    ("/Bilder/Zeichen.png", include_bytes!("seed/Zeichen.png")),
];

/// Gives a home its example pictures, once: `None` for a home that records this layout —
/// it is left alone, also when its user removed them — else how many were written. A home
/// made as an image holds no folders, so a picture's folder is made with it. A picture that
/// cannot be written whole is taken back, and the layout is then not recorded: the next
/// mount tries again.
pub fn lay_out<D: BlockDevice>(fs: &mut Nxfs<D>) -> Option<u32> {
    if fs.read(MARK, 0, 1).is_ok_and(|held| held.first() == Some(&LAYOUT)) {
        return None;
    }
    let (mut written, mut whole) = (0u32, true);
    for (path, bytes) in PICTURES {
        if fs.stat(path).is_ok() {
            continue;
        }
        if let Some((folder, _)) = path.rsplit_once('/').filter(|(folder, _)| !folder.is_empty()) {
            if fs.stat(folder).is_err() {
                let _ = fs.mkdir(folder);
            }
        }
        if fs.create(path).is_ok() && fs.write(path, 0, bytes).is_ok() {
            written += 1;
        } else {
            let _ = fs.remove(path);
            whole = false;
        }
    }
    if whole && (fs.stat(MARK).is_ok() || fs.create(MARK).is_ok()) {
        let _ = fs.write(MARK, 0, &[LAYOUT]);
    }
    Some(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxfs::MkfsOptions;
    use storage::MemBlockDevice;

    fn home(blocks: u64) -> Nxfs<MemBlockDevice> {
        let device = MemBlockDevice::new(nxfs::LOGICAL_BLOCK_SIZE, blocks);
        Nxfs::mkfs(device, MkfsOptions::default()).expect("mkfs")
    }

    #[test]
    fn a_home_made_as_an_image_gets_the_folder_and_every_picture() {
        // The lanes' and the board's home is an image holding `/updates` alone.
        let mut fs = home(8 * 1024);
        fs.mkdir("/updates").expect("mkdir");
        assert_eq!(lay_out(&mut fs), Some(PICTURES.len() as u32));
        for (path, bytes) in PICTURES {
            let held = fs.read(path, 0, bytes.len() + 1).expect("the picture is there");
            assert!(held == *bytes, "{path} holds other bytes");
        }
    }

    #[test]
    fn a_home_is_laid_out_once_and_a_removed_picture_stays_removed() {
        let mut fs = home(8 * 1024);
        assert_eq!(lay_out(&mut fs), Some(PICTURES.len() as u32));
        fs.remove(PICTURES[0].0).expect("remove");
        assert_eq!(lay_out(&mut fs), None);
        assert!(fs.stat(PICTURES[0].0).is_err(), "the user's removal holds");
    }

    #[test]
    fn a_home_too_small_keeps_no_half_picture_and_is_asked_again() {
        // A home filled up to its last 96 KiB: not every picture can be held.
        let mut fs = home(1024);
        let filler = [0x5Au8; 32 * 1024];
        let mut files = 0;
        loop {
            let path = format!("/fill{files}");
            if fs.create(&path).is_err() || fs.write(&path, 0, &filler).is_err() {
                let _ = fs.remove(&path);
                break;
            }
            files += 1;
        }
        for freed in files - 3..files {
            fs.remove(&format!("/fill{freed}")).expect("remove");
        }
        let written = lay_out(&mut fs).expect("not laid out yet");
        assert!((written as usize) < PICTURES.len());
        for (path, bytes) in PICTURES {
            if let Ok((_, size)) = fs.stat(path) {
                assert_eq!(size, bytes.len() as u64, "{path} is held whole or not at all");
            }
        }
        assert!(lay_out(&mut fs).is_some(), "the layout is not recorded");
    }
}
