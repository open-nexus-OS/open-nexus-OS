// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `bus/diag` sink (RFC-0128 §7): the pattern is verified in any split of the
//! stream, and a wrong byte, a short or a long stream answers `ok = false` with the count seen.
//! OWNERS: @runtime
//! TEST_COVERAGE: this file

use dsoftbus_core::diag;

#[test]
fn diag_sink_verifies_the_pattern_in_any_split() {
    let n = 1000u32;
    let mut stream = n.to_le_bytes().to_vec();
    stream.extend((0..n).map(diag::pattern_byte));
    for split in [1usize, 3, 4, 5, 251, 999] {
        let mut sink = diag::Sink::new();
        for chunk in stream.chunks(split) {
            sink.feed(chunk);
        }
        assert_eq!(diag::decode_answer(&sink.answer()), Some((n, true)), "split {split}");
    }
    // A wrong byte, a short stream, a long stream: counted, not ok.
    let mut bad = stream.clone();
    bad[100] ^= 1;
    let mut sink = diag::Sink::new();
    sink.feed(&bad);
    assert_eq!(diag::decode_answer(&sink.answer()), Some((n, false)));
    let mut short = diag::Sink::new();
    short.feed(&stream[..stream.len() - 1]);
    assert_eq!(diag::decode_answer(&short.answer()), Some((n - 1, false)));
    let mut long = diag::Sink::new();
    long.feed(&stream);
    long.feed(&[diag::pattern_byte(n)]);
    assert_eq!(diag::decode_answer(&long.answer()), Some((n + 1, false)));
    assert_eq!(diag::decode_answer(&[0, 0, 0, 0, 2]), None);
    assert_eq!(diag::decode_answer(&[0, 0, 0]), None);
    assert_eq!(diag::ANSWER_LEN, 5);
}
