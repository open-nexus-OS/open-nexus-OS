// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The chip's firmware as this process carries it: the one image out of the published container that
//! fits the board's chip, so that the other four are in no process's memory. Whether it may run is
//! the chip crate's decision (its digest, at every start).

const CONTAINER: &[u8] = include_bytes!("../../../../../resources/firmware/wlan/rtw8852b_fw-2.bin");
/// The container's row for cut 1, normal operation (`resources/firmware/wlan/README.md`).
const AT: usize = 54_128;
const BYTES: usize = 327_080;

/// The image.
pub static IMAGE: [u8; BYTES] = match CONTAINER.split_at(AT).1.first_chunk::<BYTES>() {
    Some(image) => *image,
    None => panic!("the container ends before the image does"),
};
