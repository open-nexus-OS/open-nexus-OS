// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The network driver's shell against a mock device and a mock kernel: what happens in which
//! order, when the process may sleep, who may end it.

use alloc::string::ToString;
use alloc::vec::Vec;

use super::*;

/// The harness's sender id, as `control::from_harness` knows it.
fn harness() -> u64 {
    nexus_abi::service_id_from_name(b"selftest-client")
}

#[derive(Debug, PartialEq, Eq)]
enum Did {
    Line(String),
    Complete(u32),
    Notify(u32),
}

#[derive(Default)]
struct Sys(Vec<Did>);

impl Kernel for Sys {
    fn line(&mut self, line: &str) {
        self.0.push(Did::Line(line.to_string()));
    }
    fn complete(&mut self, irq: u32, _proof: Drained) {
        self.0.push(Did::Complete(irq));
    }
    fn notify(&mut self, stack: u32) {
        self.0.push(Did::Notify(stack));
    }
}

fn line(text: &str) -> Did {
    Did::Line(text.to_string())
}

/// A device that does what the test wrote down.
#[derive(Default)]
struct Mock {
    /// Steps of the start still to come.
    starts: Vec<bool>,
    absent: bool,
    passed: Passed,
    pass_fails: bool,
    /// `sleep_arm`'s answers, last first; empty = may sleep.
    arms: Vec<Result<bool, &'static str>>,
    counts: (u64, u64),
    state: u32,
    wakes: Vec<Wake>,
    windows: u32,
    settled: bool,
    said: core::cell::RefCell<Vec<String>>,
}

impl NetDriver for Mock {
    type Fault = &'static str;
    const NAME: &'static str = "mockd";
    const UP: &'static str = "net: mock up";

    fn start(&mut self, _now: u64) -> Option<bool> {
        self.starts.pop()
    }
    fn pass(
        &mut self,
        _now: u64,
        wake: Wake,
        complete: &mut dyn FnMut(Drained),
    ) -> Option<Result<Passed, &'static str>> {
        if self.absent {
            return None;
        }
        self.wakes.push(wake);
        if self.pass_fails {
            return Some(Err("ring"));
        }
        if wake.irq {
            complete(Drained::after_acknowledge_and_drain());
        }
        Some(Ok(self.passed))
    }
    fn sleep_arm(&mut self) -> Result<bool, &'static str> {
        self.arms.pop().unwrap_or(Ok(true))
    }
    fn irq(&self) -> u32 {
        7
    }
    fn stack(&self) -> Option<u32> {
        Some(40)
    }
    fn stack_state(&self) -> Option<u32> {
        (!self.absent).then_some(self.state)
    }
    fn counts(&self) -> (u64, u64) {
        self.counts
    }
    fn running(&self) -> bool {
        true
    }
    fn window(&mut self, _hops: &Hops) {
        self.windows += 1;
    }
    fn hop_detail(&self, _hop: Hop, by: &'static str) -> String {
        format!(" by={by}")
    }
    fn settled(&mut self) -> bool {
        self.settled
    }
    fn say_stats(&self, bad: u64) {
        self.said.borrow_mut().push(format!("stats bad={bad}"));
    }
    fn say_fault(&self, fault: &'static str) {
        self.said.borrow_mut().push(format!("fault {fault}"));
    }
}

#[test]
fn a_wake_is_one_pass_completed_told_and_slept_on() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock {
        passed: Passed { notify: true, ..Passed::default() },
        counts: (1, 2),
        state: STATE_ATTACHED,
        ..Mock::default()
    });
    shell.on_irq();
    shell.on_ring();
    assert!(shell.drained(5_000, &mut sys), "nothing is left to do");
    assert_eq!(shell.dev.wakes, [Wake { irq: true, ring: true, deadline: false }]);
    assert_eq!(
        sys.0,
        [
            Did::Complete(7),
            line("mockd: chain N3 tx n=1 by=irq+ring t_us=5"),
            line("mockd: chain N4 rx n=1 by=irq+ring t_us=5"),
            line("mockd: chain N4 rx n=2 by=irq+ring t_us=5"),
            Did::Notify(40),
            line("net: mock up"),
        ]
    );
    // The next pass was not a wake, and the stack's verdict is said once.
    sys.0.clear();
    shell.dev.passed = Passed::default();
    assert!(shell.drained(6_000, &mut sys));
    assert_eq!(shell.dev.wakes[1], Wake::default());
    assert!(sys.0.is_empty(), "{:?}", sys.0);
}

#[test]
fn the_shell_parks_only_after_sleep_arm() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock { arms: vec_of([Ok(true), Ok(false)]), ..Mock::default() });
    assert!(!shell.drained(0, &mut sys), "the rings were not empty");
    assert!(shell.drained(0, &mut sys));
    // A pass that asks for another one is not asked whether it may sleep.
    shell.dev.passed.again = true;
    shell.dev.arms = vec_of([Ok(true)]);
    assert!(!shell.drained(0, &mut sys));
    assert_eq!(shell.dev.arms.len(), 1);
}

fn vec_of<const N: usize>(v: [Result<bool, &'static str>; N]) -> Vec<Result<bool, &'static str>> {
    v.into_iter().collect()
}

#[test]
fn what_fires_during_the_start_waits_for_the_first_pass() {
    let mut sys = Sys::default();
    let mut shell =
        Shell::new(Mock { starts: [true, false].into_iter().collect(), ..Mock::default() });
    shell.on_ring();
    shell.on_deadline();
    assert!(shell.drained(0, &mut sys), "the start waits for its deadline");
    assert!(shell.dev.wakes.is_empty() && shell.dev.windows == 0);
    shell.on_deadline();
    assert!(!shell.drained(0, &mut sys), "the device runs and wants its first pass");
    assert_eq!(shell.dev.windows, 1);
    assert!(shell.drained(0, &mut sys));
    assert_eq!(shell.dev.wakes, [Wake { irq: false, ring: true, deadline: false }]);
}

#[test]
fn a_fault_is_said_with_the_counters_and_told_to_the_stack() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock { pass_fails: true, ..Mock::default() });
    shell.on_irq();
    assert!(shell.drained(0, &mut sys));
    assert_eq!(*shell.dev.said.borrow(), ["fault ring", "stats bad=0"]);
    assert_eq!(sys.0, [Did::Notify(40)], "the line is not completed: it stays masked");

    let mut shell = Shell::new(Mock { arms: vec_of([Err("arm")]), ..Mock::default() });
    assert!(shell.drained(0, &mut sys));
    assert_eq!(*shell.dev.said.borrow(), ["fault arm", "stats bad=0"]);
}

#[test]
fn a_link_that_came_up_opens_the_window_and_says_the_counters() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock {
        passed: Passed { link_up: true, report: true, ..Passed::default() },
        settled: true,
        ..Mock::default()
    });
    assert!(shell.drained(0, &mut sys));
    assert_eq!(shell.dev.windows, 1);
    assert_eq!(shell.dev.said.borrow().len(), 2, "the link's report and the pass's own");
}

#[test]
fn a_refused_device_is_said_once() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock { state: STATE_REFUSED, ..Mock::default() });
    assert!(shell.drained(0, &mut sys));
    assert!(shell.drained(0, &mut sys));
    assert_eq!(sys.0, [line("mockd: attach refused (state=0x100)")]);
}

#[test]
fn without_a_device_the_process_answers_and_sleeps() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock { absent: true, ..Mock::default() });
    shell.on_ring();
    assert!(shell.drained(0, &mut sys));
    let asked = shell.request(&control::request(control::OP_STATS), harness(), &mut sys);
    assert_eq!(asked, Asked::Answer(control::answer(control::OP_STATS, control::STATUS_OK)));
    assert!(sys.0.is_empty());
}

#[test]
fn the_harness_ends_the_driver_with_its_device_running() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock { counts: (3, 9), ..Mock::default() });
    let frame = control::request(control::OP_SELFTEST_CRASH);
    assert_eq!(shell.request(&frame, harness(), &mut sys), Asked::Crash);
    assert_eq!(sys.0, [line("mockd: selftest crash requested (running=1 rx=9)")]);
}

#[test]
fn test_reject_crash_from_a_foreign_sender() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock::default());
    let frame = control::request(control::OP_SELFTEST_CRASH);
    assert_eq!(shell.request(&frame, harness() ^ 1, &mut sys), Asked::Nothing);
    assert_eq!(sys.0, [line("mockd: crash denied (foreign sender)")]);
    // It and a frame that is none of the wire's are counted, not answered.
    assert_eq!(shell.request(b"??", harness(), &mut sys), Asked::Nothing);
    let _ = shell.request(&control::request(control::OP_STATS), harness(), &mut sys);
    assert_eq!(*shell.dev.said.borrow(), ["stats bad=2"]);
}

/// A surface holds a radio's request endpoint: it makes the process that faces the air say nothing.
#[test]
fn test_reject_stats_from_a_foreign_sender() {
    let mut sys = Sys::default();
    let mut shell = Shell::new(Mock::default());
    let frame = control::request(control::OP_STATS);
    assert_eq!(shell.request(&frame, harness() ^ 1, &mut sys), Asked::Nothing);
    assert!(shell.dev.said.borrow().is_empty() && sys.0.is_empty());
}

#[test]
fn every_combination_of_wakes_has_its_word() {
    let mut words: Vec<&str> = (0..8u8)
        .map(|b| Wake { irq: b & 1 != 0, ring: b & 2 != 0, deadline: b & 4 != 0 }.by())
        .collect();
    words.sort_unstable();
    words.dedup();
    assert_eq!(words.len(), 8);
}
