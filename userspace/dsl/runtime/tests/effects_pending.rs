// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A `call` or `query` step may be answered later (TASK-0367 P5).
//!
//! The host says "pending" with a ticket, the runtime keeps the waiting plan
//! and returns; `resume` with the answer continues the plan at the step after
//! the call. What these tests pin:
//!
//! - a host that answers later and a host that answers at once leave the same
//!   stores behind and report the same changed fields, for a call and for a
//!   query, on the Ok arm and on the Err arm;
//! - a plan may wait more than once, and its locals survive plans that ran in
//!   between;
//! - an answer for a plan a newer trigger has cancelled runs nothing, and so
//!   does an answer nobody waits for.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use nexus_dsl_runtime::{
    Answer, ChangedField, EffectHost, FixtureEnv, IdentityLocale, QueryCall, QueryPage,
    ResumeAnswer, Runtime, Ticket, Value, View,
};

const PROGRAM: &str = r#"Store S {
    name: Str = "",
    pair: Str = "",
    err: Int = 0,
    loads: Int = 0,
    oks: Int = 0,
    noise: Str = "",
    rows: List<Str> = [],
    token: Str = "",
}

Event E {
    Load(Str),
    Loaded(Str),
    Failed(Int),
    Both(Str),
    First(Str),
    Second(Str),
    Noise(Int),
    Heard(Str),
    Fetch,
    Fetched(List<Str>, Str),
}

reduce E {
    Load(key) => state.loads = state.loads + 1,
    Loaded(value) => {
        state.name = value;
        state.oks = state.oks + 1;
    },
    Failed(code) => state.err = code,
    Both(key) => state.loads = state.loads + 1,
    First(a) => state.name = a,
    Second(b) => state.pair = b,
    Noise(n) => state.loads = state.loads + 1,
    Heard(x) => state.noise = x,
    Fetch => state.err = 0,
    Fetched(rows, next) => {
        state.rows = rows;
        state.token = next;
    },
}

Query Recent on library {
    orderBy name,
    limit 2,
}

@effect on Load(key) {
    match svc.library.get(key) {
        Ok(value) => dispatch(Loaded(value)),
        Err(e) => dispatch(Failed(e)),
    }
}

@effect on Both(key) {
    match svc.appState.get(key) {
        Ok(a) => dispatch(First(a)),
        Err(e) => dispatch(Failed(e)),
    }
    match svc.settings.get(key) {
        Ok(b) => dispatch(Second(b)),
        Err(e) => dispatch(Failed(e)),
    }
}

@effect on Noise(n) {
    match svc.clipboard.read(n) {
        Ok(x) => dispatch(Heard(x)),
        Err(e) => dispatch(Failed(e)),
    }
}

@effect on Fetch {
    match Recent(token: state.token) {
        Ok(rows, next) => dispatch(Fetched(rows, next)),
        Err(e) => dispatch(Failed(e)),
    }
}

Page P {
    Text("pending")
}"#;

fn compile(src: &str) -> Vec<u8> {
    let file = nexus_dsl_core::parse_file(src).expect("parses");
    let (model, diags) = nexus_dsl_core::check_file(&file);
    assert!(!nexus_dsl_core::has_errors(&diags), "check: {diags:?}\n{src}");
    let canonical = nexus_dsl_core::format_file(&file);
    nexus_dsl_core::lower_file(&file, &model, &canonical).expect("lowers").nxir
}

/// The service behind both hosts: one definition of every answer, so the two
/// hosts differ only in WHEN they answer.
fn answer_call(method: &str, args: &[Value]) -> Result<Value, u32> {
    let arg = match args.first() {
        Some(Value::Str(s)) => s.clone(),
        Some(Value::Int(n)) => format!("{n}"),
        _ => String::new(),
    };
    if arg == "bad" {
        return Err(7);
    }
    Ok(Value::Str(format!("{method}({arg})")))
}

fn answer_query(call: &QueryCall) -> Result<QueryPage, u32> {
    if call.token == "bad" {
        return Err(9);
    }
    let rows = Value::List(vec![Value::Str(format!("{}:{}", call.source, call.limit))]);
    Ok(QueryPage { rows, next: String::from("t1") })
}

/// Answers at once and implements ONLY `call`/`query` — the shape of every
/// host that existed before the pending answer.
struct AtOnce;

impl EffectHost for AtOnce {
    fn call(&mut self, _: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        answer_call(method, args)
    }
    fn query(&mut self, call: &QueryCall) -> Result<QueryPage, u32> {
        answer_query(call)
    }
}

/// Answers every call and query later: it keeps the answer under a ticket.
#[derive(Default)]
struct Later {
    next: u64,
    owed: Vec<(Ticket, ResumeAnswer)>,
}

impl Later {
    fn ticket(&mut self, answer: ResumeAnswer) -> Ticket {
        self.next += 1;
        let ticket = Ticket(self.next);
        self.owed.push((ticket, answer));
        ticket
    }

    /// The oldest answer still owed.
    fn take(&mut self) -> (Ticket, ResumeAnswer) {
        assert!(!self.owed.is_empty(), "the runtime asked for nothing");
        self.owed.remove(0)
    }
}

impl EffectHost for Later {
    fn call(&mut self, _: &str, _: &str, _: &[Value]) -> Result<Value, u32> {
        panic!("the runtime must ask through begin_call only");
    }
    fn query(&mut self, _: &QueryCall) -> Result<QueryPage, u32> {
        panic!("the runtime must ask through begin_query only");
    }
    fn begin_call(&mut self, _: &str, method: &str, args: &[Value]) -> Answer<Value> {
        Answer::Pending(self.ticket(ResumeAnswer::Call(answer_call(method, args))))
    }
    fn begin_query(&mut self, call: &QueryCall) -> Answer<QueryPage> {
        Answer::Pending(self.ticket(ResumeAnswer::Query(answer_query(call))))
    }
}

struct Bench<'p> {
    rt: Runtime<'p>,
    symbols: Vec<String>,
    changed: Vec<ChangedField>,
}

impl<'p> Bench<'p> {
    fn new(nxir: &'p [u8]) -> Self {
        let rt = Runtime::mount(nxir).expect("mounts");
        let symbols = rt.symbols().to_vec();
        Self { rt, symbols, changed: Vec::new() }
    }

    fn dispatch(&mut self, host: &mut dyn EffectHost, case: &str, payload: Vec<Value>) {
        let (event, case) = self.rt.event_case("E", case).expect("case");
        let locale = IdentityLocale { symbols: &self.symbols, keys: &[] };
        let env = FixtureEnv::default();
        let changed = self.rt.dispatch(&env, &locale, host, event, case, payload).expect("runs");
        self.changed.extend(changed);
    }

    /// Resumes one ticket; returns what that resume alone changed.
    fn resume(
        &mut self,
        host: &mut dyn EffectHost,
        ticket: Ticket,
        answer: ResumeAnswer,
    ) -> Vec<ChangedField> {
        let locale = IdentityLocale { symbols: &self.symbols, keys: &[] };
        let env = FixtureEnv::default();
        let changed = self.rt.resume(ticket, answer, &env, &locale, host).expect("resumes");
        self.changed.extend(changed.iter().copied());
        changed
    }

    /// Delivers every owed answer, oldest first, until none is left.
    fn settle(&mut self, host: &mut Later) {
        while !host.owed.is_empty() {
            let (ticket, answer) = host.take();
            self.resume(host, ticket, answer);
        }
    }

    fn field(&self, name: &str) -> Value {
        self.rt.field("S", name).expect("field").clone()
    }

    /// The changed fields seen so far, as a set.
    fn changed_set(&self) -> Vec<(u32, u32)> {
        let mut set: Vec<(u32, u32)> = self.changed.iter().map(|c| (c.store, c.field)).collect();
        set.sort_unstable();
        set.dedup();
        set
    }
}

fn text(s: &str) -> Value {
    Value::Str(String::from(s))
}

/// Runs `script` against a host that answers at once and against one that
/// answers later (settled after every dispatch) and requires the same end.
fn assert_same_end(script: &[(&str, Vec<Value>)]) {
    let nxir = compile(PROGRAM);

    let mut at_once = Bench::new(&nxir);
    for (case, payload) in script {
        at_once.dispatch(&mut AtOnce, case, payload.clone());
    }

    let mut later = Bench::new(&nxir);
    let mut host = Later::default();
    for (case, payload) in script {
        later.dispatch(&mut host, case, payload.clone());
        later.settle(&mut host);
    }

    assert_eq!(later.rt.store_snapshot(), at_once.rt.store_snapshot(), "stores differ");
    assert_eq!(later.changed_set(), at_once.changed_set(), "changed fields differ");
    assert_eq!(later.rt.pending_plans(), 0, "a settled run leaves no plan waiting");
}

#[test]
fn a_late_call_answer_ends_where_an_answer_at_once_ends() {
    assert_same_end(&[("Load", vec![text("k")])]);
    assert_same_end(&[("Load", vec![text("bad")])]);
    assert_same_end(&[("Load", vec![text("a")]), ("Load", vec![text("b")])]);
}

#[test]
fn a_late_query_answer_ends_where_an_answer_at_once_ends() {
    assert_same_end(&[("Fetch", vec![])]);
    assert_same_end(&[("Fetch", vec![]), ("Fetch", vec![])]);
}

#[test]
fn a_late_query_error_takes_the_err_arm() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();
    bench.dispatch(&mut host, "Fetch", vec![]);
    let (ticket, _) = host.take();
    bench.resume(&mut host, ticket, ResumeAnswer::Query(Err(9)));
    assert_eq!(bench.field("err"), Value::Int(9));
    assert_eq!(bench.field("rows"), Value::List(Vec::new()));
}

#[test]
fn the_waiting_plan_runs_nothing_until_its_answer_arrives() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();

    bench.dispatch(&mut host, "Load", vec![text("k")]);
    // The reducer ran (pre-effect), the arm did not.
    assert_eq!(bench.field("loads"), Value::Int(1));
    assert_eq!(bench.field("name"), text(""));
    assert_eq!(bench.rt.pending_plans(), 1);

    let (ticket, answer) = host.take();
    let changed = bench.resume(&mut host, ticket, answer);
    assert_eq!(bench.field("name"), text("get(k)"));
    assert_eq!(bench.field("oks"), Value::Int(1));
    assert_eq!(changed.len(), 2, "the resume reports what its follow-up changed");
    assert_eq!(bench.rt.pending_plans(), 0);
}

#[test]
fn test_reject_reply_for_a_cancelled_plan() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();

    bench.dispatch(&mut host, "Load", vec![text("old")]);
    let (old_ticket, old_answer) = host.take();
    assert_eq!(bench.rt.pending_plans(), 1);

    // A newer trigger of the same event case: the older plan is dropped at
    // that moment — the waiting plans do not pile up.
    bench.dispatch(&mut host, "Load", vec![text("new")]);
    assert_eq!(bench.rt.pending_plans(), 1);
    let (new_ticket, new_answer) = host.take();

    let before = bench.rt.store_snapshot();
    let changed = bench.resume(&mut host, old_ticket, old_answer);
    assert!(changed.is_empty(), "a cancelled plan changes nothing");
    assert_eq!(bench.rt.store_snapshot(), before, "a cancelled plan runs no arm");
    assert!(host.owed.is_empty(), "a cancelled plan asks for nothing");
    // The Err arm is an arm too.
    let changed = bench.resume(&mut host, old_ticket, ResumeAnswer::Call(Err(7)));
    assert!(changed.is_empty());
    assert_eq!(bench.field("err"), Value::Int(0));

    bench.resume(&mut host, new_ticket, new_answer);
    assert_eq!(bench.field("name"), text("get(new)"));
    assert_eq!(bench.field("oks"), Value::Int(1));
    assert_eq!(bench.rt.pending_plans(), 0);
}

#[test]
fn a_plan_with_two_calls_waits_twice_and_keeps_its_locals() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();

    bench.dispatch(&mut host, "Both", vec![text("k")]);
    let (first, first_answer) = host.take();

    // Another plan runs to its end in between, on the shared locals: its
    // payload (41) and its result land in the slots `key` and `a` use.
    bench.dispatch(&mut host, "Noise", vec![Value::Int(41)]);
    let (noise, noise_answer) = host.take();
    bench.resume(&mut host, noise, noise_answer);
    assert_eq!(bench.field("noise"), text("read(41)"));
    assert_eq!(bench.rt.pending_plans(), 1);

    // First answer: its arm runs, and the second call waits — asked with
    // `key`, read from the plan's own locals.
    bench.resume(&mut host, first, first_answer);
    assert_eq!(bench.field("name"), text("get(k)"));
    assert_eq!(bench.rt.pending_plans(), 1);
    assert_eq!(bench.field("pair"), text(""), "the second arm waits for its answer");
    let (second, second_answer) = host.take();
    assert_eq!(second_answer, ResumeAnswer::Call(Ok(text("get(k)"))));

    bench.dispatch(&mut host, "Noise", vec![Value::Int(42)]);
    let (noise, noise_answer) = host.take();
    bench.resume(&mut host, noise, noise_answer);

    bench.resume(&mut host, second, ResumeAnswer::Call(Ok(text("second"))));
    assert_eq!(bench.field("name"), text("get(k)"));
    assert_eq!(bench.field("pair"), text("second"));
    assert_eq!(bench.rt.pending_plans(), 0);

    // And the same end as a host that answers at once.
    assert_same_end(&[("Both", vec![text("k")])]);
}

#[test]
fn an_unknown_ticket_changes_nothing() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();
    bench.dispatch(&mut host, "Load", vec![text("k")]);
    let before = bench.rt.store_snapshot();

    let changed = bench.resume(&mut host, Ticket(999), ResumeAnswer::Call(Ok(text("x"))));
    assert!(changed.is_empty());
    assert_eq!(bench.rt.store_snapshot(), before);
    assert_eq!(bench.rt.pending_plans(), 1, "the plan that does wait is untouched");

    // A ticket is spent by its answer: a second answer finds nobody.
    let (ticket, answer) = host.take();
    bench.resume(&mut host, ticket, answer.clone());
    let again = bench.resume(&mut host, ticket, answer);
    assert!(again.is_empty());
    assert_eq!(bench.field("oks"), Value::Int(1));
}

#[test]
fn an_err_answer_stops_the_plan_and_runs_the_err_arm_only() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();

    bench.dispatch(&mut host, "Load", vec![text("k")]);
    let (ticket, _) = host.take();
    bench.resume(&mut host, ticket, ResumeAnswer::Call(Err(13)));
    assert_eq!(bench.field("err"), Value::Int(13));
    assert_eq!(bench.field("oks"), Value::Int(0), "the Ok arm did not run");
    assert_eq!(bench.field("name"), text(""));

    // The plan stops there: the steps behind the call never run.
    bench.dispatch(&mut host, "Both", vec![text("k")]);
    let (ticket, _) = host.take();
    bench.resume(&mut host, ticket, ResumeAnswer::Call(Err(21)));
    assert_eq!(bench.field("err"), Value::Int(21));
    assert!(host.owed.is_empty(), "the second call was never made");
    assert_eq!(bench.field("pair"), text(""));
    assert_eq!(bench.rt.pending_plans(), 0);
}

#[test]
fn test_reject_answer_of_the_wrong_kind() {
    let nxir = compile(PROGRAM);
    let mut bench = Bench::new(&nxir);
    let mut host = Later::default();
    bench.dispatch(&mut host, "Load", vec![text("k")]);
    let (ticket, _) = host.take();

    let locale = IdentityLocale { symbols: &bench.symbols, keys: &[] };
    let env = FixtureEnv::default();
    let page = QueryPage { rows: Value::List(Vec::new()), next: String::new() };
    let wrong = ResumeAnswer::Query(Ok(page));
    let result = bench.rt.resume(ticket, wrong, &env, &locale, &mut host);
    assert_eq!(result, Err(nexus_dsl_runtime::RtError::TypeMismatch));
    assert_eq!(bench.field("oks"), Value::Int(0));
    assert_eq!(bench.rt.pending_plans(), 0, "the plan is dropped, not left waiting");
}

#[test]
fn the_view_resumes_like_it_dispatches() {
    let nxir = compile(PROGRAM);
    let tokens = nexus_theme_tokens::BaseTokens;
    let device = FixtureEnv::default();
    let symbols: Vec<String> = Vec::new();
    let keys: Vec<u32> = Vec::new();
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let mut view = View::mount(&nxir, &tokens, &device, &locale).expect("mounts");
    let mut host = Later::default();

    let (event, case) = view.runtime().event_case("E", "Load").expect("case");
    view.dispatch(&tokens, &device, &locale, &mut host, event, case, vec![text("k")])
        .expect("dispatches");
    assert_eq!(view.pending_plans(), 1);

    let (ticket, answer) = host.take();
    view.resume(ticket, answer, &tokens, &device, &locale, &mut host).expect("resumes");
    assert_eq!(view.pending_plans(), 0);
    assert_eq!(view.runtime().field("S", "name"), Some(&text("get(k)")));
}
