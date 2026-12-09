#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: Wait-not-poll gate (TASK-0324 P7, RFC-0093 §1 "parked, never polled"). A reply is
# WAITED for — the kernel wakes the waiter when the frame arrives — never polled. The gate
# flags every function body that combines a non-blocking IPC attempt (`Wait::NonBlocking`,
# `IPC_SYS_NONBLOCK`, `*_nb(`) with `yield_()` AND a wall-clock or attempt bound (`nsec()`,
# `deadline`, `for _ in 0..N`): that is a poll against a clock, the shape that made a live peer
# under host load indistinguishable from a dead one. Two rules:
#   1. A deleted IPC form does not come back. The retired spin helpers (`retry_ipc_until`,
#      `Clock::yield_now`, `recv_match_bounded`, `routing_v1_get`, `wait_for_slots_ready`), the
#      clock forms TASK-0054C P2-a deleted (`recv_match_until`, `deadline_after`, `send_until`,
#      `recv_until`, `recv_matching_until`, `send_budgeted`, `recv_budgeted`, `OsClock`,
#      `HostClock`, `Wait::Timeout`) and the pairing helper P2-c deleted
#      (`send_with_cap_move`): none has a definition left to call. A request/reply is
#      `nexus_ipc::exchange::{call_into, call_matching}`; a send whose moved cap is DATA is
#      `exchange::send_with_cap`; a fire-and-forget frame moves NO cap at all, so no ack can
#      rot on a reply inbox nobody reads.
#   2. No function polls against a clock — ZERO, fleet-wide (the ratchet P7-a started reached
#      0 with P7-d; the baseline file is gone).
#   3. No clock-bound wait form decides a request/reply — ZERO: `Wait::Timeout(`,
#      `deadline_after(`, `*_budgeted(`, `recv_until(`, `send_until(`, `recv_matching_until(`
#      are absent from every consumer (a reply is waited for until it arrives or the peer dies —
#      `nexus_ipc::exchange`; pacing is a kernel one-shot timer on a waitset, never a recv
#      timeout). Absolute since TASK-0054C P2-a: no transport implements a wait form any more.
#   4. No raw deadline on an IPC syscall — ZERO (TASK-0054C P2-b): the `deadline_ns` argument
#      of `ipc_send_v1(`, `ipc_recv_v1(`, `ipc_recv_v2(` and `waitset_wait(` is the literal `0`
#      everywhere. A bound is a kernel timer on a declared notify pair, waited for as a waitset
#      member (`nexus_ipc::timer`) — pacing, a device watchdog, a probe's FAIL witness alike.
#   5. No `yield_(`/`yield_now(` call site (TASK-0370 P0): a service sleeps until a frame, a
#      notify or a declared deadline (`nexus_ipc::service_loop`), a halt parks
#      (`nexus_abi::futex::park_forever`). Counted against config/wait-not-poll-ratchet.txt
#      (may shrink, never grow): the selftest-client's observers, and netstackd, dsoftbusd and
#      their callers until TASK-0375 / TASK-0370 P1 rebuild them; every other file has zero.
#   6. Retired with rule 1: `IpcError::Timeout` (a dead target is `IpcError::Stale`) and
#      `nexus_ipc::budget` (now `nexus_ipc::route` + `exchange::send_blocking`).
#   7. `NotifyTimer::bind(` / `bind_with_interval(` only inside nexus-ipc and nexus-driverkit:
#      a timer is a declared deadline source of the service loop or a driver-kit watchdog. The
#      same ratchet file lists the binders not moved yet.
# `#[cfg(test)]` modules are skipped. Every run first proves the scanner on fixtures
# (`--self-test` runs only that).
set -euo pipefail
cd "$(dirname "$0")/.."

# Prints "<count> <path>" per file with clock-bound wait forms (code only, tests skipped).
scan_timeouts() {
  python3 - "$@" <<'PY'
import os, re, sys
forms = re.compile(r"Wait::Timeout\(|deadline_after\(|[a-z_]+_budgeted\(|\brecv_until\(|\bsend_until\(|recv_matching_until\(")
EXCLUDE = ("/target/", "/tests/")
def strip_tests(src):
    out = []; i = 0
    while True:
        m = re.search(r"#\[cfg\([^)]*test[^)]*\)\]\s*mod\s+\w+\s*\{", src[i:])
        if not m:
            out.append(src[i:]); break
        out.append(src[i:i + m.start()]); j = i + m.end(); d = 1
        while j < len(src) and d:
            d += {"{": 1, "}": -1}.get(src[j], 0); j += 1
        i = j
    return "".join(out)
for root in sys.argv[1:]:
    for dp, _, fs in os.walk(root):
        for f in sorted(fs):
            if not f.endswith(".rs"):
                continue
            p = os.path.join(dp, f).replace(os.sep, "/")
            if any(x in p for x in EXCLUDE):
                continue
            src = strip_tests(open(p, encoding="utf-8", errors="ignore").read())
            code = "\n".join(l.split("//", 1)[0] for l in src.splitlines())
            n = len(forms.findall(code))
            if n:
                print(f"{n} {p}")
PY
}
ROOTS=(source/services source/drivers source/apps source/init userspace)

# Prints "<path>:<line> <call> deadline=<expr>" per IPC syscall whose deadline argument is not
# the literal 0 (code only, tests skipped).
scan_deadlines() {
  python3 - "$@" <<'PY'
import os, re, sys
CALL = re.compile(r"\b(ipc_send_v1|ipc_recv_v1|ipc_recv_v2|waitset_wait)\s*\(")
EXCLUDE = ("/target/", "/tests/", "/host.rs", "/src/os.rs")
def strip_tests(src):
    out = []; i = 0
    while True:
        m = re.search(r"#\[cfg\([^)]*test[^)]*\)\]\s*mod\s+\w+\s*\{", src[i:])
        if not m:
            out.append(src[i:]); break
        out.append(src[i:i + m.start()]); j = i + m.end(); d = 1
        while j < len(src) and d:
            d += {"{": 1, "}": -1}.get(src[j], 0); j += 1
        i = j
    return "".join(out)
def args_of(code, start):
    j = start; d = 1; args = []; cur = ""
    while j < len(code) and d:
        c = code[j]
        if c in "([{": d += 1
        elif c in ")]}": d -= 1
        if d == 0:
            args.append(cur); break
        if c == "," and d == 1:
            args.append(cur); cur = ""
        else:
            cur += c
        j += 1
    args = [a.strip() for a in args]
    while args and args[-1] == "":
        args.pop()
    return args
for root in sys.argv[1:]:
    for dp, _, fs in os.walk(root):
        for f in sorted(fs):
            if not f.endswith(".rs"):
                continue
            p = os.path.join(dp, f).replace(os.sep, "/")
            if any(x in p for x in EXCLUDE):
                continue
            src = strip_tests(open(p, encoding="utf-8", errors="ignore").read())
            code = "\n".join(l.split("//", 1)[0] for l in src.splitlines())
            for m in CALL.finditer(code):
                if code[max(0, m.start() - 3):m.start()].endswith("fn "):
                    continue  # the wrapper's own definition, not a call
                args = args_of(code, m.end())
                last = args[-1] if args else "?"
                if last != "0":
                    line = code[:m.start()].count("\n") + 1
                    print(f"{p}:{line} {m.group(1)} deadline={' '.join(last.split())[:40]}")
PY
}

# Prints "<count> <path>: <fn>[,<fn>...]" per file with hits (sorted), exit 0 always.
scan() {
  python3 - "$@" <<'PY'
import os, re, sys
EXCLUDE = ("/target/", "/tests/", "/host.rs", "/src/os.rs")
NB_RECV = re.compile(r"recv\w*\(\s*(?:Ipc)?Wait::NonBlocking|ipc_recv_v[12]_nb\(|ipc_recv_v[12]\([^;]*?IPC_SYS_NONBLOCK", re.S)
NB_SEND = re.compile(r"send\w*\([^;]*?(?:Ipc)?Wait::NonBlocking\s*\)|ipc_send_v1_nb\(|ipc_send_v1\([^;]*?IPC_SYS_NONBLOCK", re.S)
YIELD = re.compile(r"\byield_\(\)")
BOUND = re.compile(r"\bnsec\(\)|deadline|\bfor\s+_\s+in\s+0\.\.")
FN = re.compile(r"\bfn\s+(\w+)\s*[<(]")
def strip_tests(src):
    out = []; i = 0
    while True:
        m = re.search(r"#\[cfg\([^)]*test[^)]*\)\]\s*mod\s+\w+\s*\{", src[i:])
        if not m:
            out.append(src[i:]); break
        out.append(src[i:i + m.start()]); j = i + m.end(); d = 1
        while j < len(src) and d:
            d += {"{": 1, "}": -1}.get(src[j], 0); j += 1
        i = j
    return "".join(out)
def bodies(src):
    for m in FN.finditer(src):
        b = src.find("{", m.end()); semi = src.find(";", m.end())
        if b < 0 or (0 <= semi < b):
            continue
        d = 0; j = b
        while j < len(src):
            d += 1 if src[j] == "{" else -1 if src[j] == "}" else 0
            j += 1
            if d == 0:
                break
        yield m.group(1), src[b:j]
per_file = {}
for root in sys.argv[1:]:
    for dp, _, fs in os.walk(root):
        for f in sorted(fs):
            if not f.endswith(".rs"):
                continue
            p = os.path.join(dp, f).replace(os.sep, "/")
            if any(x in p for x in EXCLUDE):
                continue
            src = strip_tests(open(p, encoding="utf-8", errors="ignore").read())
            code = "\n".join(l.split("//", 1)[0] for l in src.splitlines())
            fns = [n for n, body in bodies(code)
                   if YIELD.search(body) and BOUND.search(body) and (NB_RECV.search(body) or NB_SEND.search(body))]
            if fns:
                per_file[p] = fns
for p in sorted(per_file):
    print(f"{len(per_file[p])} {p}: {','.join(per_file[p])}")
PY
}

retired() {
  # Rule 1 (+ rule 6, TASK-0370 P0): the spin helpers, the timeout error and the clock-named
  # module do not come back (declarations and calls; a comment naming them as history is not a
  # resurrection).
  grep -rnE "\b(retry_ipc_until|retry_ipc_budgeted|recv_match_bounded|routing_v1_get|wait_for_slots_ready|recv_match_until|deadline_after|send_until|recv_until|recv_matching_until|send_budgeted|recv_budgeted|OsClock|HostClock|send_with_cap_move|send_with_cap_move_wait|ReplyBuffer|FrameStash|NonceGen|recv_match)\b|fn yield_now\(|Wait::Timeout|IpcError::Timeout\b|nexus_ipc::budget\b" \
    --include='*.rs' "$@" 2>/dev/null | grep -v '/tests/' | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//' || true
}

# Prints "<kind> <count> <path>" per file with call sites of the kinds the ratchet counts
# (code only: comments, `#[cfg(test)]` modules, `tests/` and `*_tests.rs` skipped):
#   yield  — `yield_(` / `yield_now(` call sites (rule 5; the syscall's definition is no call);
#   timer  — `NotifyTimer::bind(` / `bind_with_interval(` outside nexus-ipc and nexus-driverkit
#            (rule 7: a timer exists only as a declared deadline source of the service loop or
#            a driver-kit watchdog).
scan_ratchet() {
  python3 - "$@" <<'PY'
import os, re, sys
YIELD = re.compile(r"(?<!fn )\byield_\(|\byield_now\(")
TIMER = re.compile(r"NotifyTimer::bind\(|\bbind_with_interval\(")
TIMER_HOME = ("userspace/nexus-ipc/", "source/libs/nexus-driverkit/")
def strip_tests(src):
    out = []; i = 0
    while True:
        m = re.search(r"#\[cfg\([^)]*test[^)]*\)\]\s*mod\s+\w+\s*\{", src[i:])
        if not m:
            out.append(src[i:]); break
        out.append(src[i:i + m.start()]); j = i + m.end(); d = 1
        while j < len(src) and d:
            d += {"{": 1, "}": -1}.get(src[j], 0); j += 1
        i = j
    return "".join(out)
for root in sys.argv[1:]:
    for dp, _, fs in os.walk(root):
        for f in sorted(fs):
            if not f.endswith(".rs") or f.endswith("_tests.rs"):
                continue
            p = os.path.join(dp, f).replace(os.sep, "/")
            if "/target/" in p or "/tests/" in p:
                continue
            src = strip_tests(open(p, encoding="utf-8", errors="ignore").read())
            code = "\n".join(l.split("//", 1)[0] for l in src.splitlines())
            n = len(YIELD.findall(code))
            if n:
                print(f"yield {n} {p}")
            if not any(p.startswith(h) or ("/" + h) in p for h in TIMER_HOME):
                n = len(TIMER.findall(code))
                if n:
                    print(f"timer {n} {p}")
PY
}

# Rule 5 + 7 against the ratchet file: a file not listed has zero; a listed file may shrink,
# never grow. Prints one line per violation.
check_ratchet() {
  local allow="$1"; shift
  python3 - "$allow" <<PY
import sys
allow = {}
for line in open(sys.argv[1], encoding="utf-8"):
    line = line.split("#", 1)[0].strip()
    if line:
        kind, n, path = line.split(None, 2)
        allow[(kind, path)] = int(n)
for line in """$(scan_ratchet "$@")""".splitlines():
    kind, n, path = line.split(None, 2)
    cap = allow.get((kind, path), 0)
    if int(n) > cap:
        print(f"{kind} {path}: {n} call site(s), ratchet allows {cap}")
PY
}

if [ "${1:-}" = "--self-test" ]; then
  tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
  mkdir -p "$tmp/svc/src" "$tmp/clean/src"
  cat > "$tmp/svc/src/os_lite.rs" <<'RS'
fn poll_reply(client: &KernelClient) -> Option<Vec<u8>> {
    let deadline = nexus_abi::nsec().unwrap_or(0).saturating_add(500_000_000);
    loop {
        match client.recv(Wait::NonBlocking) {
            Ok(v) => return Some(v),
            Err(_) => { if nexus_abi::nsec().unwrap_or(0) >= deadline { return None; } let _ = yield_(); }
        }
    }
}
fn raw_poll(slot: u32) -> bool {
    for _ in 0..128 {
        if nexus_abi::ipc_recv_v1(slot, &mut h, &mut b, nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE, 0).is_ok() { return true; }
        let _ = yield_();
    }
    false
}
fn event_loop_drain(client: &KernelClient) {
    // a drain without a clock or attempt bound is not a poll against a clock
    while let Ok(f) = client.recv(Wait::NonBlocking) { handle(f); }
}
#[cfg(test)]
mod tests {
    fn in_test_only() { let deadline = nsec(); let _ = c.recv(Wait::NonBlocking); let _ = yield_(); }
}
RS
  cat > "$tmp/clean/src/os_lite.rs" <<'RS'
fn wait_reply(send_slot: u32, reply: SlotPair, req: &[u8], out: &mut [u8]) -> Option<usize> {
    nexus_ipc::exchange::call_into(send_slot, reply, req, out).ok()
}
RS
  got=$(scan "$tmp/svc")
  [ "$got" = "2 $tmp/svc/src/os_lite.rs: poll_reply,raw_poll" ] || {
    echo "[FAIL] wait-not-poll: scanner self-test expected 2 hits (poll_reply,raw_poll), got: $got" >&2; exit 1; }
  [ -z "$(scan "$tmp/clean")" ] || { echo "[FAIL] wait-not-poll: scanner flags a clean wait" >&2; exit 1; }
  printf '// history: retry_ipc_until once lived here\nfn x() { retry_ipc_until(&c, d, || op()); }\nfn y(c: &KernelClient) { let _ = c.send_with_cap_move_wait(f, cap, Wait::Blocking); }\n' > "$tmp/clean/src/retired.rs"
  [ "$(retired "$tmp/clean" | wc -l)" = "2" ] || { echo "[FAIL] wait-not-poll: retired-symbol rule must catch both retired calls and skip the comment" >&2; exit 1; }
  printf 'fn t(c: &KernelClient) { let _ = c.recv(Wait::Timeout(Duration::from_millis(5))); }\n' > "$tmp/clean/src/timeout.rs"
  [ "$(scan_timeouts "$tmp/clean" | grep -c 'src/timeout.rs$')" = "1" ] || { echo "[FAIL] wait-not-poll: timeout scanner missed the fixture" >&2; exit 1; }
  printf 'fn e(r: Result<(), nexus_ipc::IpcError>) { if let Err(nexus_ipc::IpcError::Timeout) = r {} }\nuse nexus_ipc::budget::route_with_nonce;\n' > "$tmp/clean/src/retired6.rs"
  [ "$(retired "$tmp/clean" | grep -c 'retired6.rs')" = "2" ] || { echo "[FAIL] wait-not-poll: rule 6 must catch IpcError::Timeout and nexus_ipc::budget" >&2; exit 1; }
  rm "$tmp/clean/src/retired6.rs"
  mkdir -p "$tmp/ratchet/svc/src" "$tmp/ratchet/userspace/nexus-ipc/src"
  cat > "$tmp/ratchet/svc/src/lib.rs" <<'RS'
pub fn yield_() -> SysResult<()> { Ok(()) }
fn spin() { let _ = nexus_abi::yield_(); let _ = yield_(); }
// a comment naming yield_() is history, not a call
fn tick() { let t = NotifyTimer::bind(pair); let p = NotifyTimer::bind_with_interval(pair, 5); }
#[cfg(test)]
mod tests { fn t() { std::thread::yield_now(); } }
RS
  printf 'fn home() { let t = NotifyTimer::bind(pair); }\n' > "$tmp/ratchet/userspace/nexus-ipc/src/timer.rs"
  got=$(cd "$tmp/ratchet" && scan_ratchet svc userspace | sort | tr '\n' ';')
  [ "$got" = "timer 2 svc/src/lib.rs;yield 2 svc/src/lib.rs;" ] || {
    echo "[FAIL] wait-not-poll: ratchet scanner expected 2 yields + 2 timers in svc only, got: $got" >&2; exit 1; }
  printf 'yield 1 svc/src/lib.rs\ntimer 2 svc/src/lib.rs\n' > "$tmp/ratchet/allow"
  got=$(cd "$tmp/ratchet" && check_ratchet allow svc userspace)
  [ "$got" = "yield svc/src/lib.rs: 2 call site(s), ratchet allows 1" ] || {
    echo "[FAIL] wait-not-poll: ratchet must refuse a file above its count and pass one at it, got: $got" >&2; exit 1; }
  cat > "$tmp/clean/src/deadline.rs" <<'RS'
fn bounded(slot: u32) -> bool {
    let deadline = nexus_abi::nsec().unwrap_or(0).saturating_add(2_000_000_000);
    nexus_abi::ipc_recv_v1(slot, &mut h, &mut b, nexus_abi::IPC_SYS_TRUNCATE, deadline).is_ok()
}
fn waited(slot: u32) -> bool {
    nexus_abi::ipc_recv_v1(
        slot,
        &mut h,
        &mut b,
        nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF,
        0,
    )
    .is_ok()
}
fn ws(cap: u32) { let _ = nexus_abi::waitset_wait(cap, 0); }
RS
  got=$(scan_deadlines "$tmp/clean")
  [ "$(printf '%s\n' "$got" | grep -c 'deadline.rs:3 ipc_recv_v1 deadline=deadline$')" = "1" ] && [ "$(printf '%s\n' "$got" | grep -c .)" = "1" ] || {
    echo "[FAIL] wait-not-poll: deadline scanner expected exactly the bounded recv, got: $got" >&2; exit 1; }
  echo "[ok]   wait-not-poll: scanner self-test passed (2 poll shapes caught, drain + test module skipped, retired spin + pairing symbols caught, timeout form caught, raw deadline caught, waited forms clean, rule 6 symbols caught, yield/timer ratchet counted and enforced)"
  exit 0
fi

"$0" --self-test >/dev/null

hits=$(retired "${ROOTS[@]}")
if [ -n "$hits" ]; then
  echo "[FAIL] wait-not-poll: a retired spin helper is back (a wait is an event: nexus_ipc::exchange, a waitset, the wait on a word):" >&2
  echo "$hits" >&2
  exit 1
fi

hits=$(scan "${ROOTS[@]}")
if [ -n "$hits" ]; then
  echo "[FAIL] wait-not-poll: poll-against-clock function(s) — ZERO remain after TASK-0324 P7-d:" >&2
  echo "$hits" >&2
  echo "       WAIT for the reply (a blocking, EOF-opted receive: the answer or the peer's death); a clock never decides it." >&2
  exit 1
fi
t_hits=$(scan_timeouts "${ROOTS[@]}")
if [ -n "$t_hits" ]; then
  echo "[FAIL] wait-not-poll: clock-bound wait form(s) — ZERO remain after TASK-0324 P7-d (nexus_ipc::exchange waits; pacing is a timer cap on a waitset):" >&2
  echo "$t_hits" >&2
  exit 1
fi
d_hits=$(scan_deadlines "${ROOTS[@]}")
if [ -n "$d_hits" ]; then
  echo "[FAIL] wait-not-poll: raw deadline(s) on an IPC syscall — ZERO remain after TASK-0054C P2-b (a bound is a kernel timer on a declared notify pair, waited for on a waitset — nexus_ipc::timer):" >&2
  echo "$d_hits" >&2
  exit 1
fi
r_hits=$(check_ratchet config/wait-not-poll-ratchet.txt "${ROOTS[@]}" source/libs)
if [ -n "$r_hits" ]; then
  echo "[FAIL] wait-not-poll: a yield or a self-bound timer above the ratchet (config/wait-not-poll-ratchet.txt — may shrink, never grow; TASK-0370 P0):" >&2
  echo "$r_hits" >&2
  echo "       A service sleeps until a frame, a notify or a declared deadline (nexus_ipc::service_loop); a halt parks (nexus_abi::futex::park_forever); a driver waits on its interrupt plus its watchdog." >&2
  exit 1
fi
echo "[PASS] wait-not-poll: no retired spin helper, zero poll-against-clock functions, zero clock-bound wait forms, zero raw IPC deadlines, yields and self-bound timers within the ratchet"
exit 0
