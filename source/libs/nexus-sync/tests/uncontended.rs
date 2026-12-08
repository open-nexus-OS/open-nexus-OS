// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: An uncontended lock never goes to the system (TASK-0366 P1's gate). One test in
//! its own process: the count is the process's.

use nexus_sync::{kernel_waits, Condvar, Mutex, Once};

#[test]
fn an_uncontended_lock_a_notify_to_nobody_and_a_done_once_make_no_kernel_call() {
    let lock = Mutex::new(0_u64);
    let nobody = Condvar::new();
    let once = Once::new();
    let before = kernel_waits();
    for _ in 0..10_000 {
        *lock.lock() += 1;
        nobody.notify_one();
        nobody.notify_all();
        once.call_once(|| {});
        assert!(lock.try_lock().is_some());
    }
    assert_eq!(*lock.lock(), 10_000);
    assert_eq!(kernel_waits(), before, "a lock without contention went to the system");
}
