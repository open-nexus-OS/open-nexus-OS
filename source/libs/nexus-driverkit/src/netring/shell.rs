// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The network driver's process around its device (RFC-0105 §1 "the driver process"): one pass per
//! wake, the interrupt completed with the pass's proof, at most one notify to the stack, sleep only
//! when the device's `sleep_arm` agrees; the stack's verdict on the device, the chain's hop lines,
//! the two control requests, a fault. What is a device's own (its registers, its start, its lines)
//! is behind [`NetDriver`].
//!
//! CONTEXT: pure, so a mock drives it on the host; what it does to the system goes through
//! [`Kernel`]. The endpoints, the timer and the loop are bound in `nexus_ipc::netdev::serve`.
//! OWNERS: @runtime @drivers
//! STATUS: Functional (TASK-0249 P1)
//! TEST_COVERAGE: `tests` below; emacd and virtionetd on it (their QEMU lanes, the board)

use alloc::format;
use alloc::string::String;

use super::control;
use super::hops::{Hop, Hops};
use super::{Drained, STATE_ATTACHED, STATE_REFUSED};

/// What woke the driver since its last pass. All false: a pass the last one asked for (`again`, or
/// `sleep_arm` said not to park), not a wake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wake {
    /// The interrupt line was delivered (the kernel masks it until it is completed).
    pub irq: bool,
    /// The stack's doorbell.
    pub ring: bool,
    /// The device's deadline ran.
    pub deadline: bool,
}

impl Wake {
    /// The word a hop line carries.
    pub const fn by(self) -> &'static str {
        match (self.irq, self.ring, self.deadline) {
            (false, false, false) => "again",
            (true, false, false) => "irq",
            (false, true, false) => "ring",
            (false, false, true) => "deadline",
            (true, true, false) => "irq+ring",
            (true, false, true) => "irq+deadline",
            (false, true, true) => "ring+deadline",
            (true, true, true) => "irq+ring+deadline",
        }
    }
}

/// What a pass asks of the shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Passed {
    /// Send the stack ONE notify (frames, buffers, or the link word changed).
    pub notify: bool,
    /// Run another pass before parking.
    pub again: bool,
    /// The link came up: the hop lines' window opens again.
    pub link_up: bool,
    /// Say the counters now.
    pub report: bool,
}

/// A network device under its driver, as the shell runs it. Every method may be called while there
/// is no device (its bind failed, its start did not end yet).
pub trait NetDriver {
    /// Why the device was closed.
    type Fault;
    /// The service's name, in front of the shell's lines.
    const NAME: &'static str;
    /// The line said once when the stack took the device.
    const UP: &'static str;

    /// The start's due step: `None` = nothing starts, `Some(true)` = the device runs now and wants
    /// its first pass. What woke the driver meanwhile stays recorded for that pass.
    fn start(&mut self, _now: u64) -> Option<bool> {
        None
    }

    /// One pass; `complete` takes its proof as soon as the line may fire again. `None` = no device.
    fn pass(
        &mut self,
        now: u64,
        wake: Wake,
        complete: &mut dyn FnMut(Drained),
    ) -> Option<Result<Passed, Self::Fault>>;

    /// Arms the rings' wakes; `true` = nothing is left to do, the process may sleep.
    fn sleep_arm(&mut self) -> Result<bool, Self::Fault>;

    /// The absolute time (ns) the device wants its next pass at.
    fn next_deadline(&self) -> Option<u64> {
        None
    }

    /// The interrupt line.
    fn irq(&self) -> u32;
    /// The SEND half of the stack's notify endpoint, once the device was handed over.
    fn stack(&self) -> Option<u32>;
    /// The stack's live word in the device ring.
    fn stack_state(&self) -> Option<u32>;
    /// Frames of the stack that left the driver, frames completed to the stack.
    fn counts(&self) -> (u64, u64);
    /// The device moves frames by itself (what a crash leaves behind).
    fn running(&self) -> bool;

    /// The hop window was opened: the driver keeps what its hop lines need from here on.
    fn window(&mut self, _hops: &Hops) {}
    /// What a hop line says between the frame's number and the time.
    fn hop_detail(&self, _hop: Hop, _by: &'static str) -> String {
        String::new()
    }
    /// After the hop lines of a pass; `true` = say the counters.
    fn settled(&mut self) -> bool {
        false
    }

    /// Says the counters; `bad` = request frames that were none of the wire's.
    fn say_stats(&self, bad: u64);
    /// Says why the device is closed.
    fn say_fault(&self, fault: Self::Fault);
}

/// What the shell does to the system.
pub trait Kernel {
    /// One line of the log.
    fn line(&mut self, line: &str);
    /// Unmasks the interrupt line.
    fn complete(&mut self, irq: u32, proof: Drained);
    /// One notify to the stack; a full queue already holds a wake.
    fn notify(&mut self, stack: u32);
}

/// What a request frame comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Send this answer.
    Answer([u8; control::ANSWER_LEN]),
    /// The process ends now, with [`control::CRASH_EXIT`] and no register written.
    Crash,
    /// Not answered.
    Nothing,
}

/// What the stack said about the device, as far as it was reported.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attach {
    Waiting,
    Up,
    Refused,
}

/// The driver's process: its device and what was recorded since the last pass.
pub struct Shell<D> {
    dev: D,
    wake: Wake,
    attach: Attach,
    hops: Hops,
    bad: u64,
}

impl<D: NetDriver> Shell<D> {
    /// The process around `dev`, whether it runs already or starts in the loop.
    pub fn new(dev: D) -> Self {
        let mut hops = Hops::default();
        hops.open();
        Self { dev, wake: Wake::default(), attach: Attach::Waiting, hops, bad: 0 }
    }

    /// The interrupt line was delivered. Only recorded, like the other two: the pass is
    /// [`Self::drained`]'s.
    pub fn on_irq(&mut self) {
        self.wake.irq = true;
    }

    /// The stack's doorbell; it carries no data.
    pub fn on_ring(&mut self) {
        self.wake.ring = true;
    }

    /// The device's deadline ran.
    pub fn on_deadline(&mut self) {
        self.wake.deadline = true;
    }

    /// The device, for a process that has more to say to it than the stack has: a radio's hears the
    /// user's settings and the surfaces too (RFC-0136).
    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    /// See [`NetDriver::next_deadline`].
    pub fn next_deadline(&self) -> Option<u64> {
        self.dev.next_deadline()
    }

    /// One request frame from `sender` (the kernel's word for who sent it).
    pub fn request(&mut self, frame: &[u8], sender: u64, k: &mut impl Kernel) -> Asked {
        match control::parse_request(frame) {
            // A surface holds a radio's request endpoint too: it makes no driver print.
            Ok(control::OP_STATS) if control::from_harness(sender) => {
                self.dev.say_stats(self.bad);
                Asked::Answer(control::answer(control::OP_STATS, control::STATUS_OK))
            }
            // The proof harness ends the driver with its device running (RFC-0134's kill lane). No
            // register is written and the stack is not told: this is what a fault leaves behind.
            Ok(control::OP_SELFTEST_CRASH) if control::from_harness(sender) => {
                k.line(&format!(
                    "{}: selftest crash requested (running={} rx={})",
                    D::NAME,
                    u8::from(self.dev.running()),
                    self.dev.counts().1
                ));
                Asked::Crash
            }
            Ok(control::OP_SELFTEST_CRASH) => {
                self.bad = self.bad.saturating_add(1);
                k.line(&format!("{}: crash denied (foreign sender)", D::NAME));
                Asked::Nothing
            }
            _ => {
                self.bad = self.bad.saturating_add(1);
                Asked::Nothing
            }
        }
    }

    /// The one pass of a wake, last before the park decision; `true` = the process may sleep.
    pub fn drained(&mut self, now: u64, k: &mut impl Kernel) -> bool {
        if let Some(runs) = self.dev.start(now) {
            self.wake.deadline = false;
            if runs {
                self.open_window();
            }
            return !runs;
        }
        let wake = core::mem::take(&mut self.wake);
        let irq = self.dev.irq();
        let passed = match self.dev.pass(now, wake, &mut |proof| k.complete(irq, proof)) {
            None => return true,
            Some(Ok(passed)) => passed,
            Some(Err(fault)) => return self.fault(fault, k),
        };
        if passed.link_up {
            self.open_window();
        }
        if passed.report {
            self.dev.say_stats(self.bad);
        }
        self.say_hops(now, wake.by(), k);
        if self.dev.settled() {
            self.dev.say_stats(self.bad);
        }
        if passed.notify {
            self.notify(k);
        }
        self.watch_attach(k);
        if passed.again {
            return false;
        }
        match self.dev.sleep_arm() {
            Ok(park) => park,
            Err(fault) => self.fault(fault, k),
        }
    }

    fn open_window(&mut self) {
        self.hops.open();
        self.dev.window(&self.hops);
    }

    fn say_hops(&mut self, now: u64, by: &'static str, k: &mut impl Kernel) {
        let (tx, rx) = self.dev.counts();
        let (dev, t_us) = (&self.dev, now / 1000);
        self.hops.advance(tx, rx, |hop| {
            let (word, n) = match hop {
                Hop::Tx(n) => ("N3 tx", n),
                Hop::Rx(n) => ("N4 rx", n),
            };
            let detail = dev.hop_detail(hop, by);
            k.line(&format!("{}: chain {word} n={n}{detail} t_us={t_us}", D::NAME));
        });
    }

    fn notify(&self, k: &mut impl Kernel) {
        if let Some(stack) = self.dev.stack() {
            k.notify(stack);
        }
    }

    /// The device is closed: said once, with the counters. Its line is never completed again, so
    /// it stays masked; the stack reads the link word on the notify.
    fn fault(&mut self, fault: D::Fault, k: &mut impl Kernel) -> bool {
        self.dev.say_fault(fault);
        self.dev.say_stats(self.bad);
        self.notify(k);
        true
    }

    /// Reports the stack's verdict on the device once. By mask: another bit may join.
    fn watch_attach(&mut self, k: &mut impl Kernel) {
        if self.attach != Attach::Waiting {
            return;
        }
        let Some(state) = self.dev.stack_state() else { return };
        if state & STATE_REFUSED != 0 {
            self.attach = Attach::Refused;
            k.line(&format!("{}: attach refused (state={state:#x})", D::NAME));
        } else if state & STATE_ATTACHED != 0 {
            self.attach = Attach::Up;
            k.line(D::UP);
        }
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
