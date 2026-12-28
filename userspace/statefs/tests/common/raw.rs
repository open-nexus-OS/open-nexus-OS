// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Fixture injection for container v3: append raw record bytes at
//! a stream position of the active region, framed by the writer's rule (a
//! fresh header when the stream enters a block, the header kept otherwise).
//! For records the engine API refuses to write.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: helper for tests/crash_injection.rs and tests/damage/

use statefs::frame::{first_rec_for, BlockHeader, BLOCK_HEADER_LEN};
use storage::{BlockDevice, MemBlockDevice};

/// Append `bytes` at stream position `head` of the active region; returns
/// the new head.
pub fn append_raw(device: &mut MemBlockDevice, head: usize, bytes: &[u8]) -> usize {
    let at = statefs::locate(device).expect("a container v3 store");
    let p = at.payload;
    let end = head + bytes.len();
    let mut buf = vec![0u8; at.block_size];
    let mut s = head;
    let mut off = 0usize;
    while s < end {
        let index = s / p;
        let o = s % p;
        let n = core::cmp::min(p - o, end - s);
        let block = at.active_first + index as u64;
        if o == 0 {
            buf.fill(0);
            let boundary = if s == head { head } else { end };
            let header = BlockHeader {
                generation: at.generation,
                index: index as u32,
                first_rec: first_rec_for(s, p, boundary),
            };
            header.encode_into(&mut buf);
        } else {
            device.read_block(block, &mut buf).expect("read");
        }
        buf[BLOCK_HEADER_LEN + o..BLOCK_HEADER_LEN + o + n].copy_from_slice(&bytes[off..off + n]);
        device.write_block(block, &buf).expect("write");
        s += n;
        off += n;
    }
    end
}
