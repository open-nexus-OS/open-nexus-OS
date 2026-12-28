// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the heap probe's plan (TASK-0111 P0): which process proves what, on which machine.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use heap_probe::{grows, growth, refused_request, Growth, BLOCKS, BLOCK_BYTES, GROW_BYTES};

const MIB: u64 = 1 << 20;

#[test]
fn a_limited_process_is_refused_its_whole_limit() {
    assert_eq!(refused_request(80 * MIB), Some(80 << 20));
    assert_eq!(refused_request(1), Some(1));
}

#[test]
fn test_reject_a_process_without_a_limit() {
    assert_eq!(refused_request(u64::MAX), None);
    assert_eq!(refused_request(0), None);
    // A length no allocation can have would be refused by the caller, not by the limit.
    assert_eq!(refused_request(1 << 63), None);
    assert!(!grows(u64::MAX));
}

#[test]
fn the_blocks_are_the_growth_and_none_gets_its_own_mapping() {
    assert_eq!(BLOCKS as u64 * BLOCK_BYTES as u64, GROW_BYTES);
    assert!(BLOCK_BYTES < 1 << 20);
}

#[test]
fn each_machine_has_one_process_that_grows_or_says_why_not() {
    // The lanes' machine; a quarter of it is the undeclared limit.
    assert_eq!(growth(320 * MIB, 80 * MIB), Growth::Skipped);
    // The lane with many apps: a quarter is not enough, so the need is declared.
    assert_eq!(growth(1024 * MIB, 256 * MIB), Growth::Declared);
    assert!(!grows(256 * MIB));
    // A board: the undeclared app may grow that far already.
    assert_eq!(growth(4096 * MIB, 1024 * MIB), Growth::ByDefault);
    assert!(grows(1024 * MIB));
}
