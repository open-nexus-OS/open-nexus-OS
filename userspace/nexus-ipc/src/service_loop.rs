// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The ONE loop a userspace service runs (TASK-0370 P0, RFC-0093 §7, RFC-0033 §1/§5).
//! A service DECLARES what it waits for — its request endpoint, notify endpoints (an
//! interrupt, a ring, a death notice) and deadline sources — and the handlers; nobody writes
//! `loop { match recv }` by hand. The loop sleeps until a frame, a notify or its earliest
//! declared deadline: it never gives up the processor to wait, carries no clock on a receive
//! and owns no periodic timer.
//!
//! This file is the PURE half, compiled and tested on the host: which deadline sources are
//! due, the value the one timer is armed at, and what a receive error decides. The kernel
//! half (`ServiceLoop`, in `service_loop/kernel.rs`) only applies these decisions.
//!
//! A deadline is legitimate when its value is a fact of a protocol, a device or the design —
//! never a guess about a local peer's health (a local peer answers or dies, and death is an
//! event). Hence [`DeadlineKind`]: a source says which of the four it is.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host unit tests (deadline window, coalescing, arm value, error decision,
//!   member bound); the kernel half is QEMU-proven through the services that run on it.
//! PUBLIC API: DeadlineKind, DeadlineSource, arm_value(), run_due(), on_receive_error(),
//!   ErrorStep, ExitCause, member_count(), MAX_MEMBERS; on the OS: ServiceLoop, Request,
//!   Responder, NotifySource.
//! INVARIANTS:
//!   - a deadline source runs never before its `next()` and at most `slack_ns` after it
//!     (plus the kernel's wake latency);
//!   - a client's request never ends the service; a disconnected request endpoint or an
//!     endpoint defect (the breaker's limit) always does — by `exit`, with one line;
//!   - waitset members <= [`MAX_MEMBERS`], checked at compile time.

use crate::resilience::{BreakerVerdict, CircuitBreaker};
use crate::IpcError;

#[cfg(all(nexus_env = "os", feature = "os-lite", feature = "kernel-ipc"))]
mod kernel;
#[cfg(all(nexus_env = "os", feature = "os-lite", feature = "kernel-ipc"))]
pub use kernel::{
    Deadlines, NotifyHandler, NotifySource, Request, RequestHandler, Responder, ServiceLoop,
};

/// The bound on a loop's waitset members (RFC-0033 §1).
pub const MAX_MEMBERS: usize = 16;

/// Consecutive receive errors, without one successful receive, that mark the service's own
/// endpoint as defective.
pub const DEFECT_LIMIT: u32 = 64;

/// Transient receive errors reported per boot (bounded diagnostics).
pub const ERROR_LINES_MAX: u32 = 3;

/// Waitset members of a loop with `notifies` notify endpoints and `deadlines` deadline
/// sources: the request endpoint, each notify endpoint, and ONE timer when any deadline is
/// declared.
pub const fn member_count(notifies: usize, deadlines: usize) -> usize {
    1 + notifies + if deadlines > 0 { 1 } else { 0 }
}

/// Why a deadline exists. Its value is a fact of one of these — never a guess about a local
/// peer's health.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadlineKind {
    /// A protocol fixes it: a retransmit, a lease's T1/T2, a cache entry's expiry, a token
    /// bucket's next refill. Name the section that fixes the value where it is declared.
    Protocol,
    /// A device fixes it: a datasheet's settle delay, a watchdog whose expiry resets the
    /// device.
    Device,
    /// The design fixes it: a caret's blink, a long-press, a persister's coalescing window.
    Design,
    /// The lifecycle fixes it: freeze after hidden.
    Lifecycle,
}

/// One declared deadline of a service with state `S`.
///
/// `next` reads the absolute time (kernel `nsec` clock) at which the source wants to run, or
/// `None` while it wants nothing. The loop calls `run` once in the window
/// `[next, next + slack_ns]`; `run` must move `next` on (or to `None`) — a source left due is
/// run again by the next wake.
pub struct DeadlineSource<S> {
    /// Which fact fixes the deadline.
    pub kind: DeadlineKind,
    /// How late the source may run so that it shares a wake with its neighbours; 0 = exact.
    pub slack_ns: u64,
    /// The next absolute deadline, `None` = nothing wanted.
    pub next: fn(&S) -> Option<u64>,
    /// Runs the source; the argument is the time it was found due.
    pub run: fn(&mut S, u64),
}

/// The absolute time the loop's ONE one-shot timer is armed at; 0 disarms it.
///
/// It is the earliest END of any source's window (`next + slack_ns`): the latest moment that
/// is still in time for every source. With no slack that is the earliest `next()`; with slack,
/// every source whose `next()` lies at or before it shares the wake ([`run_due`]).
pub fn arm_value<S>(sources: &[DeadlineSource<S>], state: &S) -> u64 {
    sources
        .iter()
        // A window that ends at 0 would read as "disarm": the earliest real instant is 1.
        .filter_map(|s| (s.next)(state).map(|at| at.saturating_add(s.slack_ns).max(1)))
        .min()
        .unwrap_or(0)
}

/// Runs every source whose `next()` is at or before `now_ns`, in declaration order; returns
/// how many ran. A source is never run before its `next()`.
pub fn run_due<S>(sources: &[DeadlineSource<S>], state: &mut S, now_ns: u64) -> usize {
    let mut ran = 0;
    for source in sources {
        if (source.next)(state).is_some_and(|at| at <= now_ns) {
            (source.run)(state, now_ns);
            ran += 1;
        }
    }
    ran
}

/// Why a service loop ends. What follows an exit is the supervisor's decision
/// (RFC-0111/0112), never a loop of the service's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCause {
    /// The request endpoint has no sender left and never will.
    Disconnected,
    /// The receive failed [`DEFECT_LIMIT`] times in a row: the service's own endpoint.
    EndpointDefect,
    /// The loop's waitset or timer could not be built from the declared slots.
    Setup,
}

impl ExitCause {
    /// The status the service exits with.
    pub const fn code(self) -> i32 {
        match self {
            Self::Disconnected => 70,
            Self::EndpointDefect => 71,
            Self::Setup => 72,
        }
    }

    /// The cause as the exit line names it (after `<service>: `).
    pub const fn line(self) -> &'static str {
        match self {
            Self::Disconnected => "recv disconnected",
            Self::EndpointDefect => "endpoint defect (consecutive error limit)",
            Self::Setup => "service loop setup failed",
        }
    }
}

/// What a failed receive decides. `#[must_use]`: a loop cannot drop the exit decision.
#[must_use = "continue the loop or exit with the cause"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorStep {
    /// Transient: go back to the blocking receive (it parks; nothing waits in between).
    /// `log` is true while the per-boot line budget lasts.
    Continue {
        /// Whether this error is still within the bounded line budget.
        log: bool,
    },
    /// The service ends, by `exit`, naming the cause.
    Exit(ExitCause),
}

/// Decides one receive error. A client cannot cause one: a malformed or refused request is a
/// successful receive the handler answers. `Disconnected` ends the service at once; anything
/// else counts against the breaker and ends it only at the consecutive limit.
pub fn on_receive_error(breaker: &mut CircuitBreaker, err: IpcError) -> ErrorStep {
    if err == IpcError::Disconnected {
        return ErrorStep::Exit(ExitCause::Disconnected);
    }
    match breaker.on_error() {
        (_, BreakerVerdict::EndpointDefect) => ErrorStep::Exit(ExitCause::EndpointDefect),
        (log, BreakerVerdict::Continue) => ErrorStep::Continue { log },
    }
}

/// What a service's drained hook asks for after its turn (TASK-0375, RFC-0125 consumers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterDrain {
    /// Nothing left to do: the hook set its need-wake words and re-checked — park.
    Park,
    /// The turn made progress (or a re-check found work): serve every member once without
    /// waiting, then run the hook again. Never parks.
    Again,
}

/// The hook a ring consumer runs once per wake, last before the park decision: apply what
/// the peers published, do the turn, then either report progress (`Again`) or store the
/// need-wake words, re-check and `Park`. The argument is `now` (nsec).
pub type DrainedHook<S> = fn(&mut S, u64) -> AfterDrain;

/// The operations of one pass of the loop's waitset form, in the order [`pass`] uses them.
/// The kernel half implements it; host tests implement it with a recorder.
pub trait PassOps {
    /// Whether the service declared a drained hook.
    fn has_hook(&self) -> bool;
    /// The clock (`None`: refused — counts against the breaker, the pass parks).
    fn now(&mut self) -> Option<u64>;
    /// Runs the hook.
    fn drained(&mut self, now: u64) -> AfterDrain;
    /// Serves every member once without waiting: requests (bounded), every notify, the
    /// deadlines due at `now`.
    fn serve_all(&mut self, now: u64);
    /// Arms the one timer at the earliest declared deadline; `false` = the kernel refused.
    fn arm(&mut self) -> bool;
    /// Waits on the waitset and serves the member that woke it.
    fn wait_and_serve(&mut self);
    /// One failed step: the breaker decides (continue or exit).
    fn error(&mut self);
}

/// One pass of the waitset form. Invariant (TASK-0375 D4): the hook is the last thing before
/// the park decision; `Again` never parks; the timer is armed AFTER the hook (it may move a
/// deadline); without a hook the pass is arm → wait → serve, as before.
pub fn pass<O: PassOps>(ops: &mut O) {
    if ops.has_hook() {
        match ops.now() {
            Some(now) => {
                if ops.drained(now) == AfterDrain::Again {
                    ops.serve_all(now);
                    return;
                }
            }
            None => ops.error(),
        }
    }
    if !ops.arm() {
        // A deadline the kernel did not take must not be slept through.
        ops.error();
        return;
    }
    ops.wait_and_serve();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A service's state as the deadline tests see it: two deadlines and the record of runs.
    #[derive(Default)]
    struct State {
        a: Option<u64>,
        b: Option<u64>,
        ran: Vec<(char, u64)>,
    }

    fn source_a(slack_ns: u64) -> DeadlineSource<State> {
        DeadlineSource {
            kind: DeadlineKind::Protocol,
            slack_ns,
            next: |s| s.a,
            run: |s, now| {
                s.a = None;
                s.ran.push(('a', now));
            },
        }
    }

    fn source_b(slack_ns: u64) -> DeadlineSource<State> {
        DeadlineSource {
            kind: DeadlineKind::Design,
            slack_ns,
            next: |s| s.b,
            run: |s, now| {
                s.b = None;
                s.ran.push(('b', now));
            },
        }
    }

    /// What the kernel half does with a result of the receive, as a model the tests drive:
    /// serves until the decision says exit; returns the requests served and the cause.
    fn drive(results: &[crate::Result<u8>]) -> (Vec<u8>, Option<ExitCause>) {
        let mut breaker = CircuitBreaker::new(DEFECT_LIMIT, ERROR_LINES_MAX);
        let mut served = Vec::new();
        for result in results {
            match result {
                Ok(request) => {
                    breaker.on_success();
                    served.push(*request);
                }
                Err(err) => match on_receive_error(&mut breaker, *err) {
                    ErrorStep::Continue { .. } => {}
                    ErrorStep::Exit(cause) => return (served, Some(cause)),
                },
            }
        }
        (served, None)
    }

    #[test]
    fn test_reject_serve_loop_continues_after_endpoint_defect() {
        let mut results: Vec<crate::Result<u8>> = vec![Ok(1)];
        results.extend((0..DEFECT_LIMIT).map(|_| Err(IpcError::Unsupported)));
        // A request queued behind the defect must never be served: the loop has ended.
        results.push(Ok(2));
        let (served, cause) = drive(&results);
        assert_eq!(served, [1]);
        assert_eq!(cause, Some(ExitCause::EndpointDefect));
        assert_ne!(ExitCause::EndpointDefect.code(), 0);
    }

    #[test]
    fn test_reject_serve_loop_continues_after_disconnect() {
        let (served, cause) = drive(&[Ok(1), Err(IpcError::Disconnected), Ok(2)]);
        assert_eq!(served, [1]);
        assert_eq!(cause, Some(ExitCause::Disconnected));
    }

    #[test]
    fn client_error_keeps_the_loop_running() {
        // A malformed request is a successful receive; transient errors between requests
        // stay under the limit because every served request resets the streak.
        let mut results: Vec<crate::Result<u8>> = Vec::new();
        for round in 0..8u8 {
            results.extend((0..DEFECT_LIMIT - 1).map(|_| Err(IpcError::WouldBlock)));
            results.push(Ok(round));
        }
        let (served, cause) = drive(&results);
        assert_eq!(served, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(cause, None);
    }

    #[test]
    fn transient_error_lines_are_bounded() {
        let mut breaker = CircuitBreaker::new(DEFECT_LIMIT, ERROR_LINES_MAX);
        let logged = (0..DEFECT_LIMIT - 1)
            .filter(|_| {
                on_receive_error(&mut breaker, IpcError::NoSpace)
                    == ErrorStep::Continue { log: true }
            })
            .count();
        assert_eq!(logged, ERROR_LINES_MAX as usize);
    }

    #[test]
    fn deadline_runs_within_its_slack_and_never_early() {
        let sources = [source_a(50)];
        let mut state = State { a: Some(1_000), ..State::default() };
        let armed = arm_value(&sources, &state);
        // The wake lies inside the window [next, next + slack].
        assert!((1_000..=1_050).contains(&armed));
        // Any wake before `next` — a stale fire, another member — runs nothing.
        for early in [0, 1, 999] {
            assert_eq!(run_due(&sources, &mut state, early), 0);
        }
        assert!(state.ran.is_empty());
        assert_eq!(run_due(&sources, &mut state, armed), 1);
        assert_eq!(state.ran, [('a', armed)]);
        // It ran once: nothing is due any more and the timer is disarmed.
        assert_eq!(run_due(&sources, &mut state, armed + 1), 0);
        assert_eq!(arm_value(&sources, &state), 0);
    }

    #[test]
    fn exact_deadline_is_armed_at_the_earliest_next() {
        let sources = [source_a(0), source_b(0)];
        let state = State { a: Some(700), b: Some(300), ..State::default() };
        assert_eq!(arm_value(&sources, &state), 300);
    }

    #[test]
    fn deadlines_due_within_slack_coalesce_into_one_wake() {
        // a: [1000, 1100], b: [1040, 1060] — one wake at 1060 serves both, each in its window.
        let sources = [source_a(100), source_b(20)];
        let mut state = State { a: Some(1_000), b: Some(1_040), ..State::default() };
        let armed = arm_value(&sources, &state);
        assert_eq!(armed, 1_060);
        assert_eq!(run_due(&sources, &mut state, armed), 2);
        assert_eq!(state.ran, [('a', 1_060), ('b', 1_060)]);
        // One wake was enough: no second arm.
        assert_eq!(arm_value(&sources, &state), 0);
    }

    #[test]
    fn a_source_outside_the_wake_is_left_for_its_own() {
        // a: [1000, 1010], b: [5000, 5010] — the wake for a must not run b early.
        let sources = [source_a(10), source_b(10)];
        let mut state = State { a: Some(1_000), b: Some(5_000), ..State::default() };
        let armed = arm_value(&sources, &state);
        assert_eq!(armed, 1_010);
        assert_eq!(run_due(&sources, &mut state, armed), 1);
        assert_eq!(state.ran, [('a', 1_010)]);
        assert_eq!(arm_value(&sources, &state), 5_010);
    }

    #[test]
    fn no_deadline_disarms_and_zero_is_never_a_disarm() {
        let sources = [source_a(0)];
        assert_eq!(arm_value(&sources, &State::default()), 0);
        // A source due "at 0" is due now, not disarmed.
        let state = State { a: Some(0), ..State::default() };
        assert_eq!(arm_value(&sources, &state), 1);
        // The window's end saturates instead of wrapping into the past.
        let far = State { a: Some(u64::MAX - 1), ..State::default() };
        assert_eq!(arm_value(&[source_a(100)], &far), u64::MAX);
    }

    #[test]
    fn member_bound_counts_one_timer_for_all_deadlines() {
        assert_eq!(member_count(0, 0), 1);
        assert_eq!(member_count(3, 0), 4);
        assert_eq!(member_count(3, 5), 5);
        assert!(member_count(14, 9) <= MAX_MEMBERS);
        assert!(member_count(15, 1) > MAX_MEMBERS);
    }

    /// Records the order of a pass's operations.
    struct Recorder {
        hook: Option<AfterDrain>,
        clock: bool,
        arm_ok: bool,
        log: Vec<&'static str>,
    }

    impl PassOps for Recorder {
        fn has_hook(&self) -> bool {
            self.hook.is_some()
        }
        fn now(&mut self) -> Option<u64> {
            self.log.push("now");
            self.clock.then_some(5)
        }
        fn drained(&mut self, _now: u64) -> AfterDrain {
            self.log.push("hook");
            self.hook.unwrap_or(AfterDrain::Park)
        }
        fn serve_all(&mut self, _now: u64) {
            self.log.push("serve_all");
        }
        fn arm(&mut self) -> bool {
            self.log.push("arm");
            self.arm_ok
        }
        fn wait_and_serve(&mut self) {
            self.log.push("wait");
        }
        fn error(&mut self) {
            self.log.push("error");
        }
    }

    fn recorder(hook: Option<AfterDrain>) -> Recorder {
        Recorder { hook, clock: true, arm_ok: true, log: Vec::new() }
    }

    #[test]
    fn hook_runs_before_every_park() {
        let mut r = recorder(Some(AfterDrain::Park));
        pass(&mut r);
        assert_eq!(r.log, ["now", "hook", "arm", "wait"]);
    }

    #[test]
    fn again_never_parks() {
        let mut r = recorder(Some(AfterDrain::Again));
        pass(&mut r);
        assert_eq!(r.log, ["now", "hook", "serve_all"]);
        assert!(!r.log.contains(&"wait"));
    }

    #[test]
    fn timer_is_armed_after_the_hook() {
        let mut r = recorder(Some(AfterDrain::Park));
        pass(&mut r);
        let hook = r.log.iter().position(|s| *s == "hook");
        let arm = r.log.iter().position(|s| *s == "arm");
        assert!(hook < arm);
    }

    #[test]
    fn without_a_hook_the_pass_is_arm_wait_serve() {
        let mut r = recorder(None);
        pass(&mut r);
        assert_eq!(r.log, ["arm", "wait"]);
    }

    #[test]
    fn test_reject_a_refused_clock_or_arm_as_a_park_without_sleep() {
        let mut r = recorder(Some(AfterDrain::Again));
        r.clock = false;
        pass(&mut r);
        // No clock: no hook run on a guess; counted, then the ordinary park.
        assert_eq!(r.log, ["now", "error", "arm", "wait"]);
        let mut r = recorder(None);
        r.arm_ok = false;
        pass(&mut r);
        assert_eq!(r.log, ["arm", "error"]);
    }
}
