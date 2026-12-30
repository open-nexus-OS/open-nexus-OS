#!/usr/bin/env bash
# Copyright 2024 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
# TASK-0325: the ORIGINAL argv, kept for the resource-envelope re-exec below —
# the profile pre-scan strips `--profile=` out of "$@".
LANE_ORIG_ARGV=("$@")
LANE_START_TS=$(date +%s)
LANE_ENVELOPE_ENFORCED=false
# The virgl GPU bringup (3D context + shader/draw/gradient selftests + GL
# scanout) adds boot time; the stock 90s default cuts the marker ladder a few
# lines short (late services like metricsd miss their ready line). Widen only
# the default — an explicit RUN_TIMEOUT always wins.
if [[ -z "${RUN_TIMEOUT:-}" && "${GPU_MODE:-}" == "virgl" ]]; then
  RUN_TIMEOUT=240s
fi
# TASK-0050 reset lane: ONE run carries TWO boots (guest SBI reboot mid-run),
# so the wall clock covers boot 1 up to the reset plus a full ladder.
if [[ -z "${RUN_TIMEOUT:-}" && "${PROFILE:-}" == "reset" ]]; then
  RUN_TIMEOUT=360s
  export QEMU_READY_GRACE_SECS="${QEMU_READY_GRACE_SECS:-330}"
fi
# TASK-0289-B ota-fallback: FOUR boots in one uart (stage + two bricked
# trials the watcher power-cycles + the loader's exhaustion flip).
if [[ -z "${RUN_TIMEOUT:-}" && "${PROFILE:-}" == "ota-fallback" ]]; then
  RUN_TIMEOUT=600s
  export QEMU_READY_GRACE_SECS="${QEMU_READY_GRACE_SECS:-570}"
fi
# TASK-0330 P7 kfault: TWO boots in one uart — the first dies of the forced kernel page
# fault, the watcher resets it at the panic's last line, the second shows the rescue.
if [[ -z "${RUN_TIMEOUT:-}" && "${PROFILE:-}" == "kfault" ]]; then
  RUN_TIMEOUT=300s
  export QEMU_READY_GRACE_SECS="${QEMU_READY_GRACE_SECS:-270}"
fi
# Re-measured 2026-08-20: the reliability-spine proofs grew the ladder's END
# phase (3-cycle restart storm with real backoffs, evidence journal proofs,
# bootctld bring-up) past the old 90s wall-clock cap — the outer timeout cut
# the storm's third cycle deterministically. 180s outer cap pairs with the
# launcher's 150s ready-grace (early-stop still ends green runs promptly).
# 180s carried the service ladder until TASK-0140/0034 added the updates
# read-surface probe (cold data-volume mount) and the delta lane (base
# deny + a real reconstruction with COPY readback) — honest new work, the
# ladder now finishes at ~180-200s under TCG+icount and two runs died at
# DIFFERENT late phases purely on the clock.
# 2026-09-04: boot (~36 s) + the launcher's 200 s ready-grace must fit; the
# early stop ends green runs long before this bound.
RUN_TIMEOUT=${RUN_TIMEOUT:-300s}
RUN_UNTIL_MARKER=${RUN_UNTIL_MARKER:-1}
RUN_PHASE=${RUN_PHASE:-}
NEXUS_FORCE_WORKSPACE_TARGET=${NEXUS_FORCE_WORKSPACE_TARGET:-1}
if [[ "$NEXUS_FORCE_WORKSPACE_TARGET" == "1" ]]; then
  export CARGO_TARGET_DIR="$ROOT/target"
fi

# ---------------------------------------------------------------------------
# TASK-0023B P4-05: harness profile dispatch.
#
# `--profile=<name>` reads `[profile.<name>]` from the proof-manifest
# (P5-00: now a v2 split tree under
# `source/apps/selftest-client/proof-manifest/`; root is
# `manifest.toml`) via the host CLI
# (`nexus-proof-manifest list-env --profile=<name>`) and forwards the
# resolved env dictionary to the rest of this script. Bash arrays
# (`expected_sequence`, `PHASES`, `PHASE_START_MARKER`) currently mirror
# the manifest; a mirror-check (`pm_mirror_check`) fails fast on drift.
# Full array-purge migration lands incrementally in P4-06+.
# ---------------------------------------------------------------------------
PROFILE=""
PM_CLI_DEFAULT="$ROOT/target/debug/nexus-proof-manifest"
NEXUS_PROOF_MANIFEST_BIN=${NEXUS_PROOF_MANIFEST_BIN:-}
# P5-00: the legacy single-file `proof-manifest.toml` has been deleted;
# point at the v2 root manifest under `proof-manifest/manifest.toml`.
# Override via NEXUS_PROOF_MANIFEST_PATH if you need to test against an
# alternative tree (e.g. a vendor fork).
NEXUS_PROOF_MANIFEST_PATH=${NEXUS_PROOF_MANIFEST_PATH:-"$ROOT/source/apps/selftest-client/proof-manifest/manifest.toml"}
PM_MIRROR_CHECK=${PM_MIRROR_CHECK:-1}

# Pre-scan argv for `--profile=<name>`; preserve the rest for downstream
# parsers (RUN_PHASE etc still come from env per legacy contract).
new_args=()
for arg in "$@"; do
  case "$arg" in
    --profile=*) PROFILE="${arg#--profile=}" ;;
    *) new_args+=("$arg") ;;
  esac
done
if [[ ${#new_args[@]} -gt 0 ]]; then
  set -- "${new_args[@]}"
else
  set --
fi
if [[ -n "$PROFILE" ]]; then
  PROFILE=${PROFILE,,}
fi

# Resolve the CLI binary lazily (build on first invocation if missing).
pm_cli() {
  if [[ -n "$NEXUS_PROOF_MANIFEST_BIN" && -x "$NEXUS_PROOF_MANIFEST_BIN" ]]; then
    echo "$NEXUS_PROOF_MANIFEST_BIN"
    return 0
  fi
  if [[ -x "$PM_CLI_DEFAULT" ]]; then
    # #region agent log
    if declare -F agent_debug_log >/dev/null 2>&1; then
      agent_debug_log "${RUN_ID:-qemu-preinit}" "H5" "scripts/qemu-test.sh:pm-cli-select" "selected proof-manifest CLI from workspace target" \
        "{\"path\":\"$PM_CLI_DEFAULT\",\"source\":\"workspace-target\"}"
    fi
    # #endregion
    echo "$PM_CLI_DEFAULT"
    return 0
  fi
  # Try cargo-target candidates produced by sandboxed builds.
  for cand in \
    "$ROOT/target/debug/nexus-proof-manifest" \
    /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-proof-manifest; do
    if [[ -x "$cand" ]]; then
      # #region agent log
      if declare -F agent_debug_log >/dev/null 2>&1; then
        agent_debug_log "${RUN_ID:-qemu-preinit}" "H5" "scripts/qemu-test.sh:pm-cli-select" "selected proof-manifest CLI from sandbox cache" \
          "{\"path\":\"$cand\",\"source\":\"sandbox-cache\"}"
      fi
      # #endregion
      echo "$cand"
      return 0
    fi
  done
  echo "[info] building nexus-proof-manifest CLI..." >&2
  # One pinned toolchain (rust-toolchain.toml) — no floating `+stable`: the
  # harness gate must not build the manifest CLI with a different compiler
  # than the rest of the tree (same rule as `just check` / `scripts/build.sh`).
  (cd "$ROOT" && cargo build -p nexus-proof-manifest --bin nexus-proof-manifest --quiet) 1>&2
  for cand in \
    "$ROOT/target/debug/nexus-proof-manifest" \
    /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-proof-manifest; do
    if [[ -x "$cand" ]]; then
      # #region agent log
      if declare -F agent_debug_log >/dev/null 2>&1; then
        agent_debug_log "${RUN_ID:-qemu-preinit}" "H5" "scripts/qemu-test.sh:pm-cli-select" "selected proof-manifest CLI after build" \
          "{\"path\":\"$cand\",\"source\":\"post-build-scan\"}"
      fi
      # #endregion
      echo "$cand"
      return 0
    fi
  done
  echo "[error] could not locate nexus-proof-manifest binary" >&2
  return 1
}

# Source env from the manifest profile chain (extends-aware).
#
# The profile is the SINGLE SOURCE OF TRUTH for lane topology (harts, icount,
# REQUIRE_* gates). A caller-exported value for a manifest-declared key used
# to be silently clobbered here, which let a lane lie about what it ran:
# `ci-os-smp1` passed `SMP=1` (deterministic 1 hart + icount by name and by
# comment) and got the profile's `SMP=2 QEMU_NO_ICOUNT=1` — i.e. `test-all`'s
# "deterministic boot gate" was really the 2-hart MTTCG lane, and it
# inherited that lane's nondeterministic cpu1 bring-up (the flaky
# `KSELFTEST: runtime timer budget ok`). A caller value that CONTRADICTS the
# profile is therefore a hard stop: declare the lane you want as a profile.
# NEXUS_PROFILE_ENV_OVERRIDE=1 keeps the caller's value (loudly) for a local
# one-off — never in a gate, never in CI.
#
# Note: keys the manifest can declare must not be defaulted by this script
# before this function runs, otherwise the script's own default reads as
# "caller intent" here.
pm_apply_profile_env() {
  local profile=$1
  local cli
  cli=$(pm_cli) || return 1
  # TASK-0331 P0 (runner truth): this script runs only the profiles that declare it. A profile
  # of another runner (the 2-VM lane's tools/os2vm.sh) booted here would wait for markers that
  # cannot exist on one machine and fail for a fabricated reason.
  local runner
  runner=$("$cli" runner --profile="$profile" --manifest="$NEXUS_PROOF_MANIFEST_PATH" 2>/dev/null || true)
  if [[ -n "$runner" && "$runner" != "scripts/qemu-test.sh" ]]; then
    echo "[error] profile '$profile' declares runner '$runner' — run it with: just test-os $profile" >&2
    return 1
  fi
  local env_lines
  if ! env_lines=$("$cli" list-env --profile="$profile" --manifest="$NEXUS_PROOF_MANIFEST_PATH" 2>&1); then
    echo "[error] proof-manifest list-env failed for profile '$profile':" >&2
    echo "$env_lines" >&2
    return 1
  fi
  local conflicts=0
  while IFS='=' read -r k v; do
    [[ -z "$k" ]] && continue
    # Strip surrounding single-quotes added by `shell_quote`.
    if [[ "$v" == \'*\' ]]; then
      v="${v#\'}"
      v="${v%\'}"
    fi
    if [[ -n "${!k+x}" && "${!k}" != "$v" ]]; then
      if [[ "${NEXUS_PROFILE_ENV_OVERRIDE:-0}" == "1" ]]; then
        echo "[warn] proof-manifest($profile): caller override KEPT $k=${!k} (profile declares '$v')" >&2
        continue
      fi
      echo "[error] proof-manifest($profile): env conflict for $k — caller='${!k}', profile declares '$v'" >&2
      conflicts=$((conflicts + 1))
      continue
    fi
    export "$k=$v"
    echo "[info] proof-manifest($profile): $k=$v" >&2
  done <<< "$env_lines"
  if (( conflicts > 0 )); then
    cat >&2 <<EOF
[error] $conflicts profile-env conflict(s) for profile=$profile — refusing to run a
        lane that would not match its own declaration. The proof-manifest
        profile owns lane topology; pick the profile that declares what you
        want instead of overriding it:
          --profile=smp1   deterministic 1 hart + icount (the test-all gate)
          --profile=smp    2 harts, MTTCG, secondary-hart proofs required
        Profiles live in source/apps/selftest-client/proof-manifest/profiles/.
        NEXUS_PROFILE_ENV_OVERRIDE=1 forces the caller's value for a local
        one-off (never in CI or a gate).
EOF
    return 1
  fi
}

# Mirror-check disabled — manifest is the single source of truth.
# pm_mirror_check (lines 131-157) and expected_sequence (lines 366-532)
# have been removed. Use `nexus-proof-manifest verify-uart` instead.
# See P4-06+: "Full array-purge migration" in manifest profiles.
# below for the `full` profile) matches the manifest's expected-marker
# projection for the same profile. Drift = hard fail.
pm_mirror_check() {
  local profile=${1:-full}
  [[ "$PM_MIRROR_CHECK" != "1" ]] && return 0
  local cli
  cli=$(pm_cli) || return 1
  local manifest_seq
  manifest_seq=$("$cli" list-markers --profile="$profile" --manifest="$NEXUS_PROOF_MANIFEST_PATH") || return 1
  local script_seq
  script_seq=$(printf '%s\n' "${expected_sequence[@]}")
  # Manifest is a superset (it also tracks diagnostic / FAIL markers that
  # qemu-test.sh does not gate on). Drift check: every script-side marker
  # MUST appear in the manifest's `full` projection.
  local missing
  missing=$(comm -23 <(printf '%s\n' "$script_seq" | sort -u) <(printf '%s\n' "$manifest_seq" | sort -u))
  if [[ -n "$missing" ]]; then
    echo "[error] proof-manifest mirror-check: in-script expected_sequence has markers absent from manifest profile=$profile:" >&2
    printf '         %s\n' $missing >&2
    return 1
  fi
}

if [[ -n "$PROFILE" ]]; then
  pm_apply_profile_env "$PROFILE" || exit 1
fi

REQUIRE_SMP=${REQUIRE_SMP:-0}
QEMU_LOG_MAX=${QEMU_LOG_MAX:-52428800}
UART_LOG_MAX=${UART_LOG_MAX:-10485760}
# Semantic log directory: profile + iso8601 timestamp.
LOG_PROFILE=${PROFILE:-full}
LOG_DIR=${LOG_DIR:-"$ROOT/build/logs/$LOG_PROFILE--$(date +%Y-%m-%dT%H-%M-%S)"}
mkdir -p "$LOG_DIR"
# Symlink immediately so agents find the latest run even on failure.
ln -sfn "$LOG_DIR" "$ROOT/build/logs/latest" 2>/dev/null || true
HYPOTHESIS_LOG=${HYPOTHESIS_LOG:-$LOG_DIR/hypothesis.json}
RUN_ID=${RUN_ID:-"qemu-$(date +%s)-$$"}
export LOG_DIR HYPOTHESIS_LOG RUN_ID

# Log files go into the per-run directory, not repo root.
UART_LOG=${UART_LOG:-$LOG_DIR/uart.log}
QEMU_LOG=${QEMU_LOG:-$LOG_DIR/qemu.stderr}

# grep -c exits 1 on zero matches, so `$(grep -c ... || echo 0)` produces "0\n0".
# Use this helper instead: strips newlines, defaults to "0" when empty.
count_lines() {
  local n
  n=$(grep -aFc "$1" "$UART_LOG" 2>/dev/null | tr -d '\n' || true)
  printf '%s' "${n:-0}"
}

# #region agent log (ndjson hypothesis writer)
agent_debug_log() {
  local run_id=$1
  local hypothesis_id=$2
  local location=$3
  local message=$4
  local data_json=${5:-"{}"}
  local ts
  ts=$(date +%s%3N 2>/dev/null || date +%s000)
  # Strip embedded newlines from data_json — grep -c / wc -l output contains \n.
  data_json=$(printf '%s' "$data_json" | tr -d '\n\r')
  printf '{"runId":"%s","hypothesisId":"%s","location":"%s","message":"%s","data":%s,"timestamp":%s}\n' \
    "$run_id" "$hypothesis_id" "$location" "$message" "$data_json" "$ts" >>"$HYPOTHESIS_LOG" 2>/dev/null || true
}
# #endregion agent log

# #region agent log (session-specific input debug helper — delegates to agent_debug_log)
agent_input_debug_log() {
  agent_debug_log "$@"
}
# #endregion agent log

# ---------------------------------------------------------------------------
# TASK-0325 / ADR-0063: a lane accounts for its own resources and NEVER dies
# silently.
#
# Until 2026-09-11 an external supervisor that killed this lane — an OOM
# killer, a CI watchdog, a Ctrl-C — left nothing behind: the run directory
# stopped mid-stream and a later reader could not tell a kill from a hang,
# a QEMU crash or a wedged guest. Four runs died that way in one evening
# (TASK-0324 P4e-2's proof set) and each one read as "unexplained". The
# harness that refuses a green marker without behaviour was producing
# verdicts nobody could decode.
#
# `lane_on_signal` writes that witness. `lane_resource_snapshot` records what
# the lane actually consumed on EVERY run, so the envelope the profile
# declares stays evidence-based instead of guessed.
# ---------------------------------------------------------------------------
lane_cgroup_path() {
  local rel
  rel=$(awk -F: '/^0::/{print $3}' /proc/self/cgroup 2>/dev/null) || return 1
  [[ -n "$rel" && -d "/sys/fs/cgroup$rel" ]] || return 1
  printf '/sys/fs/cgroup%s' "$rel"
}

# One ndjson record with the cgroup's memory accounting. Best-effort by
# design: no cgroup (or an older kernel without `memory.peak`) means no
# record, never a failure — the snapshot is evidence, not a gate.
lane_resource_snapshot() {
  local where=$1
  local base peak current high max events
  # ONLY from the lane's own scope. Without the re-exec this process sits in
  # the enclosing session cgroup, whose numbers are the whole login session's
  # (measured 2026-09-11: 7.07 GB peak — the desktop, not the lane). A record
  # labelled "lane" that actually measures the machine is worse than no record.
  [[ "${NEXUS_LANE_SCOPE:-0}" == "1" ]] || return 0
  base=$(lane_cgroup_path) || return 0
  [[ -r "$base/memory.peak" ]] || return 0
  peak=$(cat "$base/memory.peak" 2>/dev/null || echo 0)
  current=$(cat "$base/memory.current" 2>/dev/null || echo 0)
  high=$(cat "$base/memory.high" 2>/dev/null || echo unset)
  max=$(cat "$base/memory.max" 2>/dev/null || echo unset)
  events=$(tr '\n' ' ' < "$base/memory.events" 2>/dev/null || true)
  # The envelope verdict comes from the cgroup's OWN counters, never from an
  # exit code: a scope that breaches its wall may end as SIGKILL(137) or, when
  # the service manager tears the scope down first, as SIGTERM(143) — measured both ways on
  # 2026-09-11. `max`/`oom_kill` say what actually happened.
  local hit_max oom_kills
  hit_max=$(awk '/^max /{print $2}' "$base/memory.events" 2>/dev/null || echo 0)
  oom_kills=$(awk '/^oom_kill /{print $2}' "$base/memory.events" 2>/dev/null || echo 0)
  if (( ${hit_max:-0} > 0 || ${oom_kills:-0} > 0 )); then
    echo "[FAIL] qemu-test: resource envelope EXCEEDED (MemoryMax=$max) — hit the wall ${hit_max}x, ${oom_kills} OOM kill(s) inside the lane's own cgroup" >&2
    agent_debug_log "$RUN_ID" "R" "scripts/qemu-test.sh:$where" "lane resource envelope exceeded" \
      "{\"memory_max\":\"${max}\",\"memory_peak\":${peak:-0},\"hit_max\":${hit_max:-0},\"oom_kills\":${oom_kills:-0}}"
  fi
  agent_debug_log "$RUN_ID" "R" "scripts/qemu-test.sh:$where" "lane resource snapshot" \
    "{\"memory_peak\":${peak:-0},\"memory_current\":${current:-0},\"memory_high\":\"${high}\",\"memory_max\":\"${max}\",\"events\":\"${events% }\",\"enforced\":${LANE_ENVELOPE_ENFORCED}}"
}

# The witness for an externally terminated lane. Deliberately NOT written into
# the UART log: that file carries what the GUEST said, and a harness line in it
# would corrupt marker analysis. Evidence goes where evidence goes —
# hypothesis.json (docs/testing/run-logs.md) — plus stderr for the human.
lane_on_signal() {
  local sig=$1
  local num=$2
  local elapsed=$(( $(date +%s) - LANE_START_TS ))
  local phase="${RUN_PHASE:-unknown}"
  local half="supervisor"
  [[ "${NEXUS_LANE_SCOPE:-0}" == "1" ]] && half="lane"
  lane_resource_snapshot "signal"
  agent_debug_log "$RUN_ID" "R" "scripts/qemu-test.sh:signal" "lane terminated externally" \
    "{\"signal\":\"$sig\",\"elapsed_s\":$elapsed,\"phase\":\"$phase\",\"profile\":\"${PROFILE:-full}\",\"half\":\"$half\"}"
  echo "[FAIL] qemu-test: $half terminated externally (signal $sig) after ${elapsed}s phase=$phase profile=${PROFILE:-full}" >&2
  echo "[FAIL] qemu-test: this run has NO verdict — it was killed, not failed. See $HYPOTHESIS_LOG" >&2
  exit $((128 + num))
}
trap 'lane_on_signal TERM 15' TERM
trap 'lane_on_signal INT 2' INT
trap 'lane_on_signal HUP 1' HUP

# ---------------------------------------------------------------------------
# TASK-0325 P1 / ADR-0063 rule 2: the lane declares what it needs from the
# machine in its PROFILE, next to its topology and markers, and runs inside a
# cgroup carrying exactly that. `MemoryHigh` is the declared working set
# (crossing it reclaims); `MemoryMax` is the wall that says "this is a bug"
# (crossing it kills INSIDE the lane's own cgroup, where the trap above turns
# it into a readable verdict instead of an anonymous SIGKILL).
#
# Where no user cgroup scope is available (CI containers, a bare login shell) the
# lane says so once and runs unenforced. It never claims an envelope it does
# not have.
# ---------------------------------------------------------------------------
lane_envelope_reexec() {
  if [[ "${NEXUS_LANE_SCOPE:-0}" == "1" ]]; then
    LANE_ENVELOPE_ENFORCED=true
    return 0
  fi
  local high=${NEXUS_LANE_MEM_HIGH:-} max=${NEXUS_LANE_MEM_MAX:-}
  local cpu=${NEXUS_LANE_CPU_WEIGHT:-} io=${NEXUS_LANE_IO_WEIGHT:-}
  [[ -z "$high$max$cpu$io" ]] && return 0
  if ! command -v systemd-run >/dev/null 2>&1 || [[ -z "${XDG_RUNTIME_DIR:-}" ]] \
     || [[ ! -d /sys/fs/cgroup/user.slice ]]; then
    echo "[warn] qemu-test: lane envelope declared but NOT enforced (no user cgroup scope available)" >&2
    agent_debug_log "$RUN_ID" "R" "scripts/qemu-test.sh:envelope" "lane envelope unenforced" \
      "{\"reason\":\"no user cgroup scope\",\"memory_high\":\"$high\",\"memory_max\":\"$max\"}"
    return 0
  fi
  local props=()
  [[ -n "$high" ]] && props+=(-p "MemoryHigh=$high")
  [[ -n "$max" ]] && props+=(-p "MemoryMax=$max")
  [[ -n "$cpu" ]] && props+=(-p "CPUWeight=$cpu")
  [[ -n "$io" ]] && props+=(-p "IOWeight=$io")
  echo "[info] qemu-test: lane envelope ${props[*]}" >&2
  agent_debug_log "$RUN_ID" "R" "scripts/qemu-test.sh:envelope" "lane envelope applied" \
    "{\"memory_high\":\"$high\",\"memory_max\":\"$max\",\"cpu_weight\":\"$cpu\",\"io_weight\":\"$io\"}"
  local rc=0
  set +e
  NEXUS_LANE_SCOPE=1 systemd-run --user --scope --quiet --collect "${props[@]}" -- \
    "$0" ${LANE_ORIG_ARGV[@]+"${LANE_ORIG_ARGV[@]}"}
  rc=$?
  set -e
  # No exit-code guessing here: the inner run holds the cgroup and reports the
  # envelope verdict from `memory.events` into the SAME hypothesis.json.
  # The inner run owns the verdict and already wrote its exit summary.
  trap - EXIT TERM INT HUP
  exit "$rc"
}

# #region agent log (always-on exit summary; Slice B)
agent_on_exit() {
  local code=$?
  # The lane's lab servers end with it on every exit path (a stale one would hold its port
  # into the next lane).
  if declare -F lab_sntp_stop >/dev/null; then lab_sntp_stop; fi
  if declare -F lab_tls_stop >/dev/null; then lab_tls_stop; fi
  if declare -F lab_bulk_stop >/dev/null; then lab_bulk_stop; fi
  local saw_init=false
  local dhcp_bound=false
  local static_profile=false
  if [[ -f "$UART_LOG" ]]; then
    if grep -aFq "init: start" "$UART_LOG"; then saw_init=true; fi
    if grep -aFq "net: dhcp bound" "$UART_LOG"; then dhcp_bound=true; fi
    # RFC-0105 §2: no DHCP fallback by deadline — a declared static profile or DHCP.
    if grep -aFq "net: static address" "$UART_LOG"; then static_profile=true; fi
  fi
  agent_debug_log "$RUN_ID" "A" "scripts/qemu-test.sh:exit" "qemu smoke exit summary" \
    "{\"exit_code\":$code,\"saw_init_start\":$saw_init,\"dhcp_bound\":$dhcp_bound,\"static_profile\":$static_profile}"
  # TASK-0325: what this lane actually cost, every run — the evidence the
  # declared envelope is derived from.
  lane_resource_snapshot "exit"
}
trap agent_on_exit EXIT
# The envelope re-exec must happen before any build or QEMU work, but after
# the run directory and the ndjson writer exist, so both halves log into the
# SAME run directory.
lane_envelope_reexec
# #endregion agent log

# Continuous QEMU tracing can easily balloon into tens of gigabytes; trim the
# tail post-run to keep CI artifacts and local logs manageable.
trim_log() {
  local file=$1 max=$2
  if [[ -f "$file" ]]; then
    local sz
    sz=$(wc -c <"$file" || echo 0)
    if [[ "$sz" -gt "$max" ]]; then
      echo "[info] Trimming $file from ${sz} bytes to last $max bytes" >&2
      tail -c "$max" "$file" >"${file}.tmp" && mv "${file}.tmp" "$file"
    fi
  fi
}

rm -f "$UART_LOG" "$QEMU_LOG"

# Build truth (TASK-0324 P0): the session mode is a build input — netstackd's
# manifest adds `qemu-smoke` for proof boots (single-VM ladders deterministic
# even with flaky slirp DHCP). Export it so scripts/build.sh resolves it.
export QEMU_SESSION_MODE="${QEMU_SESSION_MODE:-proof}"

# TASK-0014/TASK-0057: enforce the canonical os-lite service payload set for
# deterministic QEMU proofs from cargo metadata. The order policy lives in
# `scripts/discover-services.sh`; do not duplicate a static list here.
INIT_LITE_SERVICE_LIST="$(scripts/discover-services.sh --list | paste -sd, -)"
export INIT_LITE_SERVICE_LIST
# #region agent log (H1: qemu-test effective config in make path)
agent_debug_log "$RUN_ID" "H1" "scripts/qemu-test.sh:effective-config" "effective flags/env before qemu run" \
  "{\"run_timeout\":\"$RUN_TIMEOUT\",\"run_until_marker\":\"$RUN_UNTIL_MARKER\",\"run_phase\":\"${RUN_PHASE:-}\",\"require_smp\":\"${REQUIRE_SMP:-0}\",\"smp\":\"${SMP:-}\",\"makelevel\":\"${MAKELEVEL:-}\",\"mode\":\"${MODE:-}\",\"qemu_session_mode\":\"${QEMU_SESSION_MODE:-proof}\",\"qemu_marker_level\":\"${QEMU_MARKER_LEVEL:-proof}\",\"guest_selftest_mode\":\"${NEXUS_SELFTEST_MODE:-}\",\"guest_selftest_profile\":\"${NEXUS_SELFTEST_PROFILE:-}\",\"qemu_icount_args\":\"${QEMU_ICOUNT_ARGS:-}\",\"service_list\":\"${INIT_LITE_SERVICE_LIST:-}\",\"cargo_target_dir\":\"${CARGO_TARGET_DIR:-}\",\"hypothesis_log\":\"$HYPOTHESIS_LOG\",\"log_dir\":\"$LOG_DIR\"}"
# #endregion

QEMU_EXTRA_ARGS=()
if [[ "${DEBUG_QEMU:-0}" == "1" ]]; then
  QEMU_EXTRA_ARGS+=(-S -gdb tcp:localhost:1234)
fi


# RFC-0014 Phase 2: phase mapping for QEMU smoke triage + early exit.
# A "phase" is a named slice of the marker ladder. Failures should report the first failing phase.
declare -a PHASES=(
  "bring-up"
  "input-startup"
  "mmio"
  "routing"
  "ota"
  "policy"
  "logd"
  "vfs"
  "end"
)
declare -A PHASE_START_MARKER=(
  ["bring-up"]="init: start"
  ["input-startup"]="init: start"
  ["mmio"]="execd: ready"
  ["routing"]="SELFTEST: ipc routing keystored ok"
  ["ota"]="SELFTEST: ota stage ok"
  ["policy"]="SELFTEST: policy allow ok"
  ["logd"]="logd: ready"
  ["vfs"]="SELFTEST: vfs stat ok"
)
declare -A PHASE_END_MARKER=(
  ["bring-up"]="execd: ready"
  ["input-startup"]="inputd: os service payload ready"
  # RFC-0105 §3 rule 2 (TASK-0375): the harness holds no device on QEMU either — its device
  # probes say so (`skipped (no device granted)`), never a faked ok.
  ["mmio"]="SELFTEST: cap query vmo skipped (no device granted)"
  ["routing"]="SELFTEST: ipc routing ok"
  ["ota"]="SELFTEST: ota rollback ok"
  ["policy"]="SELFTEST: policy malformed ok"
  ["logd"]="SELFTEST: log query ok"
  ["vfs"]="SELFTEST: vfs ebadf ok"
  ["end"]="SELFTEST: end"
)

# hidrawd emits payload-ready unconditionally at service start (device probe
# happens later), so all three input services belong in the base ladder.
declare -a INPUT_STARTUP_MARKERS=(
  "hidrawd: os service payload ready"
  "touchd: os service payload ready"
  "inputd: os service payload ready"
)

find_marker_index() {
  local needle=$1
  shift
  local -a arr=("$@")
  local i
  for i in "${!arr[@]}"; do
    if [[ "${arr[$i]}" == "$needle" ]]; then
      echo "$i"
      return 0
    fi
  done
  return 1
}

print_phase_help() {
  echo "[error] Unknown RUN_PHASE='$RUN_PHASE' (supported: $(printf "%s " "${PHASES[@]}"))" >&2
}

print_uart_excerpt() {
  local start_marker=$1
  local prev_marker=${2:-}
  local max_lines=${3:-220}

  echo "[info] --- uart excerpt (bounded, phase-scoped) ---" >&2
  echo "[info] start_marker='$start_marker' prev_marker='${prev_marker:-}'" >&2

  local start_line=""
  if [[ -n "$prev_marker" ]]; then
    start_line=$(grep -aFn "$prev_marker" "$UART_LOG" | head -n1 | cut -d: -f1 || true)
  fi
  if [[ -z "$start_line" && -n "$start_marker" ]]; then
    start_line=$(grep -aFn "$start_marker" "$UART_LOG" | head -n1 | cut -d: -f1 || true)
  fi
  if [[ -z "$start_line" ]]; then
    echo "[info] (no start marker found; showing last $max_lines lines)" >&2
    tail -n "$max_lines" "$UART_LOG" >&2 || true
    return 0
  fi
  local end_line=$((start_line + max_lines))
  awk -v s="$start_line" -v e="$end_line" 'NR>=s && NR<=e { print }' "$UART_LOG" >&2 || true
}

# Verify markers printed by the OS stack and selftest client. The harness waits
# for os-lite init to announce each service twice (`init: start <svc>` then
# `init: up <svc>`) before the packagefsd/vfsd readiness markers, the execd
# lifecycle markers, and the selftest tail. If os-lite userspace did not run,
# fall back to kernel selftest completion markers to avoid spurious failures
# during bring-up.
#
# For headless/display-gpu profiles, truncate before display-specific markers
# (windowd: systemui loaded, launcher:, SELFTEST: ui*) which require GTK.

# TASK-0246 P5: the block plane's backend markers — one list, used by both ladders below.
# Every lane boots from the virtio disk except the SDHCI one, which has none: nxboot
# finds the SD host behind the ECAM host (QEMU virt: 00:01.0 on line 33) and the block
# owner serves it by ADMA2 on an 8-bit bus at HS52 (the values this machine yields).
case "${PROFILE:-full}" in
  sdhci)
    BLK_BACKEND_MARKERS=(
      "init: devices from pci ok (hosts=1 functions=2 sd=00:01.0 bar=0x40000000 irq=33 caps=0x057c34b4)"
      "disk=/soc/pci@30000000/mmc@1,0)"
      "init: boot disk ok (kind=sdhci-pci record=/soc/pci@30000000/mmc@1,0 irq=33 master=on)"
      "blkd: backend ok (kind=sdhci-pci soc=none record=/soc/pci@30000000/mmc@1,0 mode=hs52 bus=8"
    )
    ;;
  *)
    BLK_BACKEND_MARKERS=(
      "blkd: backend ok (kind=virtio-blk soc=not-needed record=/soc/virtio_mmio@"
      "blk: irq bound"
      "blk: irq completion on"
    )
    ;;
esac

# TASK-0328 U1 (RFC-0099): the USB host stack's ladder — QEMU's xHCI behind the ECAM host
# (00:01.0, its 64-bit BAR high, INTA on line 33), a full-speed hub on QEMU's first USB 2 port
# (root port 5: `qemu-xhci` numbers its four USB 3 ports first), a boot keyboard on hub port 1
# and a boot mouse on hub port 2. The values are the lane's own, measured 2026-10-04; every
# other lane has no host controller and says so. TASK-0253B (RFC-0099 §5): on every lane xhcid
# serves the HID boot class and hidrawd's subscription is admitted (policyd: `usb.hid`); on the
# USB lanes hidrawd's USB source names both devices.
USB_CLASS_MARKERS=(
  "xhcid: serving (class=hid-boot)"
  "xhcid: hid class subscribed (interfaces="
  "hidrawd: usb hid subscribed"
)
case "${PROFILE:-full}" in
  usb|usb-visible|lowmem|many-windows|many-apps|wlan-sim|wlan-sim-again)
    USB_MARKERS=(
      "init: usb host from pci (00:01.0 bar=0x400000000 irq=33)"
      "xhcid: controller ok (version=1.00 ports=8 slots=64 csz=32 scratch=0 irq=33)"
      "xhcid: ready (ports=8 connected=1)"
      "xhcid: device enumerated (vid=0409 pid=55aa class=9 speed=full slot=1 route=0x0)"
      "xhcid: hub (slot=1 port=5 speed=full ports=8 ttt=0)"
      "xhcid: device enumerated (vid=0627 pid=0001 class=3 speed=full slot=2 route=0x1)"
      "xhcid: hid boot interface (vid=0627 pid=0001 role=keyboard if=0 ep=0x81 mps=8 interval=10 slot=2)"
      "xhcid: device enumerated (vid=0627 pid=0001 class=3 speed=full slot=3 route=0x2)"
      "xhcid: hid boot interface (vid=0627 pid=0001 role=mouse if=0 ep=0x81 mps=4 interval=10 slot=3)"
      "${USB_CLASS_MARKERS[@]}"
      "hidrawd: usb hid device (vid=0627 pid=0001 role=keyboard)"
      "hidrawd: usb hid device (vid=0627 pid=0001 role=mouse)"
    )
    ;;
  *)
    USB_MARKERS=(
      "init: usb plane none (no host controller)"
      "xhcid: no host controller (usb plane none)"
      "${USB_CLASS_MARKERS[@]}"
    )
    ;;
esac
# TASK-0253B: the desktop driven over USB alone (`usb-visible`: no virtio input device). The
# injector's QMP input reaches the USB keyboard and mouse; the input chain must run through
# xhcid and hidrawd's USB source end to end — raw report in (I1), wire batch out (I2), inputd's
# live routes, the cursor moved on screen, the launcher click routed (`SELFTEST: ui v2 input ok`).
USB_INPUT_CHAIN_MARKERS=(
  "hidrawd: ready"
  "hidrawd: usb hid report seen"
  "hidrawd: chain I1 device event (raw HID polled)"
  "hidrawd: ingress adapter ready"
  "hidrawd: chain I2 wire sent to inputd"
  "inputd: live pointer route on"
  "inputd: live keyboard route on"
  "windowd: cursor move visible"
  "SELFTEST: ui v2 input ok"
)
USB_INPUT_MARKERS=(
  "${USB_INPUT_CHAIN_MARKERS[@]}"
  # TASK-0074 / ADR-0068: the injector opens the shell's shutdown alert with the pointer
  # (Control-Center pill → power button) and closes it with ESC over the USB keyboard — the
  # runtime's modal stack mirrored to windowd's ONE verb and back off, ESC delivered to a
  # surface WITHOUT a text field (imed `FIELD_KIND_NONE`), presses routed while the flag was on.
  "apphost: modal open (depth=1)"
  "windowd: win modal on (id="
  "apphost: modal dismiss (reason=escape)"
  "windowd: win modal off (id="
  "SELFTEST: ui v10 dialog ok"
  "SELFTEST: ui v10 live modal ok"
  # TASK-0066 / ADR-0069: the injector then opens the launcher, launches the settings app and
  # tiles its window with Super+Ctrl chords over the USB keyboard — inputd's one-shot fact,
  # windowd's one geometry path, Return brings the frame back.
  "windowd: wm chord (zone=left-half"
  "windowd: wm tile (zone=left-half"
  "windowd: wm return (id="
  "SELFTEST: ui v7 tile ok"
  # TASK-0333 6d / ADR-0083: then Super+Ctrl+M hides the settings window — windowd states
  # `hidden`, abilitymgr freezes the app's process through execd once the grace has run out —
  # and Super+Ctrl+M on the bare desktop brings it back: `focused`, thawed. The compositor
  # states, the authority decides, the parent orders.
  "windowd: minimize id=app"
  "execd: freeze (pid="
  "abilitymgr: suspend (inst="
  # TASK-0333 6f-1 / ADR-0087: while it is frozen the harness runs the drill at `critical` — memd
  # squeezes the frozen app before any kill: abilitymgr orders execd, execd runs the batches, the
  # totals come back up; only then does the injector bring the window back (the pages return on
  # touch).
  "execd: squeeze (pid="
  "abilitymgr: squeeze (inst="
  "memd: squeeze (pid="
  "SELFTEST: mem squeeze ok ("
  # TASK-0333 6f-2 / ADR-0088: still frozen, the next drill at `critical` — memd, the pager,
  # asks the RNG service to seed the kernel's swap key, opens the `swap` partition and seals the
  # squeezed app's records out (written, then committed); the thaw pages them back before the
  # app asks.
  "rngd: swap key seeded"
  "memd: swap on (slots="
  "memd: swap out (pid="
  "SELFTEST: swap out ok ("
  "execd: thaw (pid="
  "memd: swap in (pid="
  "SELFTEST: swap in ok ("
  "SELFTEST: ability lifecycle ok (fg->hidden->frozen->fg)"
  # TASK-0333 6e-1 / ADR-0086: the hidden window wrote its `@persist` record (the grace); then
  # Super+Ctrl+W closes it (the record again, on the way out), the launcher opens settings once
  # more and the new process restores the record before its first frame.
  "apphost: persist saved ("
  "windowd: wm chord (zone=close"
  "SELFTEST: app restore ok ("
  # TASK-0333 6e-2 / ADR-0086: the lifecycle authority pushed the app's bands to the memory
  # authority; Super+Ctrl+M hides the restored window once more, the grace freezes it, and the
  # harness runs the pressure drill at `critical` — memd picks the frozen app, orders abilitymgr,
  # abilitymgr orders execd, the reap comes back as the band `gone`: the kill is proven.
  "memd: band (pid="
  "SELFTEST: mem pressure drill ("
  # 6e-3 (RFC-0100 §3): the drill's `warn` — run while the thawed app is on screen — is told
  # onward: memd to gpud and windowd (both took it), windowd to every app window, app-host
  # naming it (and raising the host event `MemoryPressure` into the program). The drill's
  # `critical` follows once the app is frozen again (the kill, below).
  "SELFTEST: mem pressure fanout ok ("
  "gpud: mem pressure (level=warn"
  "windowd: mem pressure (level=warn"
  "apphost: mem pressure (level=warn"
  "memd: kill (pid="
  "abilitymgr: kill (inst="
  "execd: kill (pid="
  # TASK-0333 6f-2 / ADR-0088: the victim was swapped out first (the drill's second freeze:
  # squeeze, swap-out, kill); its objects' death tells the pager their slots.
  "memd: swap drop (slots="
  "SELFTEST: mem pressure kill ok ("
  # TASK-0333 6f-3: the proven kill is recorded in the state store and read back (memd's
  # journal; the drill's kill says reason=drill).
  "SELFTEST: memd journal ok (reason=drill"
  # TASK-0067B: then it opens the top-bar search, picks Clipboard, types a word no prefill
  # item contains, selects it (Ctrl+A), copies it (Ctrl+C), pastes it back (Ctrl+V) and
  # presses the first card — which exists only because the copy re-read the history at once.
  # windowd's focus truth reached clipboardd; the copy and the paste crossed app-host's
  # editing path; the card was copied back through app-host.
  "clipboardd: focus truth live"
  "apphost: text copy ok"
  "apphost: text paste ok"
  "apphost: dsl svc clipboard.restore ok (seq="
  "SELFTEST: ui v7 clipboard ok"
  # TASK-0346 / RFC-0113: the keys rode inputd's key channel to windowd; the search field's
  # caret was windowd's own layer (declared by the app, blinked by the compositor); then the
  # injector types 28 letters faster than a person and the field's session counts every one
  # (the scenario reads the counts whole: `(chars=28 actions=1 timed=29)`).
  "inputd: key channel to windowd open"
  "windowd: caret layer on"
  "apphost: input session ("
  # TASK-0068 / RFC-0095: then it presses Print — the shell opens the screenshot UI over the
  # frame screencapd froze (gpud's readback, windowd's freeze), drags a selection with the
  # button held (the DSL drag gesture) and presses the shutter: the crop becomes a PNG in the
  # Pictures folder's Screenshots, written by vfsd in one transaction.
  "screencapd: freeze ok (w="
  "windowd: capture freeze on"
  "screencapd: saved (kind=area"
  "windowd: capture freeze off"
  "SELFTEST: ui v7 screenshot ok"
  # TASK-0369 / RFC-0123: last it launches Images from its launcher tile — the app's picker lists
  # the home's pictures and shows each as a thumbnail: the file loaded by vfsd into a memory
  # object, decoded in the app's own compute-broker worker process, mapped and painted.
  "abilitymgr: launch (app=images"
  "images: pieces (n="
  # A second Images beside the first: a second process under the same kernel identity. Its
  # session with the compute broker stands beside the first's (its own worker process), and
  # its window — not the first's — takes the press that picks a picture from its picker.
  "pinched: worker start (slot=1 "
  "images: open (ms="
  # The first instance's picker is still open (a dialog of another process under the same
  # owner id): the second window keeps its input, and the first instance opens a picture in
  # its own session, which outlived the second's (the lane's end waits for that second open).
  "windowd: press app1 zone=body"
  # RFC-0133: then Stash from its launcher tile, tiled to the right half: the first row is
  # selected, Delete moves it to the trash as one batch (renamed into /Papierkorb by vfsd, its
  # origin record written) and the toast's Undo puts it back from that record — numbers only
  # (the lane's end waits for the restore).
  "abilitymgr: launch (app=stash"
  "apphost: dsl svc files.trash ok (done=1 failed=0)"
  "apphost: dsl svc files.restore ok (done=1 failed=0)"
)
# TASK-0333 6f-3 (RFC-0100 §5): the `lowmem` lane — the USB input chain, then REAL memory
# pressure in place of the modal, tiling, lifecycle, clipboard and capture phases. The injector
# launches settings and hides it: the window saves its `@persist` record, the grace freezes the
# app. The harness takes memory until the kernel's own level is `critical`; memd's chain runs
# from the kernel's frame — the squeeze, the swap-out (the RNG service seeds the swap key
# first), the kill (`reason=oom`), the journal written and read back — and the level is told
# onward; the harness gives the memory back once the kill was ordered and the level recovers.
# The injector launches settings again: the new process restores the record the hidden one
# saved. No drill runs here (the manifest forbids its line on this profile).
LOWMEM_INPUT_MARKERS=(
  "${USB_INPUT_CHAIN_MARKERS[@]}"
  "windowd: minimize id=app"
  "apphost: persist saved ("
  "execd: freeze (pid="
  "abilitymgr: suspend (inst="
  "memd: band (pid="
  "SELFTEST: mem pressure held (level=critical"
  "memd: pressure (level=critical"
  "execd: squeeze (pid="
  "abilitymgr: squeeze (inst="
  "memd: squeeze (pid="
  "SELFTEST: mem squeeze ok ("
  "rngd: swap key seeded"
  "memd: swap on (slots="
  "memd: swap out (pid="
  "SELFTEST: swap out ok ("
  "memd: kill (pid="
  "abilitymgr: kill (inst="
  "execd: kill (pid="
  "memd: swap drop (slots="
  "SELFTEST: mem pressure kill ok (band=suspended reason=oom)"
  "SELFTEST: memd journal ok (reason=oom"
  "memd: level told (level=critical source=oom gpud=1 windowd=1)"
  "gpud: mem pressure (level=critical source=oom)"
  "windowd: mem pressure (level=critical source=oom"
  "SELFTEST: mem pressure released (level=normal"
  "SELFTEST: app restore ok ("
)
# TASK-0348 (RFC-0114 §7): the `many-windows` lane — the USB input chain, then twelve windows
# opened from the launcher (each press a new instance) in place of the usb-visible phases. Every
# window's surface is made by gpud for its app and mapped by it; one frame draws all twelve from
# their own buffers. Before RFC-0114 the fifth window was refused. Then the compositor restarts
# over the twelve (TASK-0348 Phase 6, RFC-0112): init respawns and re-pins it, execd tells every
# app, gpud lets go of the old compositor's surfaces, the shell is kept, every app rejoins — and the
# twelve are drawn again (ordered: checked after the run, below).
MANY_WINDOWS_MARKERS=(
  "${USB_INPUT_CHAIN_MARKERS[@]}"
  "abilitymgr: launch (app=settings"
  "apphost: surface mapped ("
  "windowd: compose copies=0 ("
  "windowd: windows drawn (n=12)"
  # TASK-0351 P1: the twelfth window fills the work area and returns to its place before the
  # restarts. This lane composes on the CPU, where a glass body is blended and hides nothing, so
  # `windowd: windows occluded (n=` is the GPU path's line (virgl, the board), not this ladder's.
  "windowd: wm chord (zone=fill"
  "windowd: wm chord (zone=return"
  "windowd: restart requested (chord)"
  "init: service restarted name=windowd"
  "init: windowd re-pinned (clients=0x"
  "execd: compositor back (apps="
  "gpud: compositor restarted (owners="
  "abilitymgr: compositor up (thawed="
  "abilitymgr: launch kept (app=desktop-shell"
  "APPHOST: compositor back (reattached)"
  "apphost: surface re-created"
  # TASK-0348 P11–P14: a frozen app before the restart, the kept answer ends the wait ring,
  # five requested restarts, a field focused on the fifth compositor.
  "abilitymgr: suspend (inst="
  "abilitymgr: compositor up (thawed=1)"
  "windowd: wait ring ended (by=kept)"
  "windowd: caret layer on"
  # TASK-0348 P9 (RFC-0112 Phase 3): the screen survives — gpud keeps the objects, the new
  # compositor adopts them as ghosts, a rejoin takes its ghost over, execd names the apps alive.
  "gpud: surfaces adopted (n="
  "windowd: restarted (ghosts="
  "windowd: ghost taken over (slot="
  "execd: apps alive told (n="
  "windowd: ghosts swept (closed="
)
# TASK-0249 P3, TASK-0378 (RFC-0136, RFC-0137): the simulated radio's lanes. Presence here; the
# order, the apps that follow and the canaries are `scripts/check-wlan-sim.sh`'s, after the run.
WLAN_SIM_MARKERS=(
  "net: simulated radio up"
  "wlansimd: ready"
  "netstackd: radio desk (gen="
  "wlansimd: scan done (n="
  "wlansimd: join (sec="
  "wlansimd: joined (ms="
  "SELFTEST: wlan sim join ok"
  "net: default route if="
  "SELFTEST: wlan sim default ok"
  "SELFTEST: wlan sim scan ok"
  "wlansimd: selftest crash requested ("
  "SELFTEST: wlan sim restart ok"
  "wlansimd: sim ap silent"
  "wlansimd: look (stops="
  "wlansimd: look heard (after_ms="
  "SELFTEST: wlan sim back ok"
)

expected_sequence=(
  # ADR-0081 (TASK-0333 6c-2): the kernel adopted the bootfs the loader placed — every core
  # program a sealed object, init spawned from file 0 — before the banner, before any process.
  "KSELFTEST: bootfs ok ("
  "neuron vers."
  "KSELFTEST: vmo zero ok"
  "KSELFTEST: as map ok"
  # ADR-0102 (TASK-0330 P2): user memory copied by the kernel's own walk, its refusals.
  "KSELFTEST: user copy ok"
  "KSELFTEST: vm map ok"
  "KSELFTEST: vm unmap ok"
  "KSELFTEST: vm map reject ok"
  "KSELFTEST: vmo runs ok ("
  "KSELFTEST: vmo reach ok ("
  # TASK-0333 6b-2b (ADR-0078): a lazy object made for a device commits what it is told, in reach.
  "KSELFTEST: vmo lazy device ok ("
  # TASK-0348 (ADR-0092): a CPU write reaches a non-coherent device — the zeroes the kernel
  # commits are cleaned, `vmo_clean` cleans what was written, refusals keep their identity.
  "KSELFTEST: vmo clean ok ("
  "KSELFTEST: w^x enforced"
  # TASK-0347 (ADR-0091): no ambient authority over address spaces — 9/10 retired, spawn only
  # into the caller's own space, a caller-sized object is EINVAL/ENOMEM, never a kernel panic.
  "KSELFTEST: ambient authority reject ok ("
  # TASK-0333 6a (RFC-0100 §1, ADR-0073): an object dies with its last capability, a death
  # is an event — four kernel selftests, before the fence ones they run beside. TASK-0339
  # (RFC-0033 amendment, ADR-0075) runs first among them: a sender is told once when a full
  # queue has room, or when nobody can drain it — the compositor's never-park signal.
  "KSELFTEST: waitset writable ok"
  "KSELFTEST: ipc eof nonblocking ok"
  # TASK-0333 6b-1 (ADR-0077): an unmapped user pointer is EFAULT, never a kernel fault.
  "KSELFTEST: userptr unmapped ok"
  "KSELFTEST: ipc peer closed send ok"
  "KSELFTEST: task exit releases ok ("
  "KSELFTEST: child exit notify ok ("
  # TASK-0348 (RFC-0112, amendment 2026-11-02): a capability goes only into one's own child;
  # REPLACE_DEAD re-pins a dead endpoint's slot and never a live one; a reply capability moved
  # with a request the dead server never read is released at its death (the caller's EOF).
  "KSELFTEST: cap transfer rules ok ("
  "KSELFTEST: in-flight caps released ok"
  # TASK-0330 P4: an endpoint dies off the kernel lock; a bind through a capability that
  # outlived it leaves no id its slot's next tenant would receive.
  "KSELFTEST: stale endpoint binds refused ok ("
  # TASK-0333 6b-3 (RFC-0100 §1): an object whose last capability closed while mapped dies at
  # its last unmap — the lifetime rule's third caller.
  "KSELFTEST: vm unmap reclaim ok ("
  # ADR-0082 (TASK-0333 6d): the process orders — a non-child's resume/suspend/kill and an
  # unkillable child's kill are refused; a frozen child parks, its full queue refuses the sender
  # with Frozen, and a frozen killable child is killed into a zombie. (The kernel runs this
  # before the exec-image suite: KSELFTEST markers are order-checked.)
  "KSELFTEST: process ctl ok ("
  # ADR-0105 (TASK-0364 P2): a thread is not a principal — it reads its process's one table and
  # carries its name, what it creates and spawns is the process's; nothing is handed into a
  # thread, a thread of another process is nobody's to join, and a thread of a dying process
  # finds no capability and leaves none.
  "KSELFTEST: thread shares the process ok ("
  "KSELFTEST: test_reject_cap_transfer_into_a_thread ok"
  "KSELFTEST: test_reject_join_a_thread_of_another_process ok"
  "KSELFTEST: test_reject_a_thread_of_a_dying_process_reaches_its_table ok"
  # ADR-0085 (TASK-0333 6e-0): the memory pressure sink — a bind hears the level of the moment,
  # an injected warn the next frame, a second binder is refused, the holder's clear frees it.
  "KSELFTEST: mem pressure notify ok ("
  # RFC-0100 §4 (TASK-0333 6e-3): a lazy object its owner unlocked loses its pages when `warn` is
  # delivered and says so at the lock; a device-bound, an eager and a mapped object are refused.
  "KSELFTEST: vmo purge ok ("
  # TASK-0330 P4: `vmo_write`/`vmo_read` run without the kernel lock — a copy in flight is counted
  # at the object and refuses a seal, an unlock and a destroy; a sealed object refuses a write,
  # an unlocked one any copy.
  "KSELFTEST: vmo copy ok (reject=seal,unlock,destroy,sealed,unlocked)"
  # RFC-0100 §5 (TASK-0333 6f-0): the page compressor measured on this hart — a sample of the
  # image's pages round-trips; the ratio and the cost per page are in the marker.
  "KSELFTEST: mem compress ok ("
  # ADR-0087 (TASK-0333 6f-1): the squeeze — the parent's order alone, a parked child alone, its
  # private pages recorded and every one back byte-exact through the fault's fill.
  "KSELFTEST: task squeeze ok ("
  # ADR-0088 (TASK-0333 6f-2): the swap stage — sealed out under the boot's key, a touch parked
  # until the pager's answer, a forged answer refused (its waiter killed), the drop at death.
  "KSELFTEST: swap ok ("
  # ADR-0093 (TASK-0352 P5–P7): the tables grow, bounded by the pool — the heap by an arena, a
  # 512 MiB reservation costs its chunk table, the region/capability/endpoint tables past 64/256/384,
  # the timers, waitsets and fences past the 64 the whole system had.
  "KSELFTEST: kheap grows ok ("
  "KSELFTEST: lazy sparse ok ("
  "KSELFTEST: tables grow ok ("
  "KSELFTEST: vm window ok ("
  # TASK-0330 P6: a space a hart still runs on is not freed; the hart leaves for the kernel's
  # own space first (a task killed on one hart was reaped on another, under the first).
  "KSELFTEST: address space held by hart ok"
  # ADR-0080 (TASK-0333 6c-1b): a process runs from a sealed image — text and rodata shared,
  # data copied; the refusal matrix of the loader and the seal.
  "KSELFTEST: exec image shared ok ("
  "KSELFTEST: exec image reject ok ("
  # ADR-0109, RFC-0134 (TASK-0377): what a dead driver named to its device is parked until the
  # next one claimed it; a process that is not the steward names nothing.
  "KSELFTEST: device tenure ok ("
  # ADR-0118 (TASK-0111 P0): a process pays for the memory objects it creates — refused past its
  # limit with nothing changed, the charge back when the object ends.
  "KSELFTEST: mm limit ok ("
  "KSELFTEST: fence transfer ok"
  "KSELFTEST: resource sentinel ok"
  "KSELFTEST: cpuid tp ok"
  "KSELFTEST: cpuid fallback counterfactual ok"
  "KSELFTEST: sched affinity reject ok"
  "KSELFTEST: sched abi ok"
  "KSELFTEST: tlb shootdown skipped (smp=1)"
  "init: start"
  "init: start keystored"
  "init: up keystored"
  "init: start rngd"
  "init: up rngd"
  "init: start socd"
  "init: up socd"
  "init: start policyd"
  "init: up policyd"
  "init: start logd"
  "init: up logd"
  "init: start samgrd"
  "init: up samgrd"
  "init: start bundlemgrd"
  "init: up bundlemgrd"
  "init: start packagefsd"
  "init: up packagefsd"
  "init: start vfsd"
  "init: up vfsd"
  "init: start execd"
  "init: up execd"
  "init: start bootctld"
  "init: up bootctld"
  "init: ready"
  # TASK-0324 P5-b (ADR-0062): the boot-stage ladder, printed AT THE SIGNAL SITE.
  "stage: platform"
  "stage: display-ready"
  "stage: session-start"
  "stage: shell-visible"
  # TASK-0321 (ADR-0060): metricsd is the system-volume pilot — spawned in
  # the SECOND pass after the MMIO grants (block plane live), so its
  # start/up ladder rungs land after `init: ready`, not in the embedded loop.
  "init: start metricsd"
  "init: up metricsd"
  "init: start netstackd"
  "init: up netstackd"
  "init: start dsoftbusd"
  "init: start hidrawd"
  "init: start touchd"
  "init: start gpud"
  "init: up gpud"
  "init: start windowd"
  "init: up windowd"
  "init: start inputd"
  "inputd: ready"
  "init: up inputd"
  "init: start imed"
  "init: up imed"
  # Service readiness markers are emitted asynchronously by the spawned processes.
  # With the kernel `exec` loader path, init emits spawn markers first, then yields;
  # services report `*: ready` after `init: ready`.
  "keystored: ready"
  "rngd: ready"
  # TASK-0333 6e-2 / ADR-0086: the one memory authority is up, heard the kernel's first pressure
  # frame at its bind, and tells the harness the sink is its own.
  "memd: ready"
  "memd: pressure (level="
  "SELFTEST: memd bound ok ("
  # TASK-0333 6f-3: the harness's timing gates are behind it — host input is welcome.
  "SELFTEST: input window open"
  "socd: ready ("
  "SELFTEST: soc glue not needed ok"
  "policyd: ready"
  "abi-profile: ready (server=policyd|abi-filterd)"
  "samgrd: ready"
  "bundlemgrd: ready"
  "statefsd: journal v2 mounted (2PC)"
  # TASK-0027: the mem-backed mount is always meta-less, so every boot
  # announces the default (off) exactly once; the on-marker is coupled to
  # the roundtrip selftest by the TASK-0027 fake-green guard below.
  "statefsd: encryption off"
  "statefsd: ready"
  "statefsd: write hardening on (auth-envelope)"
  "updated: ready (bootctl client)"
  "packagefsd: ready"
  "packagefsd: mounted (system volume slot="
  "vfsd: ready"
  "vfsd: namespace ready"
  "execd: ready"
  "${INPUT_STARTUP_MARKERS[@]}"
  "timed: ready"
  # RFC-0131 (TASK-0299 P1): timed holds no hardware — time-syncd reads the RTC and offers it.
  "time-syncd: ready"
  "timesync: rtc read (source=mmio)"
  "timed: walltime anchored"
  "imed: ready"
  "netstackd: ready"
  # TASK-0052 P3 (RFC-0092 Layer B): the inbound gateway is up once its socket contract v2
  # session is open (RFC-0105 §2) — its OPEN is the stack's first: `netstackd: facade up`.
  "netstackd: facade up"
  "ingressd: ready"
  # ADR-0112 (TASK-0194 P2): fetchd waits on its request endpoint; it opens the stack's session
  # and reads the trust set at its first accepted request (the dhcp lane's TLS proofs).
  "fetchd: ready"
  # RFC-0105 §1 (TASK-0375): the NIC's driver process owns the device and attaches its ring.
  "virtionetd: ready"
  "net: virtio-net up"
  "SELFTEST: net iface ok"
  "net: smoltcp iface up"
  "blk: virtio-blk up"
  "logd: ready"
  "metricsd: ready"
  "metricsd: mm snapshot ok ("
  "bootctld: ready"
  "bootctld: target=normal next=none"
  "bundlemgrd: slot a active"
  "SELFTEST: ipc routing keystored ok"
  "SELFTEST: keystored v1 ok"
  "SELFTEST: qos ok"
  "SELFTEST: timed coalesce ok"
  "SELFTEST: wait deadline ok"
  "SELFTEST: imed reject foreign ok"
  "SELFTEST: ime v2 osk ok"
  "SELFTEST: ime v2 cjk jp ok"
  "SELFTEST: ime v2 candidates ok"
  # TASK-0067B: the keyboard's clipboard card = one OP_INSERT on imed's osk endpoint.
  "SELFTEST: ime insert ok"
  # TASK-0067 (RFC-0094): clipboardd stores the harness's items (the history's prefill)
  # and refuses READ/LIST to a sender windowd never named.
  "SELFTEST: clipboard gate ok"
  "SELFTEST: ime ranking ok"
  "SELFTEST: ime ranking persist ok"
  # execd's recv-wake probe runs at execd's start, long before the exec-elf chain below.
  "SELFTEST: exec child blocking recv wake ok"
  # ADR-0082 (TASK-0333 6d-1): the probe child is frozen while parked in its receive — a call
  # to it is refused with Frozen, a ping that fits its queue waits, no reply comes; the thaw
  # (the kernel's proof line: no hart ran the frozen task) delivers the ping, the reply comes;
  # then the child is killed on order — its endpoint EOFs and the reap reads `Killed` without
  # a crash report (`SELFTEST: task kill ok`, in the exec-elf chain).
  "KSELFTEST: task freeze ok ("
  "SELFTEST: exec child freeze thaw ok"
  # ADR-0087 (TASK-0333 6f-1): while frozen the probe child is squeezed by its parent; after the
  # thaw it finds every byte of the pattern it wrote.
  "SELFTEST: exec child squeeze ok ("
  "SELFTEST: exec child eof on exit ok"
  "SELFTEST: settings watch ok"
  "SELFTEST: i18n switch ok"
  "SELFTEST: walltime rtc ok"
  "SELFTEST: time set denied ok"
  # RFC-0078 amendment 2026-12-17 (TASK-0139): settingsd refuses the interface's switch to a
  # sender without `net.configure` (it asked policyd about the kernel's sender id).
  "SELFTEST: net config denied ok"
  "SELFTEST: clock tz ok"
  "rngd: mmio window mapped ok"
  "SELFTEST: rng entropy ok"
  "SELFTEST: rng entropy oversized ok"
  "SELFTEST: device key pubkey ok"
  "SELFTEST: device key private export rejected ok"
  "SELFTEST: statefs put ok"
  "SELFTEST: statefs unauthorized access rejected"
  "SELFTEST: statefs persist ok"
  # RFC-0072 amendment / TASK-0043 P1: statefsd refuses the put over the hard
  # byte quota (EDQUOTA) before the journal append; a delete frees room.
  "statefs: quota warn subject=0x52c6c4a34ffb3f69"
  "statefs: quota deny subject=0x52c6c4a34ffb3f69"
  "SELFTEST: quota deny ok"
  "SELFTEST: statefs auth put ok"
  "SELFTEST: statefs tamper deny ok"
  "SELFTEST: statefs rollback deny ok"
  # TASK-0026 journal v2: 2PC crash-atomicity + bounded compaction (the
  # compaction-done line is reopen-verified by statefsd before it is emitted).
  # The cold-boot verdict is boot-dependent (seeded on a fresh image, persist
  # ok only on a preserved-image second boot) and is gated by the TASK-0026
  # fake-green guard below, not by this sequence.
  "SELFTEST: statefs v2 crash-atomic ok"
  "statefsd: compaction done (gen="
  "SELFTEST: statefs v2 compact ok"
  # TASK-0027: enablement + plaintext roundtrip through an enrolled prefix
  # (put/get equality before AND after Sync+Reopen — the AEAD-verified
  # replay path in-VM).
  "SELFTEST: statefs enc roundtrip ok"
  "SELFTEST: device key persist ok"
  "SELFTEST: ipc routing samgrd ok"
  "SELFTEST: samgrd v1 register ok"
  "SELFTEST: samgrd v1 lookup ok"
  "SELFTEST: samgrd v1 unknown ok"
  "SELFTEST: samgrd v1 malformed ok"
  "SELFTEST: ipc routing policyd ok"
  "SELFTEST: ipc routing bundlemgrd ok"
  "SELFTEST: ipc routing updated ok"
  "SELFTEST: bundlemgrd v1 list ok"
  "SELFTEST: bundlemgrd volume ok"
  "SELFTEST: bundlemgrd v1 malformed ok"
  # RFC-0111 §6 (ADR-0084): the one permission authority — bundlemgrd published the installed
  # apps' manifest grants to policyd before answering; the harness reads the calculator's set
  # back, and a publish from the harness (no `app.grants.publish`) is refused.
  "SELFTEST: app grants ok (app="
  "SELFTEST: app grants put deny ok"
  # TASK-0315: blkd owns the ONE GPT disk and serves partition-scoped
  # block IO; clients attach over IPC and the deny-by-default partition
  # gate is proven every boot. TASK-0246 P4a: the driver's completion
  # bound runs on the watchdog pair its owner hands in. P4b: the owner runs
  # the backend of the disk the loader recorded (the record read back). P4c:
  # socd answered the owner's bring-up of that node before the disk opened.
  "${BLK_BACKEND_MARKERS[@]}"
  # Eight served volumes since the pager's `swap` joined the layout (TASK-0333 6f-2, ADR-0088).
  "blkd: gpt ok (parts=8)"
  "blkd: irq endpoint bound"
  # RFC-0107 Phase 2: the owner kept the kernel console ring in this boot's trace slot.
  "blkd: trace os ok (slot="
  "statefsd: virtio upgrade ok"
  "SELFTEST: blk cross-partition deny ok"
  # TASK-0321 (RFC-0089 §12, ADR-0060): the verified system volume —
  # bundlemgrd verifies the NXSV paired with the measured boot slot, init
  # spawns the pilot (metricsd) from it, and the selftest's ungranted READ
  # of system-a is denied by the op-aware gate.
  "bundlemgrd: system volume verified (slot="
  "init: spawn from volume svc=metricsd"
  "SELFTEST: blk system volume deny ok"
  # TASK-0198 Phase 1: device publisher trust anchor — a validly self-signed
  # archive whose publisher is not in policies/update-trust.toml must be
  # rejected BEFORE the happy-path stage (the pre-fix hole accepted any key
  # read from the archive itself).
  # TASK-0140: the Settings Updates page's READ surface — updated's
  # status/feed/check answer coherently against the boot authority
  # (state-neutral, probed before the deny lanes and the OTA cycle).
  "SELFTEST: updates surface ok"
  "updated: stage rejected (untrusted publisher)"
  "SELFTEST: updates trust reject ok"
  # TASK-0034 (RFC-0090) delta lane: the wrong-base stream rejects
  # `delta-base` BEFORE any write, then the real delta reconstructs from
  # the ACTIVE slot through the unchanged readback/NXBD-last tail.
  "updated: stage rejected (delta-base)"
  "SELFTEST: ota delta base deny ok"
  "updated: component boot-image-delta verified (build=fixt-dl"
  "SELFTEST: ota delta stage ok"
  # TASK-0007 OTA proof: stage → switch → health gate → rollback (userspace-only, non-persistent)
  "SELFTEST: ota stage ok"
  "bundlemgrd: slot b active"
  # TASK-0051: authority-side proof that the switch persisted before the ack
  "bootctld: switch scheduled (to=b)"
  "SELFTEST: ota switch ok"
  # TASK-0036-A health-commit v2: the deadline arms with the switch and the
  # commit fires only on the COMPLETE declared quorum (RFC-0089 §13).
  "bootctld: commit deadline armed"
  "SELFTEST: ota health ok"
  "bootctld: health quorum ok (2/2)"
  "SELFTEST: bootctl quorum ok"
  # TASK-0036-B: runtime BSB projection — the switch commit projects
  # next=b to the bsb partition and the selftest reads the synced tail.
  "bootctld: bsb sync (seq="
  "SELFTEST: bootctl bsb ok"
  "SELFTEST: ota rollback ok"
  "SELFTEST: bootctl persist ok"
  # TASK-0289 B1: the loader's measured record surfaced via bootctld and
  # cross-checked against the authority's active slot (qemu-soft-root).
  "SELFTEST: measured boot log ok"
  "SELFTEST: policy allow ok"
  "SELFTEST: policy deny ok"
  "abi-filter: deny (subject=selftest-client syscall=statefs.put)"
  "SELFTEST: abi filter deny ok"
  "SELFTEST: abi filter allow ok"
  "abi-filter: deny (subject=selftest-client syscall=net.bind)"
  "SELFTEST: abi netbind deny ok"
  # RFC-0091 / TASK-0028 P3: the real seam. statefsd's put asks policyd
  # (OP_ABI_EVAL); the mode switch is authenticated + epoch-guarded; a
  # refusal in Learn mode lands as an abi.learn record at logd.
  "SELFTEST: abi stale epoch reject ok"
  "policyd: abi mode subject=52c6c4a34ffb3f69 mode=learn epoch="
  "SELFTEST: abi enforce allow ok"
  "statefsd: abi deny path=/state/app/selftest/secrets/probe subject=0x52c6c4a34ffb3f69"
  "SELFTEST: abi enforce deny ok"
  "SELFTEST: abi learn collected ok"
  "policyd: abi mode subject=52c6c4a34ffb3f69 mode=enforce epoch="
  "SELFTEST: abi mode switch auth ok"
  # TASK-0043 P2: netstackd's connect/listen/bind seam is armed over the
  # init-wired policyd route (RFC-0091 §7) — the boot witness for egress.
  # TASK-0324 P4f-4: the route is pinned from the topology declaration; the
  # witness names the route, not slot numbers (those live in the declaration).
  "init: netstackd route->policyd ok"
  "net-egress: enforced (netstackd policy seam on)"
  # TASK-0043 P3: egress policy proven through the facade — a connect outside
  # the subject's net.connect CIDR / on a refused port is refused by policyd
  # (never dialled), an allowed one admitted, a refusal learned in Learn mode.
  "!cap-deny: enforcer=netstackd class=net.connect dst=192.168.1.1:80 subject=0x52c6c4a34ffb3f69"
  "!cap-deny: enforcer=netstackd class=net.connect dst=10.0.2.2:8080 subject=0x52c6c4a34ffb3f69"
  "SELFTEST: egress deny ok"
  "SELFTEST: egress allow ok"
  "SELFTEST: egress learn collected ok"
  # RFC-0136: the stack names the radio's driver to a holder of net.survey alone.
  "SELFTEST: radio deny ok"
  # TASK-0052 P1 (RFC-0092 Layer A): a non-gateway bind to the NIC-facing
  # address is refused at the seam — inbound is default-deny.
  "!cap-deny: enforcer=netstackd class=net.bind port=40000 addr=any subject=0x52c6c4a34ffb3f69"
  "SELFTEST: ingress deny ok"
  # TASK-0375 P3: a loopback listen through socket contract v2 — the proof left the stack
  # and is the selftest's own (RFC-0105 §2).
  "SELFTEST: net tcp listen ok"
  # TASK-0052 P3 (RFC-0092 Layer B): declared exposures fronted by ingressd
  # over the real facade — port open after the NIC-facing bind, bytes cross
  # the gateway, refusals labelled at the gateway before the selftest sees
  # the close.
  "ingressd: port open (port=8080, proto=tcp)"
  "SELFTEST: ingress allow ok"
  "ingressd: deny (reason=policy)"
  "SELFTEST: ingress intent deny ok"
  "ingressd: port open (port=8081, proto=tcp)"
  "ingressd: deny (reason=cidr)"
  "SELFTEST: ingress cidr deny ok"
  "ingressd: port open (port=8082, proto=tcp)"
  "ingressd: deny (reason=rate)"
  "SELFTEST: ingress rate ok"
  "SELFTEST: mmio policy deny ok"
  "SELFTEST: policyd requester spoof denied ok"
  "SELFTEST: policy malformed ok"
  "SELFTEST: init supervision sweep ok"
  "SELFTEST: supervision restart ok"
  "init: crash-loop blocked svc=fault-probe reason="
  "SELFTEST: crash-loop cap ok"
  "pinched: selftest crash requested"
  # ADR-0082 (TASK-0333 6d-0): a process is its address space — the compute broker's crash takes
  # its worker threads with it, and the reap frees the space (it stayed held before: orphaned
  # threads kept `mappers=3` through every respawn).
  "KSELFTEST: process exit takes threads ok ("
  "init: service exit name=pinched reason=error"
  "init: supervision persist restarts=0x"
  "init: service restarted name=pinched"
  "SELFTEST: service restart ok"
  "SELFTEST: crash-loop count ok"
  "SELFTEST: ipc routing execd ok"
  "child: hello-elf"
  "execd: elf load ok"
  "SELFTEST: e2e exec-elf ok"
  "child: exit0 start"
  "execd: child exited"
  "SELFTEST: child exit ok"
  "execd: exit pid="
  "child: fault start"
  "SELFTEST: exit reason ok"
  "child: cache start"
  "SELFTEST: cache maintenance refused ok"
  # TASK-0364 P4 (RFC-0124 §4, ADR-0105): a thread ends its process — by the store below its
  # stack (the guard page the kernel put there) and by `exit`.
  "child: thread stack bottom"
  "SELFTEST: thread stack guard ok"
  "SELFTEST: thread exit ends process ok"
  "SELFTEST: task kill ok"
  "child: minidump start"
  "execd: crash report pid="
  "execd: minidump written"
  "SELFTEST: crash report ok"
  "SELFTEST: minidump ok"
  # TASK-0051B: canonical at-rest artifact (.nxcd) + retention pass
  "crash: retention gc on (budget=256KiB)"
  "crash: dump written"
  "SELFTEST: crash artifact ok"
  "SELFTEST: crash redaction ok"
  # TASK-0053: .nxra break-glass chain (require -> accept -> replay deny)
  "SELFTEST: nxra require ok"
  "bootctld: nxra accept (key=197f6b23 action=slot-switch)"
  "SELFTEST: nxra accept ok"
  "bootctld: nxra reject (reason=replay)"
  "SELFTEST: nxra replay deny ok"
  "SELFTEST: minidump forged metadata rejected"
  "SELFTEST: minidump no-artifact metadata rejected"
  "SELFTEST: minidump mismatched build_id rejected"
  "SELFTEST: exec denied ok"
  "SELFTEST: execd malformed ok"
  # TASK-0333 6a: ten VMO-holding children in a row; the kernel's record before and after
  # (`SELFTEST: mm loop (`); the verdict `SELFTEST: rss loop ok (` joins once 6a's reclaim lands.
  "child: vmo holder start"
  "SELFTEST: rss loop ok ("
  # TASK-0330 P10: two hundred processes of three tasks die in waves — half by their leader's
  # exit, half killed — and the kernel's record holds no address space and no task more.
  "SELFTEST: exit storm ok (procs=200 threads=600 spaces_left=0 zombies_left=0)"
  # TASK-0111 P0 (ADR-0118): a process with an app's memory limit is refused past it by name, and
  # its heap serves on.
  "SELFTEST: heap limit refuse ok ("
  "logd: reject invalid_args"
  "logd: reject over_limit"
  "logd: reject rate_limited"
  "SELFTEST: logd hardening rejects ok"
  "metricsd: reject invalid_args"
  "metricsd: reject over_limit"
  "metricsd: reject rate_limited"
  "SELFTEST: metrics security rejects ok"
  "SELFTEST: metrics counters ok"
  "SELFTEST: metrics gauges ok"
  "SELFTEST: metrics histograms ok"
  "SELFTEST: tracing spans ok"
  "SELFTEST: metrics retention ok"
  "SELFTEST: log query ok"
  "SELFTEST: nexus-log sink-logd ok"
  "SELFTEST: core services log ok"
  "SELFTEST: evidence query ok"
  "SELFTEST: evidence budget ok"
  "SELFTEST: ipc payload roundtrip ok"
  "SELFTEST: nexus-ipc kernel loopback ok"
  "SELFTEST: ipc sender pid ok"
  "SELFTEST: ipc sender service_id ok"
  # ADR-0105 (TASK-0364 P2): a thread sends on its process's capability; the receiver sees
  # the process.
  "SELFTEST: thread caps shared ok"
  "SELFTEST: ipc call ok"
  "SELFTEST: irq bind deny ok"
  "SELFTEST: ipc reply_recv ok"
  "SELFTEST: ipc oversize rejected ok"
  "SELFTEST: ipc bench (rt="
  "SELFTEST: ipc call bench (rt="
  "KSELFTEST: ipc call budget ok (rt="
  "KSELFTEST: ipc stats ("
  "KSELFTEST: mm frames ("
  # TASK-0333 6e-0 (ADR-0085): the pool's watermarks in order and below the total, the level now.
  "KSELFTEST: mem watermarks ok ("
  # TASK-0333 6a: the objects freed at reaps and last capability closes (RFC-0100 §1).
  "KSELFTEST: vm reclaim ("
  "KSELFTEST: ipc payload hist ("
  "SELFTEST: vm map roundtrip ok"
  # TASK-0333 6b-1 (ADR-0077): memory committed on first touch, proven from user mode.
  "SELFTEST: vm commit on touch ok ("
  "SELFTEST: heap 32m ok ("
  # RFC-0105 §3 rule 2 (TASK-0375): `device.mmio.net` is virtionetd's alone — the harness has
  # no device to prove the contiguous contract on and says so. It names no memory to a device
  # either (RFC-0134: only the driver that reset and claimed it does); the DMA contract is
  # proven by the drivers' own ready lines.
  "SELFTEST: cap query vmo skipped (no device granted)"
  "SELFTEST: ipc routing ok"
  "SELFTEST: ipc routing packagefsd ok"
  "SELFTEST: vfs stat ok"
  "SELFTEST: vfs read ok"
  "SELFTEST: capfd read ok"
  "vfsd: capfd grant ok"
  "SELFTEST: vfs real data ok"
  "SELFTEST: vfs readdir ok"
  "SELFTEST: vfs readdir deny ok"
  "SELFTEST: vfs ebadf ok"
  "vfsd: access denied"
  "SELFTEST: sandbox deny ok"
  "windowd: ready (w=${QEMU_GPU_XRES:-1280}, h=${QEMU_GPU_YRES:-800}, hz=120)"
  "windowd: systemui loaded (profile=desktop)"
  "windowd: present ok (seq=1 dmg=1)"
  "launcher: first frame ok"
  # RFC-0108 (TASK-0334): the greeter's first frame judged against the launch budget — the
  # prefix is the rung; under TCG the verdict is `FAIL` and allow-listed by name.
  "apphost: ux launch "
  "SELFTEST: ui launcher present ok"
  "SELFTEST: ui resize ok"
)

# Profile-aware truncation: remove display markers that require GTK/QMP.
# headless and display-gpu profiles skip visual output.
case "${PROFILE:-full}" in
  # `smp8` (TASK-0330 P2): the same ladder on eight harts with the kernel's lock rank check.
  smp|smp8)
    expected_sequence=(
      "neuron vers."
      "KSELFTEST: resource sentinel ok"
      "KSELFTEST: cpuid tp ok"
      "KSELFTEST: cpuid fallback counterfactual ok"
      "KSELFTEST: sched affinity reject ok"
      "KSELFTEST: sched abi ok"
      "cpu1 online"
      "init: start"
      "init: ready"
    )
    ;;
  ota-flip)
    # TASK-0179 CROWN LANE: two boots in ONE uart. The guest runs the
    # reduced `ota-flip` phase scope, so the headless service ladder does
    # not apply — this list is the FLIP itself, end to end:
    #   boot 1  stage the real container -> switch -> reset
    #   loader  picks the new slot from the projected BSB (DIFFERENT build)
    #   boot 2  running the new slot -> quorum -> commit -> floor raised
    # The `slot=a` loader rungs are prepended globally (boot 1); the
    # `slot=b` rungs below are the proof that the flip happened BEFORE any
    # OS code ran.
    expected_sequence=(
      "neuron vers."
      "init: start"
      "init: ready"
      "updated: stage begin (source=/updates/os-B.nxs)"
      # TASK-0321 P4: a boot-image update carries its PAIRED volume — every
      # window unchanged, so the device reuses all of them from system-a.
      "updated: component system-volume verified (build=otaB"
      "updated: bundle reused (name=metricsd@1.0.0"
      "updated: component boot-image verified (build=otaB"
      "updated: stage done (slot=b build=otaB"
      "bootctld: switch scheduled (to=b)"
      "bootctld: bsb sync (seq="
      "SELFTEST: ota flip staged ok"
      "nxboot: tries 2->1 (slot=b trial)"
      "nxboot: verify ok (slot=b build=otaB"
      "nxboot: bootfs ("
      "nxboot: jump slot=b"
      "bundlemgrd: system volume verified (slot=b build=otaB"
      "init: spawn from volume svc=metricsd bundle=metricsd@1.0.0"
      "bootctld: health quorum ok (2/2)"
      "bootctld: commit ok (slot=b)"
      "bootctld: rollback-min raised ("
      "SELFTEST: ota flip ok"
    )
    # This lane runs the reduced bringup+end scope, so the shared OTA-phase
    # guards below (quorum/tamper/downgrade) describe a cycle it never
    # runs — they belong to the headless lane that owns that cycle.
    OTA_PHASE_GUARDS=0
    ;;
  ota-bundle)
    # TASK-0321 P3 BUNDLE-SET LANE (RFC-0089 §12, ADR-0060): the ota-flip
    # shape, but the set carries the SYSTEM VOLUME with the boot image:
    #   boot 1  stage bundle-set.nxs = boot-image(otaB) + system-volume +
    #           metricsd@1.0.1 into the inactive slot PAIR (index +
    #           bundle windows readback-verified, NXSV LAST) -> switch -> reset
    #   loader  picks slot b (different build id)
    #   boot 2  bundlemgrd verifies system-b PAIRED with the measured image,
    #           init spawns metricsd@1.0.1 FROM that volume, quorum commits.
    # The factory volume ships metricsd@1.0.0, so the version in the spawn
    # line is the proof the volume travelled with the flip.
    # Marker order = uart order: the volume/bundle lines print as each
    # component finishes; the boot-image line is the SET summary after the
    # whole verify (stage_os), so it follows them.
    expected_sequence=(
      "neuron vers."
      "init: start"
      "bundlemgrd: system volume verified (slot=a"
      "init: spawn from volume svc=metricsd bundle=metricsd@1.0.0"
      "init: ready"
      "updated: stage begin (source=/updates/bundle-set.nxs)"
      "updated: component system-volume verified (build=otaB"
      "updated: component bundle verified (name=metricsd@1.0.1)"
      "updated: bundle reused (name="
      "updated: component boot-image verified (build=otaB"
      "updated: stage done (slot=b build=otaB"
      "bootctld: switch scheduled (to=b)"
      "SELFTEST: ota bundle-set staged ok"
      "nxboot: verify ok (slot=b build=otaB"
      "nxboot: bootfs ("
      "nxboot: jump slot=b"
      "bundlemgrd: system volume verified (slot=b build=otaB"
      "init: spawn from volume svc=metricsd bundle=metricsd@1.0.1"
      "bootctld: health quorum ok (2/2)"
      "bootctld: commit ok (slot=b)"
      "SELFTEST: ota bundle-set ok"
    )
    OTA_PHASE_GUARDS=0
    # TASK-0321 P4: the set ships ONE changed bundle; every other volume
    # service must be REUSED from the active volume (count gate below).
    OTA_BUNDLE_REUSE_MIN=$(( $(sed -e 's/#.*//' -e '/^\s*$/d' "$ROOT/scripts/system-volume-services.txt" | wc -l) - 1 ))
    ;;
  ota-bundle-delta)
    # TASK-0035 P3 (RFC-0089 §12.4 kind 4): the ota-bundle shape, but the
    # changed bundle ships as an RFC-0090 `.nxdelta` against the ACTIVE
    # volume's window (`delta-base` bound); the engine reconstructs it
    # through the assembler's verified window path, every other bundle is
    # reused, boot 2 serves the reconstructed metricsd@1.0.1 from system-b.
    expected_sequence=(
      "neuron vers."
      "init: start"
      "init: ready"
      "updated: stage begin (source=/updates/bundle-delta.nxs)"
      "updated: component system-volume verified (build=otaB"
      "updated: component bundle verified (name=metricsd@1.0.1)"
      "updated: component bundle-delta reconstructed (name=metricsd@1.0.1)"
      "updated: bundle reused (name="
      "updated: component boot-image verified (build=otaB"
      "updated: stage done (slot=b build=otaB"
      "bootctld: switch scheduled (to=b)"
      "SELFTEST: ota bundle delta staged ok"
      "nxboot: verify ok (slot=b build=otaB"
      "nxboot: bootfs ("
      "bundlemgrd: system volume verified (slot=b build=otaB"
      "init: spawn from volume svc=metricsd bundle=metricsd@1.0.1"
      "bootctld: commit ok (slot=b)"
      "SELFTEST: ota bundle delta ok"
    )
    OTA_PHASE_GUARDS=0
    ;;
  ota-bundle-resume)
    # TASK-0035 P1 (RFC-0089 §12.2 NXSJ): the stage journal. Boot 1 stages
    # the bundle set; the launcher power-cuts the machine at the first
    # `updated: bundle reused` (journal entry durable before the marker).
    # Boot 2 stages the same set: the engine reads the journal, readback-
    # verifies every journalled window and only rewrites the rest.
    expected_sequence=(
      "neuron vers."
      "init: start"
      "init: ready"
      "updated: stage begin (source=/updates/bundle-set.nxs)"
      "updated: component bundle verified (name=metricsd@1.0.1)"
      "updated: bundle reused (name="
      "updated: restage resume (bundles="
      "updated: stage done (slot=b build=otaB"
      "SELFTEST: ota stage resume ok"
    )
    OTA_PHASE_GUARDS=0
    ;;
  ota-fallback)
    # TASK-0289-B: the loader's tries-exhaustion backstop — FOUR boots in
    # ONE uart, and the point is that boots 2/3 are DEAD userspace:
    #   boot 1  stage real os-B -> switch -> reset (same arming as flip)
    #   boots 2/3  trial slot b; init parks (fault fixture) — the QMP
    #              watcher power-cycles; the loader decrements 2->1, 1->0
    #   boot 4  loader reads tries=0 -> exhaustion flip back to slot a;
    #           bootctld OBSERVES the rollback at attach; verdict marker.
    expected_sequence=(
      "neuron vers."
      "init: start"
      "init: ready"
      "updated: stage done (slot=b build=otaB"
      "bootctld: switch scheduled (to=b)"
      "bootctld: bsb sync (seq="
      "SELFTEST: ota fallback staged ok"
      "nxboot: tries 2->1 (slot=b trial)"
      "init: health withheld (fault fixture)"
      "nxboot: tries 1->0 (slot=b trial)"
      "nxboot: fallback (slot=b exhausted) -> slot=a"
      "nxboot: verify ok (slot=a build=dev-"
      "nxboot: bootfs ("
      "nxboot: jump slot=a"
      "bootctld: rollback observed (trial exhausted)"
      "SELFTEST: ota fallback ok"
    )
    OTA_PHASE_GUARDS=0
    ;;
  kfault)
    # TASK-0330 P7: a kernel that faults says where, and the words survive the reset.
    #   boot 1  the fixture (kernel feature `selftest_kernel_fault`, armed on a trace's first
    #           boot only) raises a real kernel page fault in a user task's timer interrupt:
    #           the fault line names the hart BEFORE the panic text, which ends whole;
    #   reset   the QMP watcher power-cycles at `PANIC: end` (RAM is kept, as on a warm reset);
    #   boot 2  the loader finds the dead boot's console ring in RAM and keeps what the block
    #           owner never wrote; the fixture stays idle, so the kernel runs on.
    # The order is each line's FIRST occurrence: boot 1 reaches `init: ready` (the services
    # print on both harts) before the fault comes, eight seconds after the arm.
    expected_sequence=(
      "KSELFTEST: kernel fault fixture armed (seq=1"
      "neuron vers."
      "init: start"
      "init: ready"
      "KPGF hart=0x"
      "PANIC hart=0x"
      "PANIC: end"
      "nxboot: rescue ok (seq=1"
      "KSELFTEST: kernel fault fixture idle (seq=2)"
    )
    OTA_PHASE_GUARDS=0
    ;;
  # `visible` (TASK-0324 P0) proves the display from the HOST side (pixel proof +
  # gpud build provenance) on top of this ladder; the `full` display ladder
  # (input-startup incl. touchd) has had no lane since 2026-07 and its touchd
  # marker is a scheduler-determinism defect tracked in TASK-0324 P5.
  headless|statefs-damage|smp1|sdhci|usb|reset|display-gpu|dhcp|dhcp-strict|net-kill|quic-required|os2vm|supply-chain|ota-tamper|ota-downgrade|visible|visible-fhd|visible-2d|usb-visible|lowmem|many-windows|many-apps|wlan-sim|wlan-sim-again)
    # Use a reduced expected sequence for headless — omits display-gated
    # metrics, VFS, sandbox, and windowd markers. (The exec child-lifecycle/
    # minidump chain is NOT display-gated: it is appended for headless/smp1
    # below — TASK-0049 reanimation.)
    # `smp1` (deterministic 1 hart + icount) shares this ladder: it is the
    # headless service chain on one hart, so the `tlb shootdown skipped
    # (smp=1)` line below is its explicit "no secondary hart" proof.
    expected_sequence=(
      "KSELFTEST: bootfs ok ("
      "neuron vers."
      "KSELFTEST: vmo zero ok"
      "KSELFTEST: as map ok"
      "KSELFTEST: user copy ok"
      "KSELFTEST: vm map ok"
      "KSELFTEST: vm unmap ok"
      "KSELFTEST: vm map reject ok"
      "KSELFTEST: vmo runs ok ("
      "KSELFTEST: vmo reach ok ("
      "KSELFTEST: vmo lazy device ok ("
      "KSELFTEST: vmo clean ok ("
      "KSELFTEST: w^x enforced"
      "KSELFTEST: ambient authority reject ok ("
      "KSELFTEST: waitset writable ok"
      "KSELFTEST: ipc eof nonblocking ok"
      "KSELFTEST: userptr unmapped ok"
      "KSELFTEST: ipc peer closed send ok"
      "KSELFTEST: task exit releases ok ("
      "KSELFTEST: child exit notify ok ("
      "KSELFTEST: cap transfer rules ok ("
      "KSELFTEST: in-flight caps released ok"
      "KSELFTEST: stale endpoint binds refused ok ("
      "KSELFTEST: vm unmap reclaim ok ("
      "KSELFTEST: process ctl ok ("
      "KSELFTEST: thread shares the process ok ("
      "KSELFTEST: test_reject_cap_transfer_into_a_thread ok"
      "KSELFTEST: test_reject_join_a_thread_of_another_process ok"
      "KSELFTEST: test_reject_a_thread_of_a_dying_process_reaches_its_table ok"
      "KSELFTEST: mem pressure notify ok ("
      "KSELFTEST: vmo purge ok ("
      "KSELFTEST: vmo copy ok (reject=seal,unlock,destroy,sealed,unlocked)"
      "KSELFTEST: mem compress ok ("
      "KSELFTEST: task squeeze ok ("
      "KSELFTEST: swap ok ("
      "KSELFTEST: kheap grows ok ("
      "KSELFTEST: lazy sparse ok ("
      "KSELFTEST: tables grow ok ("
      "KSELFTEST: vm window ok ("
      "KSELFTEST: address space held by hart ok"
      "KSELFTEST: exec image shared ok ("
      "KSELFTEST: exec image reject ok ("
      "KSELFTEST: device tenure ok ("
      "KSELFTEST: mm limit ok ("
      "KSELFTEST: fence transfer ok"
      "KSELFTEST: resource sentinel ok"
      "KSELFTEST: cpuid tp ok"
      "KSELFTEST: cpuid fallback counterfactual ok"
      "KSELFTEST: sched affinity reject ok"
      "KSELFTEST: sched abi ok"
      "KSELFTEST: tlb shootdown skipped (smp=1)"
      "init: start"
      "init: start keystored"
      "init: up keystored"
      "init: start rngd"
      "init: up rngd"
      "init: start socd"
      "init: up socd"
      "init: start policyd"
      "init: up policyd"
      "init: start logd"
      "init: up logd"
      "init: start samgrd"
      "init: up samgrd"
      "init: start bundlemgrd"
      "init: up bundlemgrd"
      "init: start packagefsd"
      "init: up packagefsd"
      "init: start vfsd"
      "init: up vfsd"
      "init: start execd"
      "init: up execd"
      "init: ready"
      # TASK-0324 P5-b (ADR-0062): the boot-stage ladder, printed AT THE SIGNAL SITE.
      "stage: platform"
      "stage: display-ready"
      "stage: session-start"
      "stage: shell-visible"
      # TASK-0321 (ADR-0060): metricsd is the system-volume pilot — spawned in
      # the SECOND pass after the MMIO grants (block plane live), so its
      # start/up ladder rungs land after `init: ready`, not in the embedded loop.
      "init: start metricsd"
      "init: up metricsd"
      "init: start netstackd"
      "init: up netstackd"
      "init: start dsoftbusd"
      "init: start hidrawd"
      "init: start touchd"
      "init: start gpud"
      "init: up gpud"
      "init: start windowd"
      "init: up windowd"
      "init: start inputd"
      "inputd: ready"
      "init: up inputd"
      "init: start imed"
      "init: up imed"
      # execd's recv-wake probe (ADR-0082, 6d-1) runs at execd's start — before the exec-elf chain.
      "SELFTEST: exec child blocking recv wake ok"
      "KSELFTEST: task freeze ok ("
      "SELFTEST: exec child freeze thaw ok"
      "SELFTEST: exec child squeeze ok ("
      "SELFTEST: exec child eof on exit ok"
      "keystored: ready"
      "rngd: ready"
      # TASK-0333 6e-2 / ADR-0086: the one memory authority is up, heard the kernel's first
      # pressure frame at its bind, and tells the harness the sink is its own.
      "memd: ready"
      "memd: pressure (level="
      "SELFTEST: memd bound ok ("
      # TASK-0333 6f-3: the harness's timing gates are behind it — host input is welcome.
      "SELFTEST: input window open"
      "socd: ready ("
      "SELFTEST: soc glue not needed ok"
      "policyd: ready"
      "samgrd: ready"
      "bundlemgrd: ready"
      "statefsd: journal v2 mounted (2PC)"
      "statefsd: encryption off"
      "statefsd: ready"
      "updated: ready (bootctl client)"
      "packagefsd: ready"
      "packagefsd: mounted (system volume slot="
      "vfsd: ready"
      "execd: ready"
      "netstackd: ready"
      "virtionetd: ready"
      "net: virtio-net up"
      "SELFTEST: net iface ok"
      "net: smoltcp iface up"
      "logd: ready"
      "metricsd: ready"
      "metricsd: mm snapshot ok ("
      "bundlemgrd: slot a active"
      "SELFTEST: ipc routing keystored ok"
      "SELFTEST: keystored v1 ok"
      "SELFTEST: qos ok"
      "SELFTEST: timed coalesce ok"
      "SELFTEST: wait deadline ok"
      "SELFTEST: imed reject foreign ok"
      "SELFTEST: ime v2 osk ok"
      "SELFTEST: ime v2 cjk jp ok"
      "SELFTEST: ime v2 candidates ok"
      "SELFTEST: ime insert ok"
      "SELFTEST: clipboard gate ok"
      "SELFTEST: settings watch ok"
      "SELFTEST: i18n switch ok"
      "SELFTEST: walltime rtc ok"
      "SELFTEST: time set denied ok"
      "SELFTEST: net config denied ok"
      "SELFTEST: clock tz ok"
      "rngd: mmio window mapped ok"
      "SELFTEST: ipc routing samgrd ok"
      "SELFTEST: samgrd v1 register ok"
      "SELFTEST: samgrd v1 lookup ok"
      "SELFTEST: samgrd v1 unknown ok"
      "SELFTEST: samgrd v1 malformed ok"
      "SELFTEST: ipc routing policyd ok"
      "SELFTEST: ipc routing bundlemgrd ok"
      "SELFTEST: ipc routing updated ok"
      "SELFTEST: bundlemgrd v1 list ok"
      "SELFTEST: bundlemgrd volume ok"
      "SELFTEST: bundlemgrd v1 malformed ok"
      "SELFTEST: app grants ok (app="
      "SELFTEST: app grants put deny ok"
      "${BLK_BACKEND_MARKERS[@]}"
      "blkd: gpt ok (parts=8)"
      "blkd: irq endpoint bound"
      "blkd: trace os ok (slot="
      "statefsd: virtio upgrade ok"
      "SELFTEST: blk cross-partition deny ok"
      "bundlemgrd: system volume verified (slot="
      "init: spawn from volume svc=metricsd"
      "SELFTEST: blk system volume deny ok"
      "SELFTEST: updates surface ok"
      "updated: stage rejected (untrusted publisher)"
      "SELFTEST: updates trust reject ok"
      "updated: stage rejected (delta-base)"
      "SELFTEST: ota delta base deny ok"
      "updated: component boot-image-delta verified (build=fixt-dl"
      "SELFTEST: ota delta stage ok"
      "SELFTEST: ota stage ok"
      "bundlemgrd: slot b active"
      "bootctld: switch scheduled (to=b)"
      "SELFTEST: ota switch ok"
      "bootctld: commit deadline armed"
      "SELFTEST: ota health ok"
      "bootctld: health quorum ok (2/2)"
      "SELFTEST: bootctl quorum ok"
      "bootctld: bsb sync (seq="
      "SELFTEST: bootctl bsb ok"
      "SELFTEST: ota rollback ok"
      "SELFTEST: bootctl persist ok"
      "SELFTEST: measured boot log ok"
      "SELFTEST: policy allow ok"
      "SELFTEST: policy deny ok"
      "SELFTEST: abi filter deny ok"
      "SELFTEST: abi filter allow ok"
      "SELFTEST: abi netbind deny ok"
      "SELFTEST: abi stale epoch reject ok"
      "SELFTEST: abi enforce allow ok"
      "SELFTEST: abi enforce deny ok"
      "SELFTEST: abi learn collected ok"
      "SELFTEST: abi mode switch auth ok"
      "SELFTEST: mmio policy deny ok"
      "SELFTEST: policyd requester spoof denied ok"
      "SELFTEST: policy malformed ok"
      "SELFTEST: init supervision sweep ok"
      "SELFTEST: supervision restart ok"
      "init: crash-loop blocked svc=fault-probe reason="
      "SELFTEST: crash-loop cap ok"
      "pinched: selftest crash requested"
      "KSELFTEST: process exit takes threads ok ("
      "init: service exit name=pinched reason=error"
      "init: supervision persist restarts=0x"
      "init: service restarted name=pinched"
      "SELFTEST: service restart ok"
      "SELFTEST: crash-loop count ok"
      "SELFTEST: ipc routing execd ok"
      "execd: elf load ok"
      "SELFTEST: e2e exec-elf ok"
    )
    ;;
esac

# TASK-0049 reanimation (2026-08-19): the exec/exit0/crash/minidump chain is
# hard-gated again on the profiles that run the full service ladder. The
# retirement-era masking was exactly this hole: the headless arm never listed
# the chain, so "children load but don't execute" stayed green. Only appended
# for headless/smp1 (network/display profiles may stop before the exec phase);
# the `full` profile carries the same gates in the base list above. Order is
# free — the strict-order loop only checks init:/KSELFTEST: markers.
case "${PROFILE:-full}" in
  headless|statefs-damage|smp1|sdhci|usb|reset)
    expected_sequence+=(
      "child: hello-elf"
      "child: exit0 start"
      "execd: child exited"
      "SELFTEST: child exit ok"
      "execd: exit pid="
      "child: fault start"
      "SELFTEST: exit reason ok"
      "child: cache start"
      "SELFTEST: cache maintenance refused ok"
      "child: thread stack bottom"
      "SELFTEST: thread stack guard ok"
      "SELFTEST: thread exit ends process ok"
      "SELFTEST: task kill ok"
      "child: minidump start"
      "execd: crash report pid="
      "execd: minidump written"
      "SELFTEST: crash report ok"
      "SELFTEST: minidump ok"
      "crash: retention gc on (budget=256KiB)"
      "crash: dump written"
      "SELFTEST: crash artifact ok"
      "SELFTEST: crash redaction ok"
      "SELFTEST: nxra require ok"
      "bootctld: nxra accept (key=197f6b23 action=slot-switch)"
      "SELFTEST: nxra accept ok"
      "bootctld: nxra reject (reason=replay)"
      "SELFTEST: nxra replay deny ok"
      "SELFTEST: minidump forged metadata rejected"
      "SELFTEST: minidump no-artifact metadata rejected"
      "SELFTEST: minidump mismatched build_id rejected"
      "SELFTEST: exec denied ok"
      "SELFTEST: execd malformed ok"
      "SELFTEST: evidence query ok"
      "SELFTEST: evidence budget ok"
    )
    ;;
esac

# TASK-0328 U1: the USB plane on every lane that runs the whole fleet — the `usb` lane's host
# stack, every other one's honest none. TASK-0253B: `usb-visible` adds the input chain over USB.
case "${PROFILE:-full}" in
  headless|statefs-damage|smp1|sdhci|usb|reset)
    expected_sequence+=("${USB_MARKERS[@]}")
    ;;
  usb-visible)
    expected_sequence+=("${USB_MARKERS[@]}" "${USB_INPUT_MARKERS[@]}")
    ;;
  # TASK-0333 6f-3: the same USB plane and input chain, then the real pressure's chain.
  lowmem)
    expected_sequence+=("${USB_MARKERS[@]}" "${LOWMEM_INPUT_MARKERS[@]}")
    ;;
  # TASK-0348: the same USB plane and input chain, then twelve windows drawn in one frame.
  many-windows)
    expected_sequence+=("${USB_MARKERS[@]}" "${MANY_WINDOWS_MARKERS[@]}")
    ;;
  # TASK-0352 (ADR-0093): the same USB plane and input chain, then forty launches — the lane's
  # own expectation (the refusal by name in P0, forty launches in P1) is the profile's wait.
  many-apps)
    expected_sequence+=("${USB_MARKERS[@]}")
    ;;
  # TASK-0249 P3, TASK-0107/0108: a network joined on Settings' page over the same USB input, a login
  # password set there and a passphrase shown for it; then the next boot, whose network needs no
  # user and whose greeter asks for the password.
  wlan-sim)
    expected_sequence+=(
      "${USB_MARKERS[@]}" "${USB_INPUT_CHAIN_MARKERS[@]}" "${WLAN_SIM_MARKERS[@]}"
      "abilitymgr: launch (app=settings"
      "apphost: wlan watched (gen="
      "apphost: wlan applied"
      "settingsd: net save (known="
      "keystored: user password set ("
      "apphost: dsl svc vault.setPassword ok"
      "apphost: dsl svc vault.reveal wrong"
      "apphost: dsl svc vault.reveal ok"
    )
    ;;
  wlan-sim-again)
    expected_sequence+=(
      "${USB_MARKERS[@]}" "${USB_INPUT_CHAIN_MARKERS[@]}" "${WLAN_SIM_MARKERS[@]}"
      "apphost: dsl svc session.login wrong"
      "sessiond: session start ("
      "apphost: dsl svc session.login ok"
      "apphost: wlan watched (gen="
    )
    ;;
esac

# TASK-0023B P4-05: drift gate. The in-script `expected_sequence` above
# is a curated subset of the manifest projection for the active harness
# profile; if a marker the script gates on disappears from (or is renamed
# in) the manifest, we want to know NOW, not after a fleet failure.
# --- pm_mirror_check disabled (P4-06+). Manifest is sole truth.
# A9: proof profiles are deterministic at SMP=1 unless a gate sets SMP
# explicitly (ci-os-smp runs SMP=4); the interactive launcher default is 4.
export SMP="${SMP:-1}"

echo "[info] proof-manifest CLI resolved: $PM_CLI_DEFAULT" >&2
if [[ "$REQUIRE_SMP" == "1" ]]; then
  if [[ "${SMP:-1}" -lt 2 ]]; then
    echo "[error] REQUIRE_SMP=1 requires SMP>=2 (current SMP=${SMP:-1})" >&2
    exit 2
  fi
  smp_markers=(
    "KINIT: cpu1 online"
    "KSELFTEST: smp online ok"
    "KSELFTEST: kernel lock contention bounded ok"
    "KSELFTEST: ipi counterfactual ok"
    "KSELFTEST: ipi resched ok"
    "KSELFTEST: test_reject_invalid_ipi_target_cpu ok"
    "KSELFTEST: test_reject_offline_cpu_resched ok"
    "KSELFTEST: runtime ipi budget ok"
    "KSELFTEST: runtime stress ok"
    "KSELFTEST: sched runtime metered ok"
    "KSELFTEST: sched fair ok"
    "KSELFTEST: sched time right ok"
    "KSELFTEST: test_reject_time_right_claim_by_stranger ok"
    "KSELFTEST: test_reject_time_right_forged_slot ok"
    "KSELFTEST: test_reject_time_right_beyond_held ok"
    "KSELFTEST: test_reject_time_right_bind_other_task ok"
    "KSELFTEST: test_reject_time_right_after_revoke ok"
    "KSELFTEST: test_reject_an_app_claims_more_than_app_host_holds ok"
    "KSELFTEST: test_reject_watch_of_a_right_not_held ok"
    "KSELFTEST: test_reject_a_child_watches_its_own_exhaustion_away ok"
    "KSELFTEST: budget exhausted event ok ("
    "KSELFTEST: test_reject_time_right_loan ok"
    "KSELFTEST: time right loan ok"
    "KSELFTEST: futex pi ok"
    "KSELFTEST: sched spread ok"
    "KSELFTEST: work stealing ok"
    "KSELFTEST: test_reject_steal_above_bound ok"
    "KSELFTEST: test_reject_steal_higher_qos ok"
    "KSELFTEST: tlb shootdown counterfactual ok"
    "KSELFTEST: tlb shootdown ok"
    "KSELFTEST: tlb shootdown targeted ok ("
    "KSELFTEST: sched affinity clamp ok"
    "KSELFTEST: plic ctx cpu0 ok"
    "KSELFTEST: plic ctx cpu1 ok"
    "KSELFTEST: plic isolation ok"
  )
  # Kernel SMP selftests run before userspace init markers (and after the
  # cpuid + sched-ABI selftests, positions 3-6 of every base list).
  expected_sequence=(
    "${expected_sequence[@]:0:7}"
    "${smp_markers[@]}"
    "${expected_sequence[@]:7}"
  )
fi

# TASK-0289 A4 (boot flip): every profile boots through the nxboot
# first-stage loader now — the loader rungs precede the kernel banner and
# the measured-handoff rung precedes every other KSELFTEST line (strict
# KSELFTEST ordering below relies on that).
# The verify-ok build id is launcher-derived (dev-<kernelsha8>) — matched
# as a prefix. The bsb-ok seq is a PREFIX too since TASK-0036-B: bootctld
# projects the record to the BSB at runtime, so seq grows across boots
# (keep-blk / reset lanes) — the deterministic part is the selected slot.
case "${PROFILE:-full}" in
  ota-tamper|ota-downgrade)
    # TASK-0289-B: the armed BSB points at the planted boot-b trial; the
    # LOADER must reject it with the stable reason and fall back — only
    # then does the ordinary slot-a ladder (already in the list) begin.
    if [[ "${PROFILE}" == "ota-tamper" ]]; then
      nxboot_fail_reason="nxboot: verify FAIL (slot=b digest)"
    else
      nxboot_fail_reason="nxboot: verify FAIL (slot=b rollback 0 < min 1)"
    fi
    expected_sequence=(
      "nxboot: bsb ok (slot=b"
      "nxboot: tries 2->1 (slot=b trial)"
      "$nxboot_fail_reason"
      "nxboot: fallback -> slot=a"
      "nxboot: verify ok (slot=a build=dev-"
      "nxboot: bootfs ("
      "nxboot: jump slot=a"
      "KSELFTEST: boot handoff ok (measured)"
      "${expected_sequence[@]}"
    )
    ;;
  *)
    expected_sequence=(
      "nxboot: bsb ok (slot=a"
      "nxboot: verify ok (slot=a build=dev-"
      "nxboot: bootfs ("
      "nxboot: jump slot=a"
      "KSELFTEST: boot handoff ok (measured)"
      "${expected_sequence[@]}"
    )
    ;;
esac

# Optional: stop and validate only up to a given phase.
if [[ -n "$RUN_PHASE" ]]; then
  if [[ -z "${PHASE_END_MARKER[$RUN_PHASE]:-}" ]]; then
    print_phase_help
    exit 2
  fi
  if [[ "$RUN_PHASE" == "input-startup" ]]; then
    expected_sequence=(
      "neuron vers."
      "KSELFTEST: resource sentinel ok"
      "KSELFTEST: cpuid tp ok"
      "KSELFTEST: cpuid fallback counterfactual ok"
      "KSELFTEST: sched affinity reject ok"
      "KSELFTEST: sched abi ok"
      "KSELFTEST: tlb shootdown skipped (smp=1)"
      "init: start"
      "init: start hidrawd"
      "init: start touchd"
      "init: start windowd"
      "init: up windowd"
      "init: start inputd"
      "inputd: ready"
      "init: up inputd"
      "${INPUT_STARTUP_MARKERS[@]}"
    )
  fi
  phase_end="${PHASE_END_MARKER[$RUN_PHASE]}"
  phase_end_idx=$(find_marker_index "$phase_end" "${expected_sequence[@]}" || true)
  if [[ -z "$phase_end_idx" ]]; then
    echo "[error] RUN_PHASE=$RUN_PHASE end_marker='$phase_end' not found in expected marker ladder" >&2
    exit 2
  fi

  # For RUN_PHASE runs, prefer marker-string early exit (run-qemu-rv64.sh supports this) unless
  # the user explicitly chose a different early-exit mode.
  if [[ "$RUN_UNTIL_MARKER" == "1" ]]; then
    RUN_UNTIL_MARKER="$phase_end"
  fi

  # Trim the expected marker ladder to the end of the requested phase.
  expected_sequence=( "${expected_sequence[@]:0:$((phase_end_idx + 1))}" )
  echo "[info] RUN_PHASE=$RUN_PHASE end_marker='$phase_end' (early-exit via RUN_UNTIL_MARKER='${RUN_UNTIL_MARKER}')" >&2
fi

# Execute QEMU (optionally stopping early at RUN_UNTIL_MARKER).
set +e
# #region agent log (H2: build artifact presence/freshness before run)
target_root="${CARGO_TARGET_DIR:-$ROOT/target}"
kernel_elf_path="$target_root/riscv64imac-unknown-none-elf/release/neuron-boot"
init_elf_path="$target_root/riscv64gc-unknown-none-elf/release/init-lite"
netstackd_elf_path="$target_root/riscv64gc-unknown-none-elf/release/netstackd"
kernel_exists=false
init_exists=false
netstackd_exists=false
kernel_size=0
init_size=0
netstackd_size=0
kernel_mtime=0
init_mtime=0
netstackd_mtime=0
if [[ -f "$kernel_elf_path" ]]; then
  kernel_exists=true
  kernel_size=$(wc -c <"$kernel_elf_path" 2>/dev/null || echo 0)
  kernel_mtime=$(stat -c %Y "$kernel_elf_path" 2>/dev/null || echo 0)
fi
if [[ -f "$init_elf_path" ]]; then
  init_exists=true
  init_size=$(wc -c <"$init_elf_path" 2>/dev/null || echo 0)
  init_mtime=$(stat -c %Y "$init_elf_path" 2>/dev/null || echo 0)
fi
if [[ -f "$netstackd_elf_path" ]]; then
  netstackd_exists=true
  netstackd_size=$(wc -c <"$netstackd_elf_path" 2>/dev/null || echo 0)
  netstackd_mtime=$(stat -c %Y "$netstackd_elf_path" 2>/dev/null || echo 0)
fi
agent_debug_log "$RUN_ID" "H2" "scripts/qemu-test.sh:artifact-state" "kernel/init-lite artifact state before qemu launch" \
  "{\"target_root\":\"$target_root\",\"kernel_exists\":$kernel_exists,\"kernel_size\":$kernel_size,\"kernel_mtime\":$kernel_mtime,\"init_exists\":$init_exists,\"init_size\":$init_size,\"init_mtime\":$init_mtime,\"netstackd_exists\":$netstackd_exists,\"netstackd_size\":$netstackd_size,\"netstackd_mtime\":$netstackd_mtime}"
# #endregion
# RFC-0131 (TASK-0299 P1): the lane's time server. User-mode networking maps the guest's
# 10.0.2.2 to the host's loopback, so the selftest's `time.server=10.0.2.2:12300` reaches this
# process and no outside server is asked. Its answer count lands next to the UART log.
LAB_SNTP_PID=""
lab_sntp_stop() {
  if [[ -n "$LAB_SNTP_PID" ]]; then
    kill "$LAB_SNTP_PID" 2>/dev/null || true
    wait "$LAB_SNTP_PID" 2>/dev/null || true
    LAB_SNTP_PID=""
  fi
}
if [[ "${QEMU_NETDEV:--netdev user,id=n0}" == *"user"* ]]; then
  if [[ -x "$ROOT/target/debug/nx" ]]; then
    "$ROOT/target/debug/nx" lab sntp --listen 127.0.0.1:12300 \
      --summary "$(dirname "$UART_LOG")/lab-sntp.json" 2>>"$(dirname "$UART_LOG")/lab-sntp.log" &
    LAB_SNTP_PID=$!
  else
    echo "[warn] qemu-test: target/debug/nx missing — no lab time server (SELFTEST: walltime net FAIL expected)" >&2
  fi
fi
# RFC-0129 / ADR-0112 (TASK-0194 P2): the lane's TLS server. `nx trust tls lab-init` makes the
# lab's keys and the trust set once per build tree (under build/trust/, never in the
# repository; nothing of them is printed); the image build that follows packs that set as
# pkg:/trust/tls/, and fetchd reaches this process at the user-net gateway, port 8443. Its
# handshake and request counts land next to the UART log.
LAB_TLS_PID=""
lab_tls_stop() {
  if [[ -n "$LAB_TLS_PID" ]]; then
    kill "$LAB_TLS_PID" 2>/dev/null || true
    wait "$LAB_TLS_PID" 2>/dev/null || true
    LAB_TLS_PID=""
  fi
}
if [[ "${QEMU_NETDEV:--netdev user,id=n0}" == *"user"* ]]; then
  lab_tls_log="$(dirname "$UART_LOG")/lab-tls.log"
  if [[ -x "$ROOT/target/debug/nx" ]] \
     && "$ROOT/target/debug/nx" trust tls lab-init --dir "$ROOT/build/trust/tls-lab" \
          --out "$ROOT/build/trust/tls" >>"$lab_tls_log" 2>&1; then
    "$ROOT/target/debug/nx" lab tls --listen 127.0.0.1:8443 --dir "$ROOT/build/trust/tls-lab" \
      --summary "$(dirname "$UART_LOG")/lab-tls.json" 2>>"$lab_tls_log" &
    LAB_TLS_PID=$!
  else
    echo "[warn] qemu-test: no lab TLS server (target/debug/nx missing or lab-init failed, see $lab_tls_log) — SELFTEST: tls fetch FAIL expected" >&2
  fi
fi
# The kill lane's peer (`nx lab bulk`) at the user-net gateway, port 12500: the harness reads the
# network's speed against it (TASK-0249 P0), then a stream while the network driver is ended and
# comes back (RFC-0134, TASK-0377 P2).
LAB_BULK_PID=""
lab_bulk_stop() {
  if [[ -n "$LAB_BULK_PID" ]]; then
    kill "$LAB_BULK_PID" 2>/dev/null || true
    wait "$LAB_BULK_PID" 2>/dev/null || true
    LAB_BULK_PID=""
  fi
}
if [[ "${PROFILE:-}" == "net-kill" ]]; then
  "$ROOT/target/debug/nx" lab bulk --listen 127.0.0.1:12500 \
    --summary "$(dirname "$UART_LOG")/lab-bulk.json" 2>>"$(dirname "$UART_LOG")/lab-bulk.log" &
  LAB_BULK_PID=$!
fi
agent_debug_log "$RUN_ID" "A" "scripts/qemu-test.sh:pre-run" "qemu smoke start" \
  "{\"run_timeout\":\"$RUN_TIMEOUT\",\"run_phase\":\"${RUN_PHASE:-}\",\"run_until_marker\":\"$RUN_UNTIL_MARKER\",\"require_smp\":\"${REQUIRE_SMP:-0}\",\"require_dhcp\":\"${REQUIRE_QEMU_DHCP:-0}\",\"require_dhcp_strict\":\"${REQUIRE_QEMU_DHCP_STRICT:-0}\",\"require_dsoftbus\":\"${REQUIRE_DSOFTBUS:-0}\",\"qemu_session_mode\":\"${QEMU_SESSION_MODE:-proof}\",\"qemu_marker_level\":\"${QEMU_MARKER_LEVEL:-proof}\",\"guest_selftest_mode\":\"${NEXUS_SELFTEST_MODE:-}\",\"guest_selftest_profile\":\"${NEXUS_SELFTEST_PROFILE:-}\",\"qemu_icount_args\":\"${QEMU_ICOUNT_ARGS:-}\"}"
QEMU_SESSION_MODE="${QEMU_SESSION_MODE:-proof}" \
QEMU_MARKER_LEVEL="${QEMU_MARKER_LEVEL:-proof}" \
NEXUS_SELFTEST_MODE="${NEXUS_SELFTEST_MODE:-}" \
NEXUS_SELFTEST_PROFILE="${NEXUS_SELFTEST_PROFILE:-}" \
RUN_TIMEOUT="$RUN_TIMEOUT" \
RUN_UNTIL_MARKER="$RUN_UNTIL_MARKER" \
QEMU_LOG="$QEMU_LOG" \
UART_LOG="$UART_LOG" \
QEMU_LOG_MAX="$QEMU_LOG_MAX" \
UART_LOG_MAX="$UART_LOG_MAX" \
QEMU_SESSION_MODE="$QEMU_SESSION_MODE" \
QEMU_MARKER_LEVEL="$QEMU_MARKER_LEVEL" \
QEMU_INPUT_AUTOINJECT="${QEMU_INPUT_AUTOINJECT:-0}" \
NEXUS_SELFTEST_MODE="${NEXUS_SELFTEST_MODE:-}" \
NEXUS_SELFTEST_PROFILE="${NEXUS_SELFTEST_PROFILE:-}" \
"$ROOT/scripts/qemu-launcher.sh" "${QEMU_EXTRA_ARGS[@]}"
qemu_status=$?
lab_sntp_stop
lab_tls_stop
lab_bulk_stop
set -e

# A lane that drives the guest from a declared scenario proves it only when the scenario ran to its
# end: the injector writes `scenario complete` then, and names the step it broke off at otherwise.
# Said here, before the ladder names a marker the script never caused; judged after the ladder.
scenario_unfinished=""
if [[ -f "$HYPOTHESIS_LOG" ]] \
  && grep -aF '"message":"injector process started"' "$HYPOTHESIS_LOG" | grep -aFvq '"scenario":null' \
  && ! grep -aFq '"message":"scenario complete"' "$HYPOTHESIS_LOG"; then
  scenario_unfinished=$(grep -aE '"message":"(scenario step failed|injector failed)"' "$HYPOTHESIS_LOG" \
    | tail -n 1 | sed -E 's/.*"data":(\{.*\}),"timestamp".*/\1/' || true)
  scenario_unfinished=${scenario_unfinished:-the run ended before the last step}
  echo "[error] the lane's input scenario did not finish: $scenario_unfinished" >&2
fi

# #region agent log (hypothesis J/K/L: run-qemu result + artifact presence)
uart_exists=false
qemu_exists=false
uart_size=0
qemu_size=0
if [[ -f "$UART_LOG" ]]; then
  uart_exists=true
  uart_size=$(wc -c <"$UART_LOG" 2>/dev/null || echo 0)
fi
if [[ -f "$QEMU_LOG" ]]; then
  qemu_exists=true
  qemu_size=$(wc -c <"$QEMU_LOG" 2>/dev/null || echo 0)
fi
agent_debug_log "$RUN_ID" "J" "scripts/qemu-test.sh:diag-runqemu-result" "run-qemu completion and log artifacts" \
  "{\"qemu_status\":$qemu_status,\"uart_exists\":$uart_exists,\"uart_size\":$uart_size,\"qemu_exists\":$qemu_exists,\"qemu_size\":$qemu_size}"
# #region agent log (H3: marker progression in timeout/no-init cases)
count_init_start=0
count_init_ready=0
count_kself_wait_ok=0
last_uart_line=""
if [[ -f "$UART_LOG" ]]; then
  count_init_start=$(count_lines "init: start")
  count_init_ready=$(count_lines "init: ready")
  count_kself_wait_ok=$(count_lines "KSELFTEST: wait ok")
  last_uart_line=$(awk 'NF{line=$0} END{print line}' "$UART_LOG" | tr -d '\r' | sed 's/"/\\"/g' | sed 's/\\/\\\\/g')
fi
agent_debug_log "$RUN_ID" "H3" "scripts/qemu-test.sh:marker-progression" "marker counts and last uart line after qemu run" \
  "{\"count_init_start\":$count_init_start,\"count_init_ready\":$count_init_ready,\"count_kself_wait_ok\":$count_kself_wait_ok,\"last_uart_line\":\"${last_uart_line}\"}"
# #endregion
# #region agent log (H15: build-failure summary — signal if artifacts still missing post-run)
kernel_still_missing=false
init_still_missing=false
if [[ ! -f "$kernel_elf_path" ]]; then kernel_still_missing=true; fi
if [[ ! -f "$init_elf_path" ]]; then init_still_missing=true; fi
if $kernel_still_missing || $init_still_missing; then
  agent_debug_log "$RUN_ID" "H15" "scripts/qemu-test.sh:build-failure-summary" "post-run: kernel or init-lite artifact still missing" \
    "{\"kernel_missing\":$kernel_still_missing,\"init_missing\":$init_still_missing}"
fi
# #endregion
# #region agent log (hypothesis DNS1-DNS5: DHCP DNS proof path diagnostics)
# RFC-0105 §2 (TASK-0375 P3): the address is DHCP or a declared static profile (no fallback by
# deadline); the DNS/ping proofs are the selftest's own (socket contract v2 clients).
count_dhcp_bound=0
count_static_profile=0
count_dns_ok=0
count_dns_fail=0
count_ping_ok=0
if [[ -f "$UART_LOG" ]]; then
  count_dhcp_bound=$(count_lines "net: dhcp bound")
  count_static_profile=$(count_lines "net: static address")
  count_dns_ok=$(count_lines "SELFTEST: net udp dns ok")
  count_dns_fail=$(count_lines "SELFTEST: net udp dns FAIL")
  count_ping_ok=$(count_lines "SELFTEST: net ping ok")
fi
agent_debug_log "$RUN_ID" "DNS" "scripts/qemu-test.sh:diag-net-dns-proof" "address and dns/ping proof markers" \
  "{\"dhcp_bound\":$count_dhcp_bound,\"static_profile\":$count_static_profile,\"dns_ok\":$count_dns_ok,\"dns_fail\":$count_dns_fail,\"ping_ok\":$count_ping_ok}"
# #endregion
# #endregion agent log

# SATP hang diagnostic: saw trampoline enter but no post-satp OK
if grep -aFq "AS: trampoline enter" "$UART_LOG" && ! grep -aFq "AS: post-satp OK" "$UART_LOG"; then
  echo "[error] SATP switch hang: trampoline entered but no post-satp marker" >&2
  exit 1
fi

# #region agent log (exec KPGF diagnostics hypotheses B-F)
kpgf_raw=$(grep -aF "KPGF hart=" "$UART_LOG" | head -n1 || true)
kpgf_seen=false
kpgf_sepc=""
kpgf_stval=""
kpgf_a7=""
kpgf_a0=""
kpgf_a2=""
kpgf_pid=""
if [[ -n "$kpgf_raw" ]]; then
  kpgf_seen=true
  kpgf_sepc=$(printf "%s" "$kpgf_raw" | sed -n 's/.*sepc=\(0x[0-9a-fA-F]\+\).*/\1/p')
  kpgf_stval=$(printf "%s" "$kpgf_raw" | sed -n 's/.*stval=\(0x[0-9a-fA-F]\+\).*/\1/p')
  kpgf_a7=$(printf "%s" "$kpgf_raw" | sed -n 's/.* a7=\(0x[0-9a-fA-F]\+\).*/\1/p')
  kpgf_a0=$(printf "%s" "$kpgf_raw" | sed -n 's/.* a0=\(0x[0-9a-fA-F]\+\).*/\1/p')
  kpgf_a2=$(printf "%s" "$kpgf_raw" | sed -n 's/.* a2=\(0x[0-9a-fA-F]\+\).*/\1/p')
  kpgf_pid=$(printf "%s" "$kpgf_raw" | sed -n 's/.* pid=\(0x[0-9a-fA-F]\+\).*/\1/p')
fi
line_kpgf=$(grep -aFn "KPGF hart=" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_timed_ready=$(grep -aFn "timed: ready" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_timed_ok=$(grep -aFn "SELFTEST: timed coalesce ok" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_execd_ready=$(grep -aFn "execd: ready" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_child_hello=$(grep -aFn "child: hello-elf" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_exec_routing=$(grep -aFn "SELFTEST: ipc routing execd ok" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)

h_b_as_map_path=false
if [[ "$kpgf_seen" == "true" && "$kpgf_a7" == "0x000000000000000a" ]]; then
  h_b_as_map_path=true
fi
# #region agent log (hypothesis B)
agent_debug_log "$RUN_ID" "B" "scripts/qemu-test.sh:diag-kpgf-signature" "exec kpgf syscall signature" \
  "{\"kpgf_seen\":$kpgf_seen,\"pid\":\"${kpgf_pid}\",\"a7\":\"${kpgf_a7}\",\"a0\":\"${kpgf_a0}\",\"a2\":\"${kpgf_a2}\",\"is_as_map_signature\":$h_b_as_map_path}"
# #endregion agent log

h_c_timed_correlated=false
if [[ "$line_kpgf" -gt 0 && "$line_timed_ready" -gt 0 && "$line_timed_ok" -gt 0 && "$line_timed_ok" -lt "$line_kpgf" ]]; then
  h_c_timed_correlated=true
fi
# #region agent log (hypothesis C)
agent_debug_log "$RUN_ID" "C" "scripts/qemu-test.sh:diag-timed-order" "timed markers before crash" \
  "{\"line_timed_ready\":$line_timed_ready,\"line_timed_ok\":$line_timed_ok,\"line_kpgf\":$line_kpgf,\"timed_before_kpgf\":$h_c_timed_correlated}"
# #endregion agent log

h_d_exec_progress=false
if [[ "$line_execd_ready" -gt 0 && "$line_kpgf" -gt 0 && ( "$line_child_hello" -eq 0 || "$line_kpgf" -lt "$line_child_hello" ) ]]; then
  h_d_exec_progress=true
fi
# #region agent log (hypothesis D)
agent_debug_log "$RUN_ID" "D" "scripts/qemu-test.sh:diag-exec-progress" "exec phase progression around crash" \
  "{\"line_execd_ready\":$line_execd_ready,\"line_child_hello\":$line_child_hello,\"line_kpgf\":$line_kpgf,\"crash_before_child_hello\":$h_d_exec_progress}"
# #endregion agent log

h_e_range_overlap=false
if [[ "$kpgf_seen" == "true" && -n "$kpgf_a0" && -n "$kpgf_a2" && -n "$kpgf_stval" ]]; then
  a0_dec=$((16#${kpgf_a0#0x}))
  a2_dec=$((16#${kpgf_a2#0x}))
  stval_dec=$((16#${kpgf_stval#0x}))
  end_dec=$((a0_dec + a2_dec))
  if [[ "$stval_dec" -ge "$a0_dec" && "$stval_dec" -lt "$end_dec" ]]; then
    h_e_range_overlap=true
  fi
fi
# #region agent log (hypothesis E)
agent_debug_log "$RUN_ID" "E" "scripts/qemu-test.sh:diag-address-range" "fault address relative to syscall range" \
  "{\"stval\":\"${kpgf_stval}\",\"a0\":\"${kpgf_a0}\",\"a2\":\"${kpgf_a2}\",\"fault_inside_a0_a0_plus_a2\":$h_e_range_overlap}"
# #endregion agent log

h_f_exec_route_ready=false
if [[ "$line_exec_routing" -gt 0 && "$line_kpgf" -gt 0 && "$line_exec_routing" -lt "$line_kpgf" ]]; then
  h_f_exec_route_ready=true
fi
# #region agent log (hypothesis F)
agent_debug_log "$RUN_ID" "F" "scripts/qemu-test.sh:diag-exec-routing" "exec routing readiness before crash" \
  "{\"line_exec_routing_ok\":$line_exec_routing,\"line_kpgf\":$line_kpgf,\"routing_ready_before_crash\":$h_f_exec_route_ready}"
# #endregion agent log

qemu_lock_conflict=false
qemu_launch_fail=false
if [[ "$qemu_exists" == "true" ]]; then
  if rg -q "Could not acquire|write lock|Failed to initialize KVM|No such file or directory|Permission denied" "$QEMU_LOG"; then
    qemu_launch_fail=true
  fi
  if rg -q "write lock" "$QEMU_LOG"; then
    qemu_lock_conflict=true
  fi
fi
# #region agent log (hypothesis K/L)
agent_debug_log "$RUN_ID" "K" "scripts/qemu-test.sh:diag-qemu-launch-errors" "qemu launch error signatures" \
  "{\"qemu_exists\":$qemu_exists,\"qemu_launch_fail\":$qemu_launch_fail,\"qemu_lock_conflict\":$qemu_lock_conflict}"
# #endregion agent log
# #endregion agent log

# #region agent log (hypotheses H6-H10: metricsd -> logd visibility path)
line_metrics_rejects_ok=$(grep -aFn "SELFTEST: metrics security rejects ok" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_counter_fail=$(grep -aFn "SELFTEST: metrics counters FAIL" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_hist_fail=$(grep -aFn "SELFTEST: metrics histograms FAIL" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_span_fail=$(grep -aFn "SELFTEST: tracing spans FAIL" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_logd_no_increase=$(grep -aFn "dbg: metrics logd total did-not-increase" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_counter_miss=$(grep -aFn "dbg: metrics counter query miss" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_hist_miss=$(grep -aFn "dbg: metrics hist query miss" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_metrics_span_miss=$(grep -aFn "dbg: metrics span query miss" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)

count_metricsd_semantic_counter=$( (grep -aF "[INFO metricsd] metrics snapshot counter name=selftest.counter" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_metricsd_semantic_hist=$( (grep -aF "[INFO metricsd] metrics snapshot histogram name=selftest.hist" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_metricsd_semantic_span=$( (grep -aF "[INFO metricsd] tracing span end name=selftest.span" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_logd_metrics_append_rx=$( (grep -aF "dbg: logd metrics append rx" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_logd_metrics_append_ok=$( (grep -aF "dbg: logd metrics append status ok" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_logd_metrics_append_rate=$( (grep -aF "dbg: logd metrics append status rate_limited" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_metrics_slots_none=$( (grep -aF "dbg: sink-logd metrics ensure_slots none" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_metrics_cap_clone_fail=$( (grep -aF "dbg: sink-logd metrics cap_clone fail" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_metrics_send_err=$( (grep -aF "dbg: sink-logd metrics send err" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_metrics_send_ok=$( (grep -aF "dbg: sink-logd metrics send ok" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_logd_scope_metricsd=$( (grep -aF "dbg: logd scope metricsd sid=0x" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_selftest_slots_none=$( (grep -aF "dbg: sink-logd selftest ensure_slots none" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_selftest_direct_slots=$( (grep -aF "dbg: sink-logd selftest direct slots" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_selftest_routed_slots=$( (grep -aF "dbg: sink-logd selftest routed slots" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_selftest_send_err=$( (grep -aF "dbg: sink-logd selftest send err" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_sink_selftest_send_ok=$( (grep -aF "dbg: sink-logd selftest send ok" "$UART_LOG" || true) | wc -l | tr -d ' ' )
line_selftest_sink_fail=$(grep -aFn "SELFTEST: nexus-log sink-logd FAIL" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_selftest_sink_ok=$(grep -aFn "SELFTEST: nexus-log sink-logd ok" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)

agent_debug_log "$RUN_ID" "H6" "scripts/qemu-test.sh:diag-metrics-selftest-order" "metrics selftest marker order and misses" \
  "{\"line_metrics_rejects_ok\":$line_metrics_rejects_ok,\"line_metrics_counter_fail\":$line_metrics_counter_fail,\"line_metrics_hist_fail\":$line_metrics_hist_fail,\"line_metrics_span_fail\":$line_metrics_span_fail,\"line_metrics_logd_no_increase\":$line_metrics_logd_no_increase,\"line_metrics_counter_miss\":$line_metrics_counter_miss,\"line_metrics_hist_miss\":$line_metrics_hist_miss,\"line_metrics_span_miss\":$line_metrics_span_miss}"

agent_debug_log "$RUN_ID" "H7" "scripts/qemu-test.sh:diag-metrics-emission-counts" "metricsd semantic emission counts in uart" \
  "{\"count_semantic_counter\":$count_metricsd_semantic_counter,\"count_semantic_hist\":$count_metricsd_semantic_hist,\"count_semantic_span\":$count_metricsd_semantic_span}"

agent_debug_log "$RUN_ID" "H8" "scripts/qemu-test.sh:diag-logd-metrics-append" "logd observed metricsd append statuses" \
  "{\"count_metrics_append_rx\":$count_logd_metrics_append_rx,\"count_metrics_append_ok\":$count_logd_metrics_append_ok,\"count_metrics_append_rate_limited\":$count_logd_metrics_append_rate}"

agent_debug_log "$RUN_ID" "H9" "scripts/qemu-test.sh:diag-sink-logd-send-path" "nexus-log sink-logd metrics send path markers" \
  "{\"count_sink_slots_none\":$count_sink_metrics_slots_none,\"count_sink_cap_clone_fail\":$count_sink_metrics_cap_clone_fail,\"count_sink_send_err\":$count_sink_metrics_send_err,\"count_sink_send_ok\":$count_sink_metrics_send_ok}"

agent_debug_log "$RUN_ID" "H10" "scripts/qemu-test.sh:diag-logd-scope-metricsd" "logd observed append frames with metricsd scope" \
  "{\"count_logd_scope_metricsd\":$count_logd_scope_metricsd}"

agent_debug_log "$RUN_ID" "H11" "scripts/qemu-test.sh:diag-sink-selftest-slot-mode" "selftest sink-logd slot resolution mode" \
  "{\"count_selftest_slots_none\":$count_sink_selftest_slots_none,\"count_selftest_direct_slots\":$count_sink_selftest_direct_slots,\"count_selftest_routed_slots\":$count_sink_selftest_routed_slots}"

agent_debug_log "$RUN_ID" "H12" "scripts/qemu-test.sh:diag-sink-selftest-send" "selftest sink-logd send outcome" \
  "{\"count_selftest_send_ok\":$count_sink_selftest_send_ok,\"count_selftest_send_err\":$count_sink_selftest_send_err}"

agent_debug_log "$RUN_ID" "H13" "scripts/qemu-test.sh:diag-sink-selftest-probe-marker" "selftest sink-logd probe marker result" \
  "{\"line_sink_probe_ok\":$line_selftest_sink_ok,\"line_sink_probe_fail\":$line_selftest_sink_fail}"
# #endregion agent log

# #region agent log (hypotheses N1-N4: selftest failure locus and net/mmio side effects)
line_selftest_service_error=$(grep -aFn "service error svc=selftest-client type=()" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_net_withheld=$(grep -aFn "init: withheld svc=netstackd" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_net_mmio_map_fail=$(grep -aFn "virtionetd: FAIL" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_sink_slots_configured=$(grep -aFn "dbg: selftest sink slots configured" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_sink_slots_config_fail=$(grep -aFn "dbg: selftest sink slots configure-fail" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
count_statefs_denied_keystore=$( (grep -aF "statefsd: access denied path=/state/keystore/" "$UART_LOG" || true) | wc -l | tr -d ' ' )
count_statefs_reply_send_fail=$( (grep -aF "statefsd: reply send fail" "$UART_LOG" || true) | wc -l | tr -d ' ' )

last_selftest_line=$(grep -aFn "SELFTEST:" "$UART_LOG" | tail -n1 | cut -d: -f1 || echo 0)
last_selftest_marker=$(grep -aF "SELFTEST:" "$UART_LOG" | tail -n1 | sed 's/"/\\"/g' || true)
if [[ -z "$last_selftest_marker" ]]; then
  last_selftest_marker="<none>"
fi

agent_debug_log "$RUN_ID" "N1" "scripts/qemu-test.sh:diag-selftest-failure-locus" "selftest failure and last marker locus" \
  "{\"line_selftest_service_error\":$line_selftest_service_error,\"last_selftest_line\":$last_selftest_line,\"last_selftest_marker\":\"$last_selftest_marker\"}"

agent_debug_log "$RUN_ID" "N2" "scripts/qemu-test.sh:diag-selftest-sink-config-result" "selftest sink slot config result marker" \
  "{\"line_sink_slots_configured\":$line_sink_slots_configured,\"line_sink_slots_config_fail\":$line_sink_slots_config_fail}"

agent_debug_log "$RUN_ID" "N3" "scripts/qemu-test.sh:diag-statefs-deny-pressure" "statefs deny/reply-fail pressure counts" \
  "{\"count_statefs_denied_keystore\":$count_statefs_denied_keystore,\"count_statefs_reply_send_fail\":$count_statefs_reply_send_fail}"

agent_debug_log "$RUN_ID" "N4" "scripts/qemu-test.sh:diag-netstackd-mmio-failure" "netstackd mmio failure marker locus" \
  "{\"line_net_withheld\":$line_net_withheld,\"line_net_mmio_map_fail\":$line_net_mmio_map_fail}"

line_cp0=$(grep -aFn "dbg: selftest cp0 run-start" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_cp1=$(grep -aFn "dbg: selftest cp1 keystored-resolved" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_cp2=$(grep -aFn "dbg: selftest cp2 post-statefs-keystore" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_cp3=$(grep -aFn "dbg: selftest cp3 post-reply-capmove" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_cp4=$(grep -aFn "dbg: selftest cp4 updated-routed" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_fail_resolve_keystored=$(grep -aFn "dbg: selftest fail resolve-keystored" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_fail_route_samgrd=$(grep -aFn "dbg: selftest fail route-samgrd" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_fail_route_policyd=$(grep -aFn "dbg: selftest fail route-policyd" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_fail_route_bundlemgrd=$(grep -aFn "dbg: selftest fail route-bundlemgrd" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_fail_route_updated=$(grep -aFn "dbg: selftest fail route-updated" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_execd_spawn_denied_id_mismatch=$(grep -aFn "execd: spawn denied (id mismatch)" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_execd_spawn_denied_policy=$(grep -aFn "execd: spawn denied (policy)" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
count_execd_spawn_id_mismatch_detail=$( (grep -aF "execd: spawn id mismatch sender=" "$UART_LOG" || true) | wc -l | tr -d ' ' )
first_execd_spawn_id_mismatch_detail=$(grep -aF "execd: spawn id mismatch sender=" "$UART_LOG" | head -n1 | sed 's/"/\\"/g' || true)
if [[ -z "$first_execd_spawn_id_mismatch_detail" ]]; then
  first_execd_spawn_id_mismatch_detail="<none>"
fi
line_policyd_mmio_net=$(grep -aFn "policyd: mmio net " "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_policyd_mmio_rng=$(grep -aFn "policyd: mmio rng " "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_policyd_mmio_blk=$(grep -aFn "policyd: mmio blk " "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
first_policyd_mmio_net=$(grep -aF "policyd: mmio net " "$UART_LOG" | head -n1 | sed 's/"/\\"/g' || true)
first_policyd_mmio_rng=$(grep -aF "policyd: mmio rng " "$UART_LOG" | head -n1 | sed 's/"/\\"/g' || true)
first_policyd_mmio_blk=$(grep -aF "policyd: mmio blk " "$UART_LOG" | head -n1 | sed 's/"/\\"/g' || true)
line_rng_sender_sid_canonical=$(grep -aFn "rngd: sender sid selftest canonical" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_rng_sender_sid_alt=$(grep -aFn "rngd: sender sid selftest alt" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_rng_sender_sid_other=$(grep -aFn "rngd: sender sid other" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_rng_policy_allow=$(grep -aFn "rngd: policy allow" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_rng_policy_deny=$(grep -aFn "rngd: policy deny" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_policyd_delegated_rng_sender_canonical=$(grep -aFn "policyd: delegated rng sender canonical" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_policyd_delegated_rng_sender_other=$(grep -aFn "policyd: delegated rng sender other" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
first_policyd_delegated_rng_sender_sid=$(grep -aF "policyd: delegated rng sender sid=0x" "$UART_LOG" | head -n1 | sed 's/"/\\"/g' || true)
line_policyd_delegated_rng_allow=$(grep -aFn "policyd: delegated rng allow" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
line_policyd_delegated_rng_deny=$(grep -aFn "policyd: delegated rng deny" "$UART_LOG" | head -n1 | cut -d: -f1 || echo 0)
if [[ -z "$first_policyd_delegated_rng_sender_sid" ]]; then first_policyd_delegated_rng_sender_sid="<none>"; fi
if [[ -z "$first_policyd_mmio_net" ]]; then first_policyd_mmio_net="<none>"; fi
if [[ -z "$first_policyd_mmio_rng" ]]; then first_policyd_mmio_rng="<none>"; fi
if [[ -z "$first_policyd_mmio_blk" ]]; then first_policyd_mmio_blk="<none>"; fi

agent_debug_log "$RUN_ID" "N5" "scripts/qemu-test.sh:diag-selftest-checkpoints" "selftest checkpoint progression and explicit fail labels" \
  "{\"line_cp0\":$line_cp0,\"line_cp1\":$line_cp1,\"line_cp2\":$line_cp2,\"line_cp3\":$line_cp3,\"line_cp4\":$line_cp4,\"line_fail_resolve_keystored\":$line_fail_resolve_keystored,\"line_fail_route_samgrd\":$line_fail_route_samgrd,\"line_fail_route_policyd\":$line_fail_route_policyd,\"line_fail_route_bundlemgrd\":$line_fail_route_bundlemgrd,\"line_fail_route_updated\":$line_fail_route_updated}"

agent_debug_log "$RUN_ID" "N6" "scripts/qemu-test.sh:diag-execd-deny-class" "execd deny class and mismatch detail" \
  "{\"line_execd_spawn_denied_id_mismatch\":$line_execd_spawn_denied_id_mismatch,\"line_execd_spawn_denied_policy\":$line_execd_spawn_denied_policy,\"count_execd_spawn_id_mismatch_detail\":$count_execd_spawn_id_mismatch_detail,\"first_execd_spawn_id_mismatch_detail\":\"$first_execd_spawn_id_mismatch_detail\"}"

agent_debug_log "$RUN_ID" "N7" "scripts/qemu-test.sh:diag-policyd-mmio-cap-check" "policyd mmio check-cap decisions for grant subjects" \
  "{\"line_policyd_mmio_net\":$line_policyd_mmio_net,\"line_policyd_mmio_rng\":$line_policyd_mmio_rng,\"line_policyd_mmio_blk\":$line_policyd_mmio_blk,\"first_policyd_mmio_net\":\"$first_policyd_mmio_net\",\"first_policyd_mmio_rng\":\"$first_policyd_mmio_rng\",\"first_policyd_mmio_blk\":\"$first_policyd_mmio_blk\"}"

agent_debug_log "$RUN_ID" "N8" "scripts/qemu-test.sh:diag-rngd-policy-subject" "rngd caller SID class and delegated policy result" \
  "{\"line_rng_sender_sid_canonical\":$line_rng_sender_sid_canonical,\"line_rng_sender_sid_alt\":$line_rng_sender_sid_alt,\"line_rng_sender_sid_other\":$line_rng_sender_sid_other,\"line_rng_policy_allow\":$line_rng_policy_allow,\"line_rng_policy_deny\":$line_rng_policy_deny}"

agent_debug_log "$RUN_ID" "N9" "scripts/qemu-test.sh:diag-policyd-rng-delegated" "policyd delegated rng sender class and decision" \
  "{\"line_policyd_delegated_rng_sender_canonical\":$line_policyd_delegated_rng_sender_canonical,\"line_policyd_delegated_rng_sender_other\":$line_policyd_delegated_rng_sender_other,\"first_policyd_delegated_rng_sender_sid\":\"$first_policyd_delegated_rng_sender_sid\",\"line_policyd_delegated_rng_allow\":$line_policyd_delegated_rng_allow,\"line_policyd_delegated_rng_deny\":$line_policyd_delegated_rng_deny}"
# #endregion agent log

# Require os-lite userspace init markers; kernel fallback no longer accepted
if ! grep -aFq "init: start" "$UART_LOG"; then
  echo "[error] os-lite init markers not found (init: start); userspace bring-up required" >&2
  exit 1
fi

missing=0
# --- UART verification via expected_sequence (manifest-verified via pm_mirror_check pre-run) ---
missing_marker=""
missing_pos=-1
metrics_markers_required=0
if grep -aFq "init: start metricsd" "$UART_LOG" || grep -aFq "metricsd: ready" "$UART_LOG"; then
  metrics_markers_required=1
fi
for marker in "${expected_sequence[@]}"; do
  missing_pos=$((missing_pos + 1))
  if ! grep -aFq "$marker" "$UART_LOG"; then
    if [[ "$metrics_markers_required" -eq 0 ]]; then
      case "$marker" in
        "init: start metricsd"|"init: up metricsd"|"metricsd: ready"|"metricsd: mm snapshot ok ("|\
        "metricsd: reject invalid_args"|"metricsd: reject over_limit"|"metricsd: reject rate_limited"|\
        "SELFTEST: metrics security rejects ok"|"SELFTEST: metrics counters ok"|\
        "SELFTEST: metrics gauges ok"|"SELFTEST: metrics histograms ok"|\
        "SELFTEST: tracing spans ok"|"SELFTEST: metrics retention ok")
          continue
          ;;
      esac
    fi
    missing=1
    missing_marker="$marker"
    break
  fi
done
if [[ "$missing" -ne 0 ]]; then
  failed_phase="unknown"
  # Map missing marker position to the earliest phase whose end marker would include it.
  for phase in "${PHASES[@]}"; do
    end_marker="${PHASE_END_MARKER[$phase]:-}"
    if [[ -z "$end_marker" ]]; then
      continue
    fi
    end_idx=$(find_marker_index "$end_marker" "${expected_sequence[@]}" || true)
    if [[ -n "$end_idx" && "$missing_pos" -le "$end_idx" ]]; then
      failed_phase="$phase"
      break
    fi
  done

  if [[ "$missing_marker" == *": ready" ]]; then
    svc="${missing_marker%%:*}"
    if grep -aFq "init: up $svc" "$UART_LOG"; then
      echo "[error] first_failed_phase=$failed_phase missing_marker='$missing_marker'" >&2
      echo "[error] Service up but not ready: missing '$missing_marker' after 'init: up $svc'" >&2
      print_uart_excerpt "${PHASE_START_MARKER[$failed_phase]:-}" "${expected_sequence[$((missing_pos - 1))]:-}"
      exit 1
    fi
  fi
  echo "[error] first_failed_phase=$failed_phase missing_marker='$missing_marker'" >&2
  echo "[error] Missing UART marker: $missing_marker" >&2
  print_uart_excerpt "${PHASE_START_MARKER[$failed_phase]:-}" "${expected_sequence[$((missing_pos - 1))]:-}"
  exit 1
fi

# Optional deterministic DHCP proof:
# - By default, QEMU smoke tests validate "network stack configured" via `net: smoltcp iface up`
#   and do NOT require slirp/usernet DHCP to be present (which can vary across environments).
# - When REQUIRE_QEMU_DHCP=1, the run must have a DHCP lease (RFC-0105 §2: there is no fallback
#   by deadline any more — a static address is a declared os2vm profile, never a DHCP stand-in)
#   and the selftest's own proofs over it: `SELFTEST: net ping ok`, `SELFTEST: net udp dns ok`.
#
# If you want strict enforcement (ICMP as well), use REQUIRE_QEMU_DHCP_STRICT=1.
REQUIRE_QEMU_DHCP_STRICT=${REQUIRE_QEMU_DHCP_STRICT:-0}
REQUIRE_QEMU_DHCP=${REQUIRE_QEMU_DHCP:-0}
if [[ "$REQUIRE_QEMU_DHCP" == "1" ]]; then
  dhcp_bound_seen=false
  static_profile_seen=false
  dns_ok_seen=false
  dns_fail_seen=false
  if grep -aFq "net: dhcp bound" "$UART_LOG"; then
    dhcp_bound_seen=true
  fi
  if grep -aFq "net: static address" "$UART_LOG"; then
    static_profile_seen=true
  fi
  if grep -aFq "SELFTEST: net udp dns ok" "$UART_LOG"; then
    dns_ok_seen=true
  fi
  if grep -aFq "SELFTEST: net udp dns FAIL" "$UART_LOG"; then
    dns_fail_seen=true
  fi
  # #region agent log (DHCP gate determinism / fake-green guard)
  agent_debug_log "$RUN_ID" "DNS_GATE" "scripts/qemu-test.sh:dhcp-gate" "dhcp gate marker state snapshot" \
    "{\"dhcp_bound\":$dhcp_bound_seen,\"static_profile\":$static_profile_seen,\"dns_ok\":$dns_ok_seen,\"dns_fail\":$dns_fail_seen,\"require_dhcp_strict\":$REQUIRE_QEMU_DHCP_STRICT}"
  # #endregion
  if [[ "$dhcp_bound_seen" == "true" && "$static_profile_seen" == "true" ]]; then
    echo "[error] first_failed_phase=mmio missing_marker='address-state-exclusive'" >&2
    echo "[error] Contradictory address markers: both a DHCP lease and a static profile in one run" >&2
    print_uart_excerpt "${PHASE_START_MARKER[mmio]}" "SELFTEST: net iface ok"
    exit 1
  fi
  if [[ "$dhcp_bound_seen" == "true" ]]; then
    if [[ "$dns_ok_seen" == "true" && "$dns_fail_seen" == "true" ]]; then
      echo "[error] first_failed_phase=net missing_marker='dns-proof-exclusive'" >&2
      echo "[error] DNS proof printed both ok and FAIL (fake-green guard tripped)" >&2
      print_uart_excerpt "SELFTEST: net udp dns FAIL" "SELFTEST: net ping ok"
      exit 1
    fi
     for m in \
       "SELFTEST: net ping ok" \
       "SELFTEST: net udp dns ok" \
       "SELFTEST: walltime net ok"; do
       if ! grep -aFq "$m" "$UART_LOG"; then
         echo "[error] first_failed_phase=mmio missing_marker='$m'" >&2
         echo "[error] Missing UART marker (REQUIRE_QEMU_DHCP=1): $m" >&2
         print_uart_excerpt "${PHASE_START_MARKER[mmio]}" "SELFTEST: net iface ok"
         exit 1
       fi
     done
     # RFC-0131: network time came from the lane's own server, not from the internet.
     lab_answered=$(grep -o '"answered":[0-9]*' "$(dirname "$UART_LOG")/lab-sntp.json" 2>/dev/null | cut -d: -f2)
     if [[ "${lab_answered:-0}" -lt 1 ]]; then
       echo "[error] first_failed_phase=net missing_marker='lab sntp answered'" >&2
       echo "[error] SELFTEST: walltime net ok without an answer from nx lab sntp (lab-sntp.json)" >&2
       exit 1
     fi
     # RFC-0129 / ADR-0112 (TASK-0194 P2): fetchd fetched from the lane's lab server once per
     # leaf key type and refused four certificates, each by its own label; the image carries
     # the lab's trust set (one root, seven pinned hosts).
     for m in \
       "fetchd: trust loaded (roots=1 pins=7)" \
       "SELFTEST: tls fetch ecdsa ok" \
       "SELFTEST: tls fetch ed25519 ok" \
       "SELFTEST: tls fetch rsa ok" \
       "SELFTEST: tls reject bad_chain ok" \
       "SELFTEST: tls reject name_mismatch ok" \
       "SELFTEST: tls reject expired ok" \
       "SELFTEST: tls reject unpinned ok"; do
       if ! grep -aFq "$m" "$UART_LOG"; then
         echo "[error] first_failed_phase=net missing_marker='$m'" >&2
         echo "[error] Missing UART marker (REQUIRE_QEMU_DHCP=1): $m" >&2
         grep -aE "^fetchd: |SELFTEST: tls " "$UART_LOG" | tail -20 >&2 || true
         echo "[error] lab server: $(cat "$(dirname "$UART_LOG")/lab-tls.json" 2>/dev/null || echo 'no lab-tls.json')" >&2
         exit 1
       fi
     done
     # The server's own count: exactly the three fetches completed a handshake and sent a
     # request — a refused certificate ends before any request byte, and nothing else asked.
     lab_tls_json="$(cat "$(dirname "$UART_LOG")/lab-tls.json" 2>/dev/null || true)"
     lab_tls_requests=$(grep -o '"requests":[0-9]*' <<<"$lab_tls_json" | cut -d: -f2)
     lab_tls_ok=$(grep -o '"handshakes_ok":[0-9]*' <<<"$lab_tls_json" | cut -d: -f2)
     if [[ "${lab_tls_requests:-0}" -ne 3 || "${lab_tls_ok:-0}" -ne 3 ]]; then
       echo "[error] first_failed_phase=net missing_marker='lab tls served exactly the three fetches'" >&2
       echo "[error] nx lab tls counted requests=${lab_tls_requests:-none} handshakes_ok=${lab_tls_ok:-none}, want 3 and 3 (lab-tls.json: ${lab_tls_json:-missing})" >&2
       if [[ -z "$lab_tls_json" ]]; then
         echo "[error] no summary: the lane's lab server never served a connection — another process on port 8443 answered the device (ss -ltn | grep 8443)" >&2
       fi
       exit 1
     fi
     # No fetchd line names a host, an address or a URL.
     if grep -aE "^fetchd: " "$UART_LOG" | grep -aEq "lab\.test|https?:|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+"; then
       echo "[error] first_failed_phase=net missing_marker='fetchd lines carry no host, address or URL'" >&2
       grep -aE "^fetchd: " "$UART_LOG" | grep -aE "lab\.test|https?:|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+" | head -3 >&2
       exit 1
     fi
     # ICMP ping is only mandatory under strict DHCP (slirp+icount can drop ICMP)
     if [[ "$REQUIRE_QEMU_DHCP_STRICT" == "1" ]]; then
       if ! grep -aFq "SELFTEST: icmp ping ok" "$UART_LOG"; then
         echo "[error] first_failed_phase=mmio missing_marker='SELFTEST: icmp ping ok'" >&2
         echo "[error] Missing UART marker (REQUIRE_QEMU_DHCP_STRICT=1): SELFTEST: icmp ping ok" >&2
         print_uart_excerpt "${PHASE_START_MARKER[mmio]}" "SELFTEST: net iface ok"
         exit 1
       fi
     fi
  else
    if [[ "$REQUIRE_QEMU_DHCP_STRICT" == "1" ]]; then
      echo "[error] first_failed_phase=mmio missing_marker='net: dhcp bound'" >&2
      echo "[error] Missing UART marker (REQUIRE_QEMU_DHCP_STRICT=1): net: dhcp bound" >&2
      print_uart_excerpt "${PHASE_START_MARKER[mmio]}" "SELFTEST: net iface ok"
      exit 1
    fi
    # No fallback by deadline exists (RFC-0105 §2): without a lease the DHCP proof is missing.
    echo "[error] first_failed_phase=mmio missing_marker='net: dhcp bound'" >&2
    echo "[error] Missing UART marker (REQUIRE_QEMU_DHCP=1): net: dhcp bound" >&2
    print_uart_excerpt "${PHASE_START_MARKER[mmio]}" "SELFTEST: net iface ok"
    exit 1
  fi
fi

# #region agent log (post-run summary; Slice B)
{
  dhcp_bound=false
  static_profile=false
  if grep -aFq "net: dhcp bound" "$UART_LOG"; then dhcp_bound=true; fi
  if grep -aFq "net: static address" "$UART_LOG"; then static_profile=true; fi
  # Sanitize missing_marker for JSON (avoid quotes/newlines).
  mm=${missing_marker//$'\"'/"'"}
  mm=${mm//$'\n'/ }
  agent_debug_log "$RUN_ID" "A" "scripts/qemu-test.sh:post-run" "qemu smoke uart summary" \
    "{\"exit_code\":$qemu_status,\"dhcp_bound\":$dhcp_bound,\"static_profile\":$static_profile,\"first_failed_phase\":\"${failed_phase:-}\",\"missing_marker\":\"$mm\"}"
}
# #endregion agent log

# Optional DSoftBus E2E proof:
# - Default QEMU smoke does not require cross-node DSoftBus behavior (that proof is covered by
#   the dedicated 2-VM harness: `just os2vm` / `tools/os2vm.sh`).
# - When REQUIRE_DSOFTBUS=1, enforce the DSoftBus marker ladder.
REQUIRE_DSOFTBUS=${REQUIRE_DSOFTBUS:-0}
REQUIRE_DSOFTBUS_REMOTE_PKGFS=${REQUIRE_DSOFTBUS_REMOTE_PKGFS:-0}
REQUIRE_DSOFTBUS_REMOTE_STATEFS=${REQUIRE_DSOFTBUS_REMOTE_STATEFS:-0}
if [[ "$REQUIRE_DSOFTBUS" == "1" ]]; then
  for m in \
    "dsoftbusd: discovery up (udp loopback)" \
    "dsoftbusd: discovery announce sent" \
    "dsoftbusd: discovery peer found device=local" \
    "dsoftbusd: os transport up (udp+tcp)" \
    "dsoftbusd: transport selected quic" \
    "dsoftbusd: session connect peer=node-b" \
    "dsoftbusd: identity bound peer=node-b" \
    "dsoftbusd: dual-node session ok" \
    "dsoftbusd: ready" \
    "init: up dsoftbusd" \
    "dsoftbusd: auth ok" \
    "dsoftbusd: os session ok" \
    "SELFTEST: quic session ok" \
    "dsoftbus:mux session up" \
    "dsoftbus:mux data ok" \
    "SELFTEST: mux pri control ok" \
    "SELFTEST: mux bulk ok" \
    "SELFTEST: mux backpressure ok" \
    "SELFTEST: dsoftbus os connect ok" \
    "SELFTEST: dsoftbus ping ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=routing missing_marker='$m'" >&2
      echo "[error] Missing UART marker (REQUIRE_DSOFTBUS=1): $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[routing]}" "netstackd: facade up"
      exit 1
    fi
  done
  if grep -aFq "dsoftbusd: transport selected tcp" "$UART_LOG"; then
    echo "[error] first_failed_phase=routing unexpected_marker='dsoftbusd: transport selected tcp'" >&2
    echo "[error] Unexpected fallback marker while QUIC session path is required: dsoftbusd: transport selected tcp" >&2
    print_uart_excerpt "${PHASE_START_MARKER[routing]}" "dsoftbusd: ready"
    exit 1
  fi
  if grep -aFq "dsoftbus: quic os disabled (fallback tcp)" "$UART_LOG"; then
    echo "[error] first_failed_phase=routing unexpected_marker='dsoftbus: quic os disabled (fallback tcp)'" >&2
    echo "[error] Unexpected fallback marker while QUIC session path is required: dsoftbus: quic os disabled (fallback tcp)" >&2
    print_uart_excerpt "${PHASE_START_MARKER[routing]}" "dsoftbusd: ready"
    exit 1
  fi
  if grep -aFq "SELFTEST: quic fallback ok" "$UART_LOG"; then
    echo "[error] first_failed_phase=routing unexpected_marker='SELFTEST: quic fallback ok'" >&2
    echo "[error] Unexpected fallback selftest marker while QUIC session path is required: SELFTEST: quic fallback ok" >&2
    print_uart_excerpt "${PHASE_START_MARKER[routing]}" "dsoftbusd: ready"
    exit 1
  fi
  if [[ "$REQUIRE_DSOFTBUS_REMOTE_PKGFS" == "1" ]]; then
    if grep -aFq "dsoftbusd: cross-vm session ok" "$UART_LOG"; then
      for m in \
        "dsoftbusd: remote packagefs served" \
        "SELFTEST: remote pkgfs stat ok" \
        "SELFTEST: remote pkgfs open ok" \
        "SELFTEST: remote pkgfs read step ok" \
        "SELFTEST: remote pkgfs close ok" \
        "SELFTEST: remote pkgfs read ok"; do
        if ! grep -aFq "$m" "$UART_LOG"; then
          echo "[error] first_failed_phase=routing missing_marker='$m'" >&2
          echo "[error] Missing UART marker (REQUIRE_DSOFTBUS_REMOTE_PKGFS=1): $m" >&2
          print_uart_excerpt "${PHASE_START_MARKER[routing]}" "SELFTEST: remote query ok"
          exit 1
        fi
      done
    else
      echo "[info] REQUIRE_DSOFTBUS_REMOTE_PKGFS=1 but cross-vm session marker is absent; remote packagefs gate is not applicable in single-VM runs" >&2
    fi
  fi
  if [[ "$REQUIRE_DSOFTBUS_REMOTE_STATEFS" == "1" ]]; then
    if grep -aFq "dsoftbusd: cross-vm session ok" "$UART_LOG"; then
      for m in \
        "dsoftbusd: remote statefs served" \
        "SELFTEST: remote statefs rw ok"; do
        if ! grep -aFq "$m" "$UART_LOG"; then
          echo "[error] first_failed_phase=routing missing_marker='$m'" >&2
          echo "[error] Missing UART marker (REQUIRE_DSOFTBUS_REMOTE_STATEFS=1): $m" >&2
          print_uart_excerpt "${PHASE_START_MARKER[routing]}" "SELFTEST: remote query ok"
          exit 1
        fi
      done
    else
      echo "[info] REQUIRE_DSOFTBUS_REMOTE_STATEFS=1 but cross-vm session marker is absent; remote statefs gate is not applicable in single-VM runs" >&2
    fi
  fi
fi

# TASK-0055 UI fake-green guard: UI selftest markers summarize checked
# `windowd` present state and must not appear without their prerequisites.
if grep -aFq "SELFTEST: ui launcher present ok" "$UART_LOG"; then
  for m in \
    "windowd: ready (w=${QEMU_GPU_XRES:-1280}, h=${QEMU_GPU_YRES:-800}, hz=120)" \
    "windowd: systemui loaded (profile=desktop)" \
    "windowd: present ok (seq=1 dmg=1)" \
    "launcher: first frame ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] UI selftest marker appeared before required checked present state: $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: sandbox deny ok"
      exit 1
    fi
  done
fi
# TASK-0025 fake-green guard: once statefsd reports envelope hardening on, the
# three hardening selftests must complete ok (the proof-manifest phase walker
# counts FAIL variants as "marker seen", so enforce the ok/FAIL split here).
if grep -aFq "statefsd: write hardening on (auth-envelope)" "$UART_LOG"; then
  for m in \
    "SELFTEST: statefs auth put ok" \
    "SELFTEST: statefs tamper deny ok" \
    "SELFTEST: statefs rollback deny ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] statefs hardening active but selftest marker missing: $m" >&2
      print_uart_excerpt "statefsd: write hardening on (auth-envelope)" "SELFTEST: statefs persist ok"
      exit 1
    fi
  done
  for m in \
    "SELFTEST: statefs auth put FAIL" \
    "SELFTEST: statefs tamper deny FAIL" \
    "SELFTEST: statefs rollback deny FAIL"; do
    if grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='${m% FAIL} ok'" >&2
      echo "[error] statefs hardening selftest emitted failure marker: $m" >&2
      print_uart_excerpt "statefsd: write hardening on (auth-envelope)" "SELFTEST: statefs persist ok"
      exit 1
    fi
  done
fi
# TASK-0026 fake-green guard: once statefsd reports journal v2 mounted, the
# 2PC/compaction selftests must complete ok and one honest cold-boot verdict
# must appear ("seeded" on a fresh image; "persist ok" only ever on a second
# boot against a preserved image). FAIL variants and a failed compaction
# reopen-verify are fatal (the proof-manifest phase walker counts FAIL
# variants as "marker seen", so enforce the ok/FAIL split here).
if grep -aFq "statefsd: journal v2 mounted (2PC)" "$UART_LOG"; then
  for m in \
    "SELFTEST: statefs v2 crash-atomic ok" \
    "statefsd: compaction done (gen=" \
    "SELFTEST: statefs v2 compact ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] statefs journal v2 active but selftest marker missing: $m" >&2
      print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs rollback deny ok"
      exit 1
    fi
  done
  if ! grep -aFq "SELFTEST: statefs cold-boot persist ok" "$UART_LOG" \
     && ! grep -aFq "SELFTEST: statefs cold-boot seeded" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='SELFTEST: statefs cold-boot persist ok'" >&2
    echo "[error] statefs journal v2 active but no cold-boot verdict (seeded|persist ok) appeared" >&2
    print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs v2 compact ok"
    exit 1
  fi
  # Cold-boot lane (REQUIRE_STATEFS_COLD_BOOT=1, run with NEXUS_KEEP_BLK=1
  # against an image a prior boot seeded): the sentinel must be PRESENT —
  # "seeded" on this lane means persistence silently failed.
  if [[ "${REQUIRE_STATEFS_COLD_BOOT:-0}" == "1" ]] \
     && ! grep -aFq "SELFTEST: statefs cold-boot persist ok" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='SELFTEST: statefs cold-boot persist ok'" >&2
    echo "[error] cold-boot lane: preserved-image boot did not replay the sentinel" >&2
    print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs v2 compact ok"
    exit 1
  fi
  # TASK-0049C: on the preserved-image boot logd's spill attach must have
  # loaded last boot's evidence ring (loaded=0x00 on a keep-blk lane means
  # persistence silently failed).
  if [[ "${REQUIRE_STATEFS_COLD_BOOT:-0}" == "1" ]] \
     && ! grep -aqE "logd: evidence persist on \(loaded=0x0*[1-9a-f]" "$UART_LOG"; then
    echo "[error] first_failed_phase=logd missing_marker='logd: evidence persist on (loaded>0)'" >&2
    echo "[error] cold-boot lane: no evidence records survived the reboot" >&2
    grep -a "logd: evidence persist on" "$UART_LOG" | head -n 4 >&2
    exit 1
  fi
  # TASK-0049B PR-B3c: on the preserved-image boot the prior boot's restart
  # counters must be visible again (baseline > 0 → persist marker).
  if [[ "${REQUIRE_STATEFS_COLD_BOOT:-0}" == "1" ]] \
     && ! grep -aFq "SELFTEST: crash-loop persist ok" "$UART_LOG"; then
    echo "[error] first_failed_phase=end missing_marker='SELFTEST: crash-loop persist ok'" >&2
    echo "[error] cold-boot lane: restart counters did not survive the reboot" >&2
    grep -a "init: supervision persist\|SELFTEST: crash-loop" "$UART_LOG" | head -n 8 >&2
    exit 1
  fi
  for m in \
    "SELFTEST: statefs v2 crash-atomic FAIL" \
    "SELFTEST: statefs v2 compact FAIL" \
    "SELFTEST: statefs cold-boot persist FAIL" \
    "statefsd: compaction verify failed"; do
    if grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] statefs journal v2 selftest emitted failure signature: $m" >&2
      print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs v2 compact ok"
      exit 1
    fi
  done
fi
# RFC-0139 / TASK-0134: a damaged block. The damage lane (`just ci-os-statefs-damage`) destroys the
# first superblock copy and one snapshot block between two boots: the second one must find both,
# prove that nothing is missing (exact=1) and heal. No other lane damages a disk, so there every
# line about damage is red.
if [[ "${REQUIRE_STATEFS_DAMAGE:-0}" == "1" ]]; then
  if ! grep -aqE "statefsd: damage found \(.* exact=1 sb=primary\)" "$UART_LOG" \
     || ! grep -aFq "statefsd: damage healed (gen=" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='statefsd: damage healed (gen='" >&2
    echo "[error] damage lane: the damaged blocks were not found and healed without a loss" >&2
    grep -aE "statefsd: (damage|store|absence|compaction|virtio)" "$UART_LOG" | head -n 12 >&2
    exit 1
  fi
else
  if grep -aFq "statefsd: damage found (" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='statefsd: damage found ('" >&2
    echo "[error] statefsd found damage on a disk no lane damaged" >&2
    grep -aE "statefsd: (damage|store|absence|compaction|virtio)" "$UART_LOG" | head -n 12 >&2
    exit 1
  fi
fi
# A store that could not be healed or written, or that lost a key somebody asks for, is red in
# every lane. "not mounted" is an honest answer to who asks before the disk is there, never after
# (a log may hold more than one boot: each start of statefsd begins anew).
for m in \
  "statefsd: damage not healed" \
  "statefsd: store not written (writes refused)" \
  "statefsd: absence refused (damaged)"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
    echo "[error] statefsd emitted failure signature: $m" >&2
    exit 1
  fi
done
if grep -aF -e "statefsd: ready" -e "statefsd: virtio upgrade ok" \
     -e "statefsd: absence refused (not mounted)" "$UART_LOG" \
   | awk '/ready/ { up = 0 } /upgrade ok/ { up = 1 } /refused/ && up { late = 1 } END { exit !late }'; then
  echo "[error] first_failed_phase=bringup missing_marker='statefsd: absence refused (not mounted)'" >&2
  echo "[error] statefsd called its store not mounted after the disk was there" >&2
  exit 1
fi
# TASK-0027 fake-green guard: the `encryption on` marker (emitted only after
# statefsd's in-process AEAD self-check) and the roundtrip selftest must
# agree in both directions; the loud failure signatures are fatal.
if grep -aFq "statefsd: encryption on (xchacha20poly1305)" "$UART_LOG" \
   && ! grep -aFq "SELFTEST: statefs enc roundtrip ok" "$UART_LOG"; then
  echo "[error] first_failed_phase=bringup missing_marker='SELFTEST: statefs enc roundtrip ok'" >&2
  echo "[error] statefs encryption on but the roundtrip selftest did not pass" >&2
  print_uart_excerpt "statefsd: encryption on (xchacha20poly1305)" "SELFTEST: statefs v2 compact ok"
  exit 1
fi
if grep -aFq "SELFTEST: statefs enc roundtrip ok" "$UART_LOG" \
   && ! grep -aFq "statefsd: encryption on (xchacha20poly1305)" "$UART_LOG"; then
  echo "[error] first_failed_phase=bringup missing_marker='statefsd: encryption on (xchacha20poly1305)'" >&2
  echo "[error] statefs enc roundtrip claimed ok without the encryption-on marker (fake green)" >&2
  print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs v2 compact ok"
  exit 1
fi
# TASK-0049B supervision guard (PR-B3b form): every announced NON-CLEAN
# service death must be PAIRED with a supervised restart or an announced
# crash-loop block — an unpaired death means the rest of the ladder ran
# against a corpse; an unpaired restart line would be fake green. Clean
# exits rest by policy (RFC-0087 §2, EngineDecision::Rest): run-to-
# completion fixtures like touchd legitimately exit 0 once a hart has idle
# time for them (SMP=2 MTTCG), and pairing those would demand restarts the
# supervision SSOT forbids. (The restart E2E proof kills pinched once per
# storm round on purpose; the fault-probe injector's cap line is excluded
# because its deaths are never announced as service-exit lines.)
svc_deaths=$(grep -aEc "init: service exit name=[^ ]+ reason=(error|fault|killed|unknown)" "$UART_LOG" || true)
svc_restarts=$(grep -ac "init: service restarted name=" "$UART_LOG" || true)
svc_blocked=$(grep -a "init: crash-loop blocked svc=" "$UART_LOG" | grep -vc "svc=fault-probe" || true)
if [[ "${svc_deaths:-0}" -ne $(( ${svc_restarts:-0} + ${svc_blocked:-0} )) ]]; then
  echo "[error] first_failed_phase=bringup missing_marker='init: service restarted name='" >&2
  echo "[error] non-clean service deaths ($svc_deaths) != supervised restarts ($svc_restarts) + crash-loop blocks ($svc_blocked) in a proof boot" >&2
  grep -a "init: service exit name=\|init: service restarted name=\|init: crash-loop blocked svc=\|init: FAIL" "$UART_LOG" | head -n 8 >&2
  exit 1
fi
# TASK-0049B PR-B3c: restart-counter truth is fatal in both directions — a
# count mismatch means init lost bumps (or the selftest read a stale value),
# and a persist FAIL means the supervisor silently forgot its history.
for m in \
  "SELFTEST: service restart FAIL" \
  "SELFTEST: crash-loop count FAIL" \
  "init: FAIL supervision persist"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=end missing_marker='$m'" >&2
    echo "[error] supervision restart/persistence emitted failure signature: $m" >&2
    grep -a "init: service exit name=\|init: service restarted name=\|init: supervision persist\|SELFTEST: crash-loop\|SELFTEST: service restart" "$UART_LOG" | head -n 12 >&2
    exit 1
  fi
done
# TASK-0330 P10: execd repeats its exit storm when the system's counts moved under it — on the
# board, where somebody may open an app meanwhile. Nobody does here: the first storm is judged.
if grep -aFq "execd: exit storm again (" "$UART_LOG"; then
  echo "[error] first_failed_phase=exec missing_marker='SELFTEST: exit storm ok (procs='" >&2
  echo "[error] the exit storm left something behind and was run again" >&2
  grep -a "exit storm" "$UART_LOG" | head -n 6 >&2
  exit 1
fi
# Every marker of the ladder came, and the scenario still broke off: the steps behind the break were
# never driven (`many-apps` stayed green until 2026-12-28 with its scenario stuck at the 32nd launch).
if [[ -n "$scenario_unfinished" ]]; then
  echo "[error] first_failed_phase=end missing_marker='scenario complete' ($scenario_unfinished)" >&2
  exit 1
fi
# TASK-0111 P0 (ADR-0118): the memory limit. The heap probe is nameless (sid=0x0) and refused on
# purpose; any named process at its limit is an app or a service the rule gives too little — or
# one that leaks. The 1 GiB lane also proves the growth past the old 64 MiB region.
if grep -aF "KINIT: mm limit (" "$UART_LOG" | grep -aFvq " sid=0x0 "; then
  echo "[error] first_failed_phase=end missing_marker='KINIT: mm limit (sid=0x0)'" >&2
  echo "[error] a process that is not the heap probe ran into its memory limit:" >&2
  grep -aF "KINIT: mm limit (" "$UART_LOG" | grep -aFv " sid=0x0 " | head -n 6 >&2
  exit 1
fi
if [[ "$PROFILE" == "many-apps" ]] && ! grep -aFq "SELFTEST: heap grow 256m ok (" "$UART_LOG"; then
  echo "[error] first_failed_phase=exec missing_marker='SELFTEST: heap grow 256m ok ('" >&2
  grep -a "SELFTEST: heap \|alloc-fail svc=" "$UART_LOG" | head -n 6 >&2
  exit 1
fi
# TASK-0051B guards: a degraded container write in a proof boot means the
# canonical at-rest artifact path is broken (the .nmd fallback kept the
# evidence, but the claim ".nxcd is THE artifact" would be fake green); a
# crash-artifact FAIL means the .nxcd never landed or the intermediate
# survived its deletion.
for m in \
  "crash: container write degraded" \
  "SELFTEST: crash artifact FAIL" \
  "SELFTEST: crash redaction FAIL" \
  "SELFTEST: nxra require FAIL" \
  "SELFTEST: nxra accept FAIL" \
  "SELFTEST: nxra replay deny FAIL"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=exec missing_marker='$m'" >&2
    echo "[error] crash-evidence-at-rest emitted failure signature: $m" >&2
    grep -a "crash: \|SELFTEST: crash artifact\|execd: minidump written" "$UART_LOG" | head -n 12 >&2
    exit 1
  fi
done
# TASK-0289 A4 guards: loader failure signatures are fatal in EVERY clean
# lane. A PANIC means the boot chain died (reset loop); a verify FAIL in a
# lane that stages no broken slot means the trust chain rejected bytes it
# must accept (or the disk went stale) — both are never survivable noise.
if grep -aFq "nxboot: PANIC" "$UART_LOG"; then
  echo "[error] first_failed_phase=bringup missing_marker='nxboot: jump slot=a'" >&2
  echo "[error] first-stage loader panicked (boot chain dead)" >&2
  grep -a "nxboot: " "$UART_LOG" | head -n 8 >&2
  exit 1
fi
if [[ "${PROFILE:-full}" == "ota-tamper" || "${PROFILE:-full}" == "ota-downgrade" ]]; then
  # Backstop lanes expect EXACTLY the slot-b reject in their sequence; a
  # slot-a FAIL still means the trust chain broke and stays fatal.
  if grep -aFq "nxboot: verify FAIL (slot=a" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='nxboot: verify ok'" >&2
    echo "[error] loader rejected the CLEAN slot in a backstop lane" >&2
    grep -a "nxboot: " "$UART_LOG" | head -n 8 >&2
    exit 1
  fi
elif grep -aFq "nxboot: verify FAIL" "$UART_LOG"; then
  echo "[error] first_failed_phase=bringup missing_marker='nxboot: verify ok'" >&2
  echo "[error] loader rejected a slot in a clean lane (trust chain or stale disk)" >&2
  grep -a "nxboot: " "$UART_LOG" | head -n 8 >&2
  exit 1
fi
# TASK-0315 guard: the partition gate failing open (or the probe dying)
# would silently hand any sender the state partition.
if grep -aFq "SELFTEST: blk cross-partition deny FAIL" "$UART_LOG"; then
  echo "[error] first_failed_phase=bringup missing_marker='SELFTEST: blk cross-partition deny ok'" >&2
  echo "[error] block-plane partition gate not enforced" >&2
  grep -a "blkd: \|SELFTEST: blk" "$UART_LOG" | head -n 8 >&2
  exit 1
fi
# TASK-0036-A guard: a quorum FAIL means health-commit v2 never completed
# (or committed without the full mask) — the OTA health claim would be
# fake green either way.
if [[ "${OTA_PHASE_GUARDS:-1}" == "1" ]] && grep -aFq "SELFTEST: bootctl quorum FAIL" "$UART_LOG"; then
  echo "[error] first_failed_phase=ota missing_marker='SELFTEST: bootctl quorum ok'" >&2
  echo "[error] health-commit quorum did not complete (or committed early)" >&2
  grep -a "bootctld: health quorum\|bootctld: commit deadline\|SELFTEST: ota health\|SELFTEST: bootctl quorum" "$UART_LOG" | head -n 8 >&2
  exit 1
fi
# TASK-0198 Phase 1 guard: the trust deny lane failing means the device
# publisher anchor is not enforced — every downstream OTA verify claim would
# be fake green (the pre-fix hole accepted any archive-supplied key).
if grep -aFq "SELFTEST: updates trust reject FAIL" "$UART_LOG"; then
  echo "[error] first_failed_phase=ota missing_marker='SELFTEST: updates trust reject ok'" >&2
  echo "[error] update trust anchor not enforced (self-signed archive was accepted)" >&2
  grep -a "updated: stage rejected\|updated: ready\|SELFTEST: updates trust" "$UART_LOG" | head -n 8 >&2
  exit 1
fi
# TASK-0050 PR-1 guards: the boot-state authority must come up against a
# readable record — "defaults" markers in a proof boot mean statefsd was
# unreachable (or the record rotted), which would fake-green every
# OTA/target claim downstream.
for m in \
  "bootctld: record unavailable (defaults)" \
  "bootctld: record corrupt (defaults)"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
    echo "[error] bootctld emitted failure signature: $m" >&2
    grep -a "bootctld:" "$UART_LOG" | head -n 6 >&2
    exit 1
  fi
done

# TASK-0050 PR-3 reset-lane guards: the proof is a REAL reboot — two boots
# in one uart stream, request on boot 1, ok strictly on boot 2 (sentinel).
if [[ "${REQUIRE_RESET_PROOF:-0}" == "1" ]]; then
  # TASK-0050 PR-5: the lane is a THREE-boot cycle now
  # (normal → recovery graph → normal). Substring counts on purpose: UART
  # lines may carry CR endings, which a `$` anchor silently refuses.
  ready_count=$(grep -ac "init: ready" "$UART_LOG" || true)
  if [[ "${ready_count:-0}" -lt 3 ]]; then
    echo "[error] first_failed_phase=bringup missing_marker='init: ready (three boots)'" >&2
    echo "[error] reset lane: expected THREE boots in one uart stream, saw $ready_count" >&2
    grep -a "SELFTEST: reset\|bootctld: reset\|stage graph" "$UART_LOG" | head -n 8 >&2
    exit 1
  fi
  for m in \
    "SELFTEST: reset request" \
    "bootctld: reset (reboot)" \
    "SELFTEST: reset ok" \
    "bootctld: target=normal next=recovery" \
    "init: next boot target=recovery" \
    "init: stage graph target=recovery" \
    "init: stage graph drivers skipped (recovery)" \
    "SELFTEST: recovery graph reached" \
    "SELFTEST: boot target roundtrip ok" \
    "SELFTEST: recovery cycle ok" \
    "statefsd: fsck repaired (n=1)" \
    "statefsd: fsck busy (open txns)" \
    "statefsd: fsck check ok (clean)" \
    "SELFTEST: recovery fsck ok" \
    "bootctld: commit blocked (target=recovery)" \
    "SELFTEST: recovery slot ok" \
    "SELFTEST: recovery ops deny ok" \
    "nxboot: rescue ok (seq=1 " \
    "nxboot: rescue ok (seq=2 "; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] reset lane: cycle chain marker missing" >&2
      grep -a "SELFTEST: reset\|SELFTEST: recovery\|bootctld: reset\|stage graph" "$UART_LOG" | head -n 8 >&2
      exit 1
    fi
  done
  # The recovery boot must NOT have resumed the display stack. Segment
  # check (counting is fragile — a full boot prints windowd: ready twice):
  # boot 2 spans the 2nd..3rd `init: ready`; no windowd line may fall there.
  r2=$(grep -an "init: ready" "$UART_LOG" | sed -n 2p | cut -d: -f1)
  r3=$(grep -an "init: ready" "$UART_LOG" | sed -n 3p | cut -d: -f1)
  if [[ -n "$r2" && -n "$r3" ]] \
     && sed -n "${r2},${r3}p" "$UART_LOG" | grep -aq "windowd: ready"; then
    echo "[error] first_failed_phase=bringup missing_marker='drivers suspended in recovery'" >&2
    echo "[error] reset lane: windowd came up INSIDE the recovery boot segment" >&2
    exit 1
  fi
fi
for m in \
  "SELFTEST: reset request FAIL" \
  "SELFTEST: boot target roundtrip FAIL" \
  "SELFTEST: recovery fsck FAIL" \
  "SELFTEST: recovery slot FAIL" \
  "SELFTEST: recovery ops deny FAIL" \
  "statefsd: fsck fail (unrecoverable)" \
  "bootctld: reset refused"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
    echo "[error] reset path emitted failure signature: $m" >&2
    grep -a "SELFTEST: reset\|bootctld: reset" "$UART_LOG" | head -n 6 >&2
    exit 1
  fi
done

# TASK-0049C evidence-journal guards: the persisted-scope proofs are fatal
# in both directions, and a proof boot that ran the logd phase must have
# attached the spill (the persist-on marker carries the honest count of
# records loaded FROM DISK). Degrade/spill-fail signatures are fatal on any
# profile (they cannot appear unless the spill path ran and broke).
if grep -aFq "SELFTEST: log query ok" "$UART_LOG" \
   && ! grep -aFq "logd: evidence persist on (loaded=0x" "$UART_LOG"; then
  echo "[error] first_failed_phase=logd missing_marker='logd: evidence persist on (loaded=0x'" >&2
  echo "[error] logd phase ran but the evidence spill never attached to statefsd" >&2
  grep -a "logd: evidence\|logd: degrade" "$UART_LOG" | head -n 6 >&2
  exit 1
fi
for m in \
  "SELFTEST: evidence query FAIL" \
  "SELFTEST: evidence budget FAIL" \
  "logd: degrade evidence volatile" \
  "logd: evidence spill fail (txn)"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=logd missing_marker='$m'" >&2
    echo "[error] persistent evidence journal emitted failure signature: $m" >&2
    grep -a "logd: evidence\|SELFTEST: evidence" "$UART_LOG" | head -n 8 >&2
    exit 1
  fi
done

# TASK-0049 / RFC-0087 exhaustion-is-an-event guard: a proof boot MUST
# upgrade statefs to virtio — a degrade marker means /state durability was
# silently RAM-only for the whole run, which would fake-green every
# persistence claim downstream (cold-boot lanes would catch it a run later;
# this catches it in the run that degraded).
if grep -aq "statefsd: degrade ram-backed" "$UART_LOG"; then
  m=$(grep -a "statefsd: degrade ram-backed" "$UART_LOG" | head -n1)
  echo "[error] first_failed_phase=bringup missing_marker='statefsd: virtio upgrade ok'" >&2
  echo "[error] statefs degraded to RAM-only in a proof boot: $m" >&2
  print_uart_excerpt "statefsd: ready" "SELFTEST: statefs put ok"
  exit 1
fi
for m in \
  "SELFTEST: statefs enc roundtrip FAIL" \
  "statefsd: enc self-check failed" \
  "statefsd: enc meta invalid"; do
  if grep -aFq "$m" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
    echo "[error] statefs record encryption emitted failure signature: $m" >&2
    print_uart_excerpt "statefsd: journal v2 mounted (2PC)" "SELFTEST: statefs v2 compact ok"
    exit 1
  fi
done
if grep -aFq "SELFTEST: ui resize ok" "$UART_LOG" && ! grep -aFq "SELFTEST: ui launcher present ok" "$UART_LOG"; then
  echo "[error] first_failed_phase=end missing_marker='SELFTEST: ui launcher present ok'" >&2
  echo "[error] UI resize marker appeared without launcher-present proof" >&2
  print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: sandbox deny ok"
  exit 1
fi

# Lanes that run WITHOUT a display/GPU device. Their guest still emits the UI
# summary markers, but never the scanout/visible prerequisites, so the display
# fake-green guards below must not run for them. ONE list, three consumers: the
# same predicate used to live as three hand-maintained `!=` chains, and adding
# the `smp1` lane to two of them but not the third turned the deterministic gate
# red with "GPU chain contract broken" on a headless boot (2026-07-25).
profile_has_display() {
  case "${PROFILE:-full}" in
    headless | statefs-damage | smp | smp1 | sdhci | usb | reset | dhcp | dhcp-strict | quic-required | os2vm | supply-chain) return 1 ;;
    *) return 0 ;;
  esac
}

# RFC-0098 C7 (TASK-0251 P1): the display mode is gpud's. Every display lane proves the chain
# with the lane's own request — gpud decides from the request it read in the tree, grants the
# mode with the framebuffer it owns, windowd builds on the grant, inputd asks windowd once.
# A default standing in anywhere along it (a lost request, a display-less windowd, an inputd
# that never asked) breaks the literal here.
if profile_has_display; then
  lane_mode="${QEMU_GPU_XRES:-1280}x${QEMU_GPU_YRES:-800}"
  for m in \
    "gpud: display mode ${lane_mode} (request)" \
    "gpud: framebuffer granted (${lane_mode})" \
    "windowd: display mode from gpud (${lane_mode})" \
    "inputd: display space from windowd (${lane_mode})"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] display-mode chain broken (RFC-0098 C7): gpud decides, windowd builds on the grant, inputd asks windowd" >&2
      exit 1
    fi
  done
  # TASK-0333 6e-4 (RFC-0100 §3): the framebuffer gpud lent the compositor is GPU memory charged
  # to its client — told to the one memory authority, which names it. Both sides, or the charge
  # was never made or never taken.
  for m in \
    "gpud: gpu memory charged (client=windowd" \
    "memd: gpu charge (client=windowd"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] GPU memory not charged to its client (RFC-0100 §3, 6e-4): gpud charges, memd takes it from gpud alone" >&2
      exit 1
    fi
  done
  # RFC-0095 (TASK-0068): the shown frame read back through the ONE readback — screencapd →
  # windowd's capture verb → gpud — is non-black on every visible lane's backend (GL, 2D).
  # (`display-gpu` has no visible backend: the harness never sees a desktop to read there.)
  if [[ "${PROFILE:-full}" != "display-gpu" ]]; then
    for m in \
      "screencapd: ready" \
      "SELFTEST: ui v7 screencap ok"; do
      if ! grep -aFq "$m" "$UART_LOG"; then
        echo "[error] first_failed_phase=end missing_marker='$m'" >&2
        echo "[error] screen capture readback broken (RFC-0095): screencapd → windowd → gpud" >&2
        exit 1
      fi
    done
  fi
fi

# TASK-0348 (RFC-0114, ADR-0092): an app's surface is a buffer gpud made for it — the app draws
# where the GPU reads and windowd composes by reference, copying no app row. Wherever an app
# surface was created (headless 2D, visible virgl, the board), the whole chain shows: gpud made
# the object for its owner, the app mapped it, a frame read it in place.
if grep -aFq "WINDOWD: desktop surface created" "$UART_LOG" \
  || grep -aFq "WINDOWD: surface created" "$UART_LOG"; then
  for m in \
    "gpud: surface alloc ok (" \
    "apphost: surface mapped (" \
    "windowd: compose copies=0 ("; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] zero-copy surface chain broken (RFC-0114): gpud allocates, the app maps, windowd composes by reference" >&2
      exit 1
    fi
  done
fi

# TASK-0055B fake-green guard (GPU-capable profiles): the guest marker summarizes a
# configured GPU scanout and must not appear without mode/present/handoff prerequisites.
# Only enforced for GPU-capable profiles (headless has no virtio-gpu device).
if profile_has_display; then
if grep -aFq "SELFTEST: ui v2 present ok" "$UART_LOG"; then
  for m in \
    "display: bootstrap on" \
    "display: mode ${QEMU_GPU_XRES:-1280}x${QEMU_GPU_YRES:-800} argb8888" \
    "windowd: present ok (seq=1 dmg=1)" \
    "windowd: fb handoff to gpud ok" \
    "gpud: scanout ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] CONTRACT VIOLATION: ui v2 present ok without '$m'" >&2
      echo "[error] GPU chain contract broken — display markers are false positives" >&2
      exit 1
    fi
  done
fi
fi

# TASK-0055C visible-present fake-green guard: the UI visible marker summarizes
# a configured visible backend, visible present, scanout, and SystemUI first frame.
# Skip for headless/display-gpu profiles which run UI phases without GPU scanout.
# (`display-gpu` HAS a GPU device but no visible backend, hence the extra term.)
if profile_has_display && [[ "${PROFILE:-full}" != "display-gpu" ]]; then
if grep -aFq "SELFTEST: ui visible present ok" "$UART_LOG"; then
  for m in \
    "gpud: virtio-gpu probed" \
    "gpud: scanout ok" \
    "gpud: cursor on" \
    "gpud: ready" \
    "display: bootstrap on" \
    "display: mode ${QEMU_GPU_XRES:-1280}x${QEMU_GPU_YRES:-800} argb8888" \
    "windowd: backend=visible" \
    "windowd: present visible ok" \
    "layout: engine on" \
    "text: wrapping on" \
    "display: first scanout ok" \
    "systemui: first frame visible"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] UI visible marker appeared before required visible-present proof: $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: sandbox deny ok"
      exit 1
    fi
  done
fi

# TASK-0324 P0 build-truth guard: on a GL device (GPU_MODE=virgl) the gpud that
# booted must be the virgl build — its first line names its compiled feature
# set. A 2D gpud on virtio-gpu-gl shows black with every other marker green.
if [[ "${GPU_MODE:-}" == "virgl" ]]; then
  if ! grep -aFq "gpud: features=os-lite,virgl" "$UART_LOG"; then
    echo "[error] CONTRACT VIOLATION: GPU_MODE=virgl but gpud did not announce 'gpud: features=os-lite,virgl'" >&2
    grep -aF "gpud: features=" "$UART_LOG" >&2 || echo "[error] (no gpud: features= line at all)" >&2
    exit 1
  fi
  if grep -aFq "gpud: cpu fallback" "$UART_LOG"; then
    echo "[error] CONTRACT VIOLATION: 'gpud: cpu fallback' on a GL device (virgl context/draw failed)" >&2
    exit 1
  fi
  # TASK-0215 5c-3 P3 (RFC-0101 §7b): the desktop's GPU code is windowd's — windowd opened its
  # context with its pipeline library and gpud made the virgl pipelines from it (gpud holds none).
  for m in "windowd: gpu context ok (" "gpud: virgl library ok (client=windowd"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=bringup missing_marker='$m'" >&2
      echo "[error] windowd's GPU context missing (TASK-0215 5c-3 P3): the virgl pipelines are windowd's library's" >&2
      exit 1
    fi
  done
  # ADR-0094 (TASK-0351 P7): the library's blur chain at every radius read back against the
  # oracle the raster and the board are held to — the kernel table's picture on the virtual GPU.
  if ! grep -aFq "gpud: gpu blur golden ok (" "$UART_LOG"; then
    echo "[error] first_failed_phase=bringup missing_marker='gpud: gpu blur golden ok ('" >&2
    grep -aF "gpud: FAIL gpu blur golden" "$UART_LOG" >&2 || echo "[error] (no blur golden line at all)" >&2
    exit 1
  fi
fi

# TASK-0324 P0 display truth: judge what the HOST display showed. The launcher's
# pixel-proof watcher wrote display-proof.json (+ display-splash.png /
# display-desktop.png) next to the uart log; the desktop must be non-black and
# must differ from the splash. Required when the profile says so.
if [[ "${REQUIRE_PIXEL_PROOF:-0}" == "1" ]]; then
  proof_json="$(dirname "$UART_LOG")/display-proof.json"
  if [[ ! -f "$proof_json" ]]; then
    echo "[error] PIXEL PROOF MISSING: $proof_json (NEXUS_PIXEL_PROOF watcher did not run?)" >&2
    exit 1
  fi
  if ! python3 "$ROOT/tools/pixel_proof_judge.py" "$proof_json"; then
    exit 1
  fi
fi

# TASK-0076B closure (2026-09-09) DSL-mount truth: a non-black desktop is only the DSL
# shell if app-host actually mounted the program — its post-mount line carries the
# canonical `.nxir` hash (prefix match; the value varies per build). Gated together
# with the pixel proof because only the visible lane spawns the shell.
if [[ "${REQUIRE_PIXEL_PROOF:-0}" == "1" ]]; then
  if ! grep -aFq "APPHOST: mounted hash=" "$UART_LOG"; then
    echo "[error] CONTRACT VIOLATION: pixel proof requested but app-host never printed 'APPHOST: mounted hash=' (DSL shell not mounted)" >&2
    exit 1
  fi
  # TASK-0077C (ADR-0065) memory truth: the shell's base heap must stop moving once
  # its frames recycle in the generation arena. app-host prints `apphost: heap
  # steady (…)` only when two consecutive samples report the same base cursor; a
  # boot that never prints it is a boot whose heap still grows per frame. Gated
  # here — not by an `emit_when` in the manifest, which only suppresses surprise —
  # because this is the lane that drives frames.
  if ! grep -aFq "apphost: heap steady" "$UART_LOG"; then
    echo "[error] CONTRACT VIOLATION: pixel proof requested but app-host never printed 'apphost: heap steady' (base heap still moving per frame — ADR-0065)" >&2
    grep -aF "apphost: frame arena" "$UART_LOG" | tail -3 >&2
    exit 1
  fi
fi

# TASK-0056B visible-input fake-green guard: the visible-input marker summarizes
# routed pointer movement, focus transfer, launcher click, and visible frame state.
# The device hop is the lane's transport's (TASK-0253B): virtio-input, or the USB
# HID devices xhcid serves on `usb-visible` (no virtio input device there).
if grep -aFq "SELFTEST: ui visible input ok" "$UART_LOG"; then
  if [[ "${QEMU_INPUT_TRANSPORT:-virtio}" == "usb" ]]; then
    device_hop=(
      "hidrawd: usb hid device (vid=0627 pid=0001 role=keyboard)"
      "hidrawd: usb hid device (vid=0627 pid=0001 role=mouse)"
      "hidrawd: usb hid report seen"
    )
  else
    device_hop=(
      "hidrawd: virtio-input mmio ready"
      "hidrawd: virtio-input keyboard ready"
      "hidrawd: virtio-input pointer ready"
      "hidrawd: virtio-input raw event seen"
    )
  fi
  for m in \
    "SELFTEST: ui visible present ok" \
    "${device_hop[@]}" \
    "hidrawd: ingress adapter ready" \
    "inputd: live pointer route on" \
    "inputd: live keyboard route on" \
    "windowd: input visible on" \
    "windowd: full-window color visible" \
    "windowd: cursor move visible" \
    "windowd: hover visible" \
    "windowd: focus visible" \
    "launcher: click visible ok" \
    "windowd: keyboard visible"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] UI visible input marker appeared before required visible-input proof: $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: sandbox deny ok"
      exit 1
    fi
  done
fi
fi

# TASK-0253 visible-wheel fake-green guard: the wheel marker summarizes the
# routed visible-input proof plus a real transient wheel indicator.
if grep -aFq "SELFTEST: ui visible wheel ok" "$UART_LOG"; then
  for m in \
    "SELFTEST: ui visible input ok" \
    "windowd: wheel visible"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] UI visible wheel marker appeared before required wheel proof: $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: sandbox deny ok"
      exit 1
    fi
  done
fi

# TASK-0057 DisplayServer v0 fake-green guard: the v2b summary marker is valid
# only after service-owned asset and scanout evidence is visible.
if grep -aFq "SELFTEST: ui v2b assets ok" "$UART_LOG"; then
  for m in \
    "SELFTEST: ui visible wheel ok" \
    "windowd: cursor svg loaded" \
    "windowd: wallpaper visible" \
    "windowd: text target visible" \
    "windowd: icon target visible"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] fake-green guard: '$m' missing before ui v2b assets ok" >&2
      exit 1
    fi
  done
fi

# TASK-0062 real-GPU animation fake-green guard: the v5 transition marker is
# only valid after gpud hardware markers and windowd animation bridge markers.
if grep -aFq "SELFTEST: ui v5 transition ok" "$UART_LOG"; then
  for m in \
    "gpud: virtio-gpu probed" \
    "gpud: scanout ok" \
    "gpud: cursor on" \
    "gpud: ready" \
    "SELFTEST: ui v2b assets ok" \
    "uiruntime: on" \
    "uianim: timeline on" \
    "windowd: implicit transitions on" \
    "uiruntime: batch commit ok" \
    "windowd: live transition ok" \
    "uianim: spring converge ok"; do
    if ! grep -aFq "$m" "$UART_LOG"; then
      echo "[error] first_failed_phase=end missing_marker='$m'" >&2
      echo "[error] UI v5 transition marker appeared before required real-GPU animation proof: $m" >&2
      print_uart_excerpt "${PHASE_START_MARKER[end]}" "SELFTEST: ui v2b assets ok"
      exit 1
    fi
  done
fi

prev=-1
for marker in "${expected_sequence[@]}"; do
  line=$(grep -aFn "$marker" "$UART_LOG" | head -n1 | cut -d: -f1 || true)
  if [[ -z "$line" ]]; then
    # If we never matched the full sequence, tolerate missing lines here; the
    # final RUN_UNTIL_MARKER gating below decides success/failure.
    break
  fi
  # Only enforce strict ordering for phase-critical init markers (init: start/ready) and
  # KSELFTEST. `init: up <svc>` is init's observation of the service's own `@ready`
  # (RFC-0093 §2, TASK-0324 P2): services reach readiness in scheduler order, so `init: up`
  # is presence-checked (the required-marker pass above), not order-checked.
  # All other markers (service-internal state, SELFTEST:, async chatter) can reorder.
  case "$marker" in
    "init: start"|"init: start "*|"init: ready"|"KSELFTEST:"*)
      ;;
    *)
      continue
      ;;
  esac
  if [[ "$prev" -ne -1 && "$line" -le "$prev" ]]; then
    echo "[error] Marker out of order: $marker (line $line)" >&2
    print_uart_excerpt "${PHASE_START_MARKER[bring-up]}" ""
    exit 1
  fi
  prev=$line
done

# Additional required policy checks only apply when policy markers are within the active ladder.
for policy_marker in \
  "SELFTEST: policy allow ok" \
  "SELFTEST: policy deny ok" \
  "SELFTEST: policy malformed ok" \
  "SELFTEST: bundlemgrd route execd denied ok"; do
  if grep -aFq "$policy_marker" <(printf "%s\n" "${expected_sequence[@]}"); then
    if ! grep -aFq "$policy_marker" "$UART_LOG"; then
      echo "[error] first_failed_phase=policy missing_marker='$policy_marker'" >&2
      echo "[error] Missing UART marker: $policy_marker" >&2
      print_uart_excerpt "${PHASE_START_MARKER[policy]}" ""
      exit 1
    fi
  fi
done

trim_log "$QEMU_LOG" "$QEMU_LOG_MAX"
trim_log "$UART_LOG" "$UART_LOG_MAX"

if [[ "$qemu_status" -ne 0 && "$RUN_UNTIL_MARKER" != "1" ]]; then
  echo "[warn] QEMU exited with status $qemu_status" >&2
fi

# TASK-0023B P4-09: deny-by-default analyzer post-pass.
# Profile MUST be set (defaults to `full` if --profile= was not given);
# any UART marker that the manifest does not expect for the profile, or
# that the profile lists as forbidden, fails this script. Skip if the
# CLI is unavailable (e.g. minimal sandboxed bring-up that hasn't built
# nexus-proof-manifest yet) — non-strict by env opt-out for now; will
# become hard-required in P4-10.
PM_VERIFY_UART=${PM_VERIFY_UART:-1}
# Skip manifest verify-uart for the non-display lanes + display-gpu — manifest
# markers are still being populated for them (same one list as the guards above).
# `visible` (and `visible-fhd`) run the headless ladder + the display-truth gates
# (TASK-0324 P0); since M-L (2026-09-30) their manifest profiles extend `headless`, so
# their marker expectations are exactly that ladder's and verify-uart judges them too.
if ! profile_has_display || [[ "${PROFILE:-full}" == "display-gpu" ]]; then
  PM_VERIFY_UART=0
fi
if [[ "$PM_VERIFY_UART" == "1" ]]; then
  PM_PROFILE_FOR_VERIFY=${PROFILE:-full}
  # #region agent log (H1: profile-vs-SMP mismatch capture)
  agent_debug_log "$RUN_ID" "H1" "scripts/qemu-test.sh:verify-uart-pre" \
    "verify-uart preconditions: PROFILE used vs SMP harts in image" \
    "{\"profile_for_verify\":\"$PM_PROFILE_FOR_VERIFY\",\"profile_arg_was_set\":\"${PROFILE:-<unset>}\",\"smp\":\"${SMP:-<unset>}\",\"require_smp\":\"${REQUIRE_SMP:-0}\",\"makelevel\":\"${MAKELEVEL:-}\"}"
  # #endregion
  cli=$(pm_cli 2>/dev/null || true)
  if [[ -n "$cli" && -x "$cli" && -f "$UART_LOG" ]]; then
    verify_out=$("$cli" verify-uart \
        --profile="$PM_PROFILE_FOR_VERIFY" \
        --manifest="$NEXUS_PROOF_MANIFEST_PATH" \
        --uart="$UART_LOG" 2>&1) && verify_rc=0 || verify_rc=$?
    # Echo to stderr exactly like before so callers see the message verbatim.
    printf '%s\n' "$verify_out" >&2
    # #region agent log (H1: verify-uart result + first 6 unexpected/forbidden lines)
    # Extract the first 6 violation literals (substring after "  - ") for diagnostics; keep payload bounded.
    violations=$(printf '%s\n' "$verify_out" | awk '/^  - /{ sub(/^  - /, ""); print; n++; if (n>=6) exit }' | tr '\n' '|' | sed 's/|$//')
    agent_debug_log "$RUN_ID" "H1" "scripts/qemu-test.sh:verify-uart-post" \
      "verify-uart result for profile vs hardware SMP" \
      "{\"profile_for_verify\":\"$PM_PROFILE_FOR_VERIFY\",\"smp\":\"${SMP:-<unset>}\",\"verify_rc\":$verify_rc,\"first_violations\":\"${violations//\"/\\\"}\"}"
    # #endregion
    if [[ "$verify_rc" == "0" ]]; then
      echo "[info] verify-uart: profile=$PM_PROFILE_FOR_VERIFY clean" >&2
    else
      echo "[error] verify-uart failed for profile=$PM_PROFILE_FOR_VERIFY" >&2
      exit 1
    fi
  else
    echo "[warn] verify-uart skipped (CLI not available); set PM_VERIFY_UART=0 to silence" >&2
  fi
fi

# TASK-0023B P5-05: post-pass evidence bundle (assemble + seal).
#
# Runs after verify-uart succeeds; failure here is fatal because a
# successful run that fails to seal would silently drop the audit
# trail on the floor. Knobs:
#
#   NEXUS_EVIDENCE_DISABLE=1   skip the seal step (rejected when CI=1)
#   NEXUS_EVIDENCE_SEAL=1      force mandatory seal even outside CI
#   CI=1                       implies NEXUS_EVIDENCE_SEAL=1; also
#                              rejects NEXUS_EVIDENCE_DISABLE=1
#
# Label resolution mirrors tools/seal-evidence.sh: if
# NEXUS_EVIDENCE_CI_PRIVATE_KEY_BASE64 is set the bundle is sealed
# with --label=ci, otherwise with --label=bringup. Bundles land at
# target/evidence/<utc>-<profile>-<gitsha>.tar.gz (gitignored).
seal_required=0
if [[ "${CI:-0}" == "1" || "${NEXUS_EVIDENCE_SEAL:-0}" == "1" ]]; then
  seal_required=1
fi
if [[ "${NEXUS_EVIDENCE_DISABLE:-0}" == "1" ]]; then
  if [[ "$seal_required" == "1" ]]; then
    echo "[error] NEXUS_EVIDENCE_DISABLE=1 is rejected when CI=1 (or NEXUS_EVIDENCE_SEAL=1) — refusing to drop the audit trail" >&2
    exit 1
  fi
  echo "[warn] NEXUS_EVIDENCE_DISABLE=1: skipping post-pass evidence bundle (local dev only)" >&2
else
  evidence_profile=${PROFILE:-full}
  evidence_dir="$ROOT/target/evidence"
  mkdir -p "$evidence_dir"
  utc_stamp=$(date -u +%Y%m%dT%H%M%SZ)
  git_sha=$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo "no-git")
  evidence_out="$evidence_dir/${utc_stamp}-${evidence_profile}-${git_sha}.tar.gz"

  # Locate (or build) the nexus-evidence CLI. Mirrors pm_cli().
  ne_cli=""
  for cand in \
    "${NEXUS_EVIDENCE_BIN:-}" \
    "$ROOT/target/debug/nexus-evidence" \
    "$ROOT/target/release/nexus-evidence" \
    /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-evidence \
    /tmp/cursor-sandbox-cache/*/cargo-target/release/nexus-evidence; do
    if [[ -n "$cand" && -x "$cand" ]]; then
      ne_cli="$cand"
      break
    fi
  done
  if [[ -z "$ne_cli" ]]; then
    echo "[info] building nexus-evidence CLI..." >&2
    (cd "$ROOT" && cargo build -p nexus-evidence --bin nexus-evidence --quiet) 1>&2
    for cand in \
      "$ROOT/target/debug/nexus-evidence" \
      /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-evidence; do
      if [[ -x "$cand" ]]; then
        ne_cli="$cand"
        break
      fi
    done
  fi
  if [[ -z "$ne_cli" || ! -x "$ne_cli" ]]; then
    echo "[error] nexus-evidence binary not found — cannot assemble bundle" >&2
    exit 1
  fi

  # Collect a small set of run-side metadata. Anything not available
  # locally is left empty; the bundle schema tolerates missing values
  # but the CI gate requires the host-info string to be non-empty so
  # sealed runs can be partitioned by runner class.
  rustc_ver=$(rustc -V 2>/dev/null || echo "")
  qemu_ver=$("${QEMU:-qemu-system-riscv64}" --version 2>/dev/null | head -n1 || echo "")
  host_info="$(uname -srm 2>/dev/null || echo unknown)"

  echo "[info] assembling evidence bundle: $evidence_out" >&2
  if ! "$ne_cli" assemble \
      --uart="$UART_LOG" \
      --manifest="$NEXUS_PROOF_MANIFEST_PATH" \
      --profile="$evidence_profile" \
      --out="$evidence_out" \
      --kernel-cmdline="${KERNEL_CMDLINE:-}" \
      --host-info="$host_info" \
      --build-sha="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)" \
      --rustc-version="$rustc_ver" \
      --qemu-version="$qemu_ver" \
      --wall-clock="$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
      --env="PROFILE=$evidence_profile" \
      --env="REQUIRE_SMP=${REQUIRE_SMP:-0}" \
      --env="REQUIRE_QEMU_DHCP=${REQUIRE_QEMU_DHCP:-0}" \
      --env="REQUIRE_DSOFTBUS=${REQUIRE_DSOFTBUS:-0}"; then
    echo "[error] nexus-evidence assemble failed" >&2
    exit 1
  fi

  if [[ "$seal_required" == "1" ]]; then
    seal_label="bringup"
    if [[ -n "${NEXUS_EVIDENCE_CI_PRIVATE_KEY_BASE64:-}" ]]; then
      seal_label="ci"
    fi
    echo "[info] sealing evidence bundle (label=$seal_label)" >&2
    if ! NEXUS_EVIDENCE_BIN="$ne_cli" "$ROOT/tools/seal-evidence.sh" "$evidence_out" --label="$seal_label" 2>/dev/null; then
      echo "[warn] tools/seal-evidence.sh failed for $evidence_out (non-fatal)" >&2
    fi
  else
    echo "[info] evidence bundle assembled unsigned (set NEXUS_EVIDENCE_SEAL=1 to seal)" >&2
  fi
fi

# A3 SMP exec proof: unordered presence check — user execution on a secondary
# hart happens at a workload-dependent point (work stealing), so it cannot be
# a position in expected_sequence. Presence in the log is the requirement.
if [[ "$REQUIRE_SMP" == "1" ]]; then
  # TASK-0330 P10: the lock classes' verdict (RFC-0102 "Budgets") — the kernel lock and its
  # budget line are gone. The line is owed here; a red one is judged by the FAIL gate (a
  # multi-hart lane's clock cannot judge it: config/fail-marker-allow-mttcg.txt).
  if [[ "$(count_lines "KSELFTEST: lock budgets ")" -lt 1 ]]; then
    echo "[error] lock class verdict missing: KSELFTEST: lock budgets" >&2
    exit 1
  fi
  if [[ "$(count_lines "KSELFTEST: runtime timer budget ok")" -lt 1 ]]; then
    echo "[error] tick budget proof missing: KSELFTEST: runtime timer budget ok" >&2
    exit 1
  fi
  if [[ "$(count_lines "KSELFTEST: smp exec cpu1 ok")" -lt 1 ]]; then
    echo "[error] SMP exec proof missing: KSELFTEST: smp exec cpu1 ok (no user dispatch observed on cpu1)" >&2
    exit 1
  fi
  # A7: every secondary hart must have a live preemption tick.
  if [[ "$(count_lines "KSELFTEST: smp per-hart ticks ok")" -lt 1 ]]; then
    echo "[error] SMP per-hart timer proof missing: KSELFTEST: smp per-hart ticks ok" >&2
    exit 1
  fi
  # TASK-0330 P8 (RFC-0118): a device line is taken on the hart its driver runs on — a bound
  # line was delivered by a CPU other than the boot hart (the block driver is homed off
  # CPU 0 on every multi-hart lane). Unordered: it appears at that driver's first interrupt.
  if [[ "$(count_lines "KSELFTEST: irq off boot hart ok (")" -lt 1 ]]; then
    echo "[error] interrupt proof missing: KSELFTEST: irq off boot hart ok ( — no bound line was delivered off the boot hart" >&2
    exit 1
  fi
  # TASK-0362 P1 (RFC-0119): a floating-point state written on one CPU was loaded on another
  # (the soak's two threads hop over the CPUs). Unordered: it appears at the first such load.
  if [[ "$(count_lines "SELFTEST: fpsoak ok")" -gt 0 && "$(count_lines "KSELFTEST: fp state moved ok (")" -lt 1 ]]; then
    echo "[error] floating-point proof missing: KSELFTEST: fp state moved ok ( — no state was loaded on another CPU than the one that wrote it" >&2
    exit 1
  fi
  # TASK-0362 P2 (RFC-0119): the same for a vector state.
  if [[ "$(count_lines "SELFTEST: vsoak ok")" -gt 0 && "$(count_lines "KSELFTEST: vector state moved ok (")" -lt 1 ]]; then
    echo "[error] vector proof missing: KSELFTEST: vector state moved ok ( — no state was loaded on another CPU than the one that wrote it" >&2
    exit 1
  fi
fi

# TASK-0365 P4 (RFC-0120 amendment 2026-12-07): in EVERY profile whose init reached its
# responder (the sweep's verdict is its witness), init holds the supervision right and heard
# its own exhausted budget on the root's watch. Unordered: both lines precede the first wait.
if [[ "$(count_lines "init: FAIL supervision right")" -gt 0 || "$(count_lines "init: FAIL budget")" -gt 0 ]]; then
  echo "[error] supervision time failed: $(grep -aE "init: FAIL (supervision right|budget)" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
if [[ "$(count_lines "SELFTEST: init supervision sweep ok")" -gt 0 ]]; then
  for owed in "init: supervision right ok (" "init: budget exhausted event ok ("; do
    if [[ "$(count_lines "$owed")" -lt 1 ]]; then
      echo "[error] first_failed_phase=bringup missing_marker='$owed'" >&2
      exit 1
    fi
  done
fi

# TASK-0362 P1 (RFC-0119): a thread's floating-point registers are its own, in EVERY profile
# that runs the soak — the kernel wrote the states (10 000 saves) and the unit was never on
# for a thread without one. Unordered: the kernel's line appears during the soak.
if [[ "$(count_lines "KSELFTEST: fp state FAIL (")" -gt 0 ]]; then
  echo "[error] floating-point proof failed: $(grep -aF "KSELFTEST: fp state FAIL (" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
if [[ "$(count_lines "SELFTEST: fpsoak ok")" -gt 0 && "$(count_lines "KSELFTEST: fp state lazy ok (")" -lt 1 ]]; then
  echo "[error] floating-point proof missing: KSELFTEST: fp state lazy ok ( — the soak passed but the kernel reports no 10 000 saves" >&2
  exit 1
fi
# TASK-0362 P2 (RFC-0119): the same for the vector registers, and the answer that names the
# units is proven by the soaks it started — a soak that passed without that verdict, or a
# verdict against the answer, is a failure.
if [[ "$(count_lines "KSELFTEST: vector state FAIL (")" -gt 0 ]]; then
  echo "[error] vector proof failed: $(grep -aF "KSELFTEST: vector state FAIL (" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
if [[ "$(count_lines "SELFTEST: vsoak ok")" -gt 0 && "$(count_lines "KSELFTEST: vector state lazy ok (")" -lt 1 ]]; then
  echo "[error] vector proof missing: KSELFTEST: vector state lazy ok ( — the soak passed but the kernel reports no 10 000 saves" >&2
  exit 1
fi
if [[ "$(count_lines "SELFTEST: hw probe FAIL (")" -gt 0 ]]; then
  echo "[error] hardware probe failed: $(grep -aF "SELFTEST: hw probe FAIL (" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
# TASK-0362 P4 (ADR-0099 rule 4): the painter's kernels equal their scalar reference on this
# machine, and a program that paints chose the unit the kernel's answer names — an app-host
# painting scalar where the answer named the vector unit is the mechanism unused.
if [[ "$(count_lines "SELFTEST: paint kernels FAIL (")" -gt 0 ]]; then
  echo "[error] paint kernels differ from their reference: $(grep -aF "SELFTEST: paint kernels FAIL (" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
if [[ "$(count_lines "SELFTEST: hw probe ok (float=1 vector=1 ")" -gt 0 ]]; then
  if [[ "$(count_lines "SELFTEST: paint kernels ok (vector=0 ")" -gt 0 || "$(count_lines "apphost: paint kernels (vector=0 ")" -gt 0 ]]; then
    echo "[error] a program paints scalar although the kernel offers the vector unit: $(grep -aE "(SELFTEST|apphost): paint kernels (ok )?\(vector=0 " "$UART_LOG" | head -n1)" >&2
    exit 1
  fi
fi
# TASK-0365 P2: a restarted service is the same role — init places it like at boot, before its
# first run. pinched sizes its pool from the CPUs it may run on, so every instance of one run
# names the same worker count (a restart that skipped the placement named one more).
pinched_pools="$(grep -aoE "pinched: workpool ready \(workers=[0-9]+\)" "$UART_LOG" | sort -u || true)"
if [[ "$(printf '%s\n' "$pinched_pools" | grep -c .)" -gt 1 ]]; then
  echo "[error] a restarted pinched was not placed like at boot: $(printf '%s' "$pinched_pools" | tr '\n' ' ')" >&2
  exit 1
fi

# TASK-0244 P3 (RFC-0098): the platform comes from the device tree, in EVERY profile.
# The kernel must have parsed the tree it was handed and printed the values it read;
# a boot that could not is a FAIL marker (caught above) or silence (caught here).
if [[ "$(count_lines "KSELFTEST: platform from fdt ok (")" -lt 1 ]]; then
  echo "[error] platform-from-fdt proof missing: KSELFTEST: platform from fdt ok (" >&2
  exit 1
fi
# TASK-0330 P1 (RFC-0118): the kernel's per-hart state is sized by the machine the tree
# names, in EVERY profile — one hart or sixty-four.
if [[ "$(count_lines "KSELFTEST: per-hart state FAIL (")" -gt 0 ]]; then
  echo "[error] per-hart state proof failed: $(grep -aF "KSELFTEST: per-hart state FAIL (" "$UART_LOG" | head -n1)" >&2
  exit 1
fi
if [[ "$(count_lines "KSELFTEST: per-hart state ok (")" -lt 1 ]]; then
  echo "[error] per-hart state proof missing: KSELFTEST: per-hart state ok (" >&2
  exit 1
fi
# TASK-0245 P2 (RFC-0098 C6): the kernel is a position-independent image and prints the
# base it runs at (nxboot's window, or the firmware entry on a direct-kernel boot).
if [[ "$(count_lines "KSELFTEST: kernel image ok (")" -lt 1 ]]; then
  echo "[error] kernel-image proof missing: KSELFTEST: kernel image ok (" >&2
  exit 1
fi
# TASK-0245 P4 (RFC-0098 C3): init's device windows and interrupt lines come from the tree.
if [[ "$(count_lines "init: devices from fdt ok (")" -lt 1 ]]; then
  echo "[error] init device-discovery proof missing: init: devices from fdt ok (" >&2
  exit 1
fi
# TASK-0246 P3 (RFC-0098 C3): the tree's ECAM hosts are enumerated with the shared planner.
if [[ "$(count_lines "init: devices from pci ok (")" -lt 1 ]]; then
  echo "[error] init PCI-discovery proof missing: init: devices from pci ok (" >&2
  exit 1
fi
# TASK-0246 P4b (RFC-0098 C5): the disk the block owner is granted is the one the loader
# recorded in /chosen/nexus,boot-disk, asked for its kind's class.
if [[ "$(count_lines "init: boot disk ok (")" -lt 1 ]]; then
  echo "[error] boot-disk proof missing: init: boot disk ok (" >&2
  exit 1
fi
# nxboot owns /chosen: the loader is always in the chain (ADR-0081: the kernel runs from
# the container it placed), so it must have written and read back the tree copy the
# kernel then parsed.
if [[ "$(count_lines "nxboot: fdt ok (")" -lt 1 ]]; then
  echo "[error] nxboot /chosen proof missing: nxboot: fdt ok (" >&2
  exit 1
fi
# TASK-0260B (RFC-0098 C8): the loader's first line names the platform and the
# tree that reached a1 — the rung a board boot is read from first.
if [[ "$(count_lines "nxboot: platform=")" -lt 1 ]]; then
  echo "[error] nxboot platform proof missing: nxboot: platform=" >&2
  exit 1
fi

# TASK-0140: the host CLI against the LIVE-produced disk truth — after the
# flip lane the commit raised the anti-downgrade floor (1->2) and left the
# committed standing slot at B; `nx update status` (the same bootfmt codecs
# the loader links) must decode exactly that story from the disk the run
# just wrote. This is the honest "CLI status vs live services" seam: no
# host↔guest transport exists, so the disk the machinery produced IS the
# meeting point.
if [[ "${PROFILE:-full}" == "ota-bundle" ]]; then
  reused_count=$(grep -ac "updated: bundle reused (name=" "$UART_LOG" || true)
  if [[ "$reused_count" -lt "${OTA_BUNDLE_REUSE_MIN:-1}" ]]; then
    echo "[error] ota-bundle: expected >= ${OTA_BUNDLE_REUSE_MIN:-1} reused bundles, uart shows $reused_count" >&2
    exit 1
  fi
  echo "[info] ota-bundle: $reused_count bundles reused from the active volume (min ${OTA_BUNDLE_REUSE_MIN:-1})"
fi
if [[ "${PROFILE:-full}" == "ota-flip" || "${PROFILE:-full}" == "ota-bundle" || "${PROFILE:-full}" == "ota-bundle-delta" ]]; then
  nxupdate_bin="$ROOT/target/release/nx"
  nxupdate_img="${QEMU_BLK_IMG:-$ROOT/build/nexus.img}"
  if ! nxupdate_out=$("$nxupdate_bin" update status --image "$nxupdate_img" 2>&1); then
    echo "[error] verify-nxupdate: nx update status failed on the flip-lane disk" >&2
    echo "$nxupdate_out" >&2
    exit 1
  fi
  if ! grep -q "update: bsb active=b" <<<"$nxupdate_out" \
    || ! grep -q "committed=yes" <<<"$nxupdate_out" \
    || ! grep -q "floor=2" <<<"$nxupdate_out" \
    || ! grep -q "update: slot-b build=otaB" <<<"$nxupdate_out"; then
    echo "[error] verify-nxupdate: CLI status disagrees with the flip lane's end state" >&2
    echo "$nxupdate_out" >&2
    exit 1
  fi
  echo "[info] verify-nxupdate: ok (active=b committed floor=2 build=otaB from $nxupdate_img)"
fi

# RFC-0107 (TASK-0327B P1): the boot trace — every line the loader printed is
# also on the disk, boot by boot, in the trace partition's loader regions; the
# same text a board without a serial adapter is read by. The run's boots are
# the trace's boots from the run's first `nxboot: trace ... seq=N` on (a kept
# disk, NEXUS_KEEP_BLK=1, also holds the boots of earlier launches).
# TRACE_CONTRACT=0 disables (profiles whose disk is not this image).
if [[ "${TRACE_CONTRACT:-1}" == "1" ]]; then
  trace_bin="$ROOT/target/release/nx"
  trace_img="${QEMU_BLK_IMG:-$ROOT/build/nexus.img}"
  trace_out="$LOG_DIR/trace-loader.txt"
  trace_since=$(grep -a -o -m1 'nxboot: trace slot=[0-9]* seq=[0-9]*' "$UART_LOG" | sed 's/.*seq=//' || true)
  if [[ -z "$trace_since" ]]; then
    echo "[error] trace contract: the loader kept no trace in this run (no 'nxboot: trace slot=' line)" >&2
    grep -a '^nxboot: trace' "$UART_LOG" | head -3 >&2 || true
    exit 1
  fi
  if ! trace_meta=$("$trace_bin" image trace --image "$trace_img" --since "$trace_since" --loader --out "$trace_out" --json 2>&1); then
    echo "[error] trace contract: the trace of $trace_img keeps no boot from seq $trace_since on" >&2
    echo "$trace_meta" >&2
    exit 1
  fi
  uart_loader=$(grep -a '^nxboot:' "$UART_LOG" | tr -d '\r' || true)
  trace_loader=$(tr -d '\r' <"$trace_out")
  if [[ -z "$uart_loader" || "$uart_loader" != "$trace_loader" ]]; then
    echo "[error] trace contract: the loader's lines on the disk differ from the UART" >&2
    diff <(printf '%s\n' "$uart_loader") <(printf '%s\n' "$trace_loader") | head -20 >&2
    exit 1
  fi
  trace_boots=$(grep -c '"seq"' <<<"$trace_meta" || true)
  echo "[PASS] trace contract: the loader's $(grep -c . <<<"$trace_loader") lines of $trace_boots boot(s) from seq $trace_since are on the disk ($trace_img)"
  # RFC-0107 Phase 2 (TASK-0327B P2): the OS text — what the block owner kept
  # from the kernel's console ring — is the UART's text after each boot's jump
  # line, byte for byte (a prefix: the console runs on after the last write),
  # and the run's last boot's reaches `stage: platform`.
  if ! trace_os=$(python3 "$ROOT/tools/trace_os_contract.py" "$trace_bin" "$trace_img" "$UART_LOG" "$trace_since" "$LOG_DIR"); then
    echo "[error] trace contract (os): $trace_os" >&2
    exit 1
  fi
  echo "[PASS] trace contract (os): ${trace_os#* } bytes of ${trace_os%% *} boot(s) of kernel console text are on the disk, byte-equal to the UART"
fi

# Chain-marker contract reconciliation (tools/nx/chains/markers.txt): the
# simulated chain tests and the real boot must agree on the hop markers.
# MARKER_CONTRACT=0 disables (e.g. for exotic manual profiles).
if [[ "${MARKER_CONTRACT:-1}" == "1" ]]; then
  case "${PROFILE:-full}" in
    headless|statefs-damage|full|smp|smp1|sdhci|usb|display-gpu)
      bash "$ROOT/scripts/check-chain-markers.sh" --log "$UART_LOG" --groups input-route,gpu-core,display || exit 1
      ;;
    # TASK-0253B: the one lane whose device-event hops (I1/I2) must fire at every run — its
    # injector drives the USB devices; the simulated chain and the real one must agree.
    usb-visible)
      bash "$ROOT/scripts/check-chain-markers.sh" --log "$UART_LOG" --groups input-route,input-live,input-chord,ui-modal,wm-tile,clipboard,capture,gpu-core,display || exit 1
      ;;
    # TASK-0333 6f-3: the same injected USB input, without the modal/tiling/clipboard/capture
    # phases (the lane's own choreography is the real pressure's).
    lowmem|many-windows|many-apps|wlan-sim|wlan-sim-again)
      bash "$ROOT/scripts/check-chain-markers.sh" --log "$UART_LOG" --groups input-route,input-live,gpu-core,display || exit 1
      ;;
  esac
  # TASK-0138 P2: the net-lease chain (tools/nx/chains/net-lease.txt) — every link up's hops in
  # order and within budget; a boot without a net driver has no chain (exit 2 = skipped).
  lease_rc=0
  bash "$ROOT/scripts/check-net-lease-chain.sh" --log "$UART_LOG" || lease_rc=$?
  if [[ $lease_rc -eq 1 ]]; then exit 1; fi
  # TASK-0139: the network's state as the stack last said it (`nx net status` over the stack's
  # `net: state` lines — the switch, the link, the state, where the address came from). Printed
  # for every boot that ran the stack; a state line the tool cannot parse fails the lane (the
  # stack and its one decoder drifted, or the console cut the line).
  if [[ -x "$ROOT/target/debug/nx" ]] && grep -aFq "net: state " "$UART_LOG"; then
    "$ROOT/target/debug/nx" net status "$UART_LOG" --check || exit 1
  fi
fi

# RFC-0134 (TASK-0377 P2): the kill lane — the driver ended with its device running, the seven
# steps of its return in order, and the lab's peer served exactly one stream, whole.
if [[ "${PROFILE:-}" == "net-kill" ]]; then
  bash "$ROOT/scripts/check-net-restart.sh" --driver virtionetd --log "$UART_LOG" || {
    echo "[error] first_failed_phase=net missing_marker='SELFTEST: net driver restart ok ('" >&2
    exit 1
  }
  lab_bulk_json="$(cat "$(dirname "$UART_LOG")/lab-bulk.json" 2>/dev/null || true)"
  if [[ "$lab_bulk_json" != '{"whole":1,"endless":4,"take":4,"broken":0}' ]]; then
    echo "[error] first_failed_phase=net missing_marker='lab bulk served one whole stream'" >&2
    echo "[error] nx lab bulk counted ${lab_bulk_json:-nothing}, want one whole stream (the kill) and four runs each way (the speed), none broken" >&2
    exit 1
  fi
  # TASK-0249 P0: the speed reading is whole (both directions, their cost, no FAIL). Its numbers
  # are the emulator's: printed, never judged.
  "$ROOT/target/debug/nx" net perf "$UART_LOG" --check || {
    echo "[error] first_failed_phase=net missing_marker='SELFTEST: net perf sum (if='" >&2
    exit 1
  }
fi

# TASK-0249 P3, TASK-0378: the simulated radio's lanes — the join, the lease on the second interface,
# the default way both ways, the driver's return, in order; no name and no passphrase in the log.
case "${PROFILE:-}" in
  wlan-sim) wlan_lane="join" ;;
  wlan-sim-again) wlan_lane="again" ;;
  *) wlan_lane="" ;;
esac
if [[ -n "$wlan_lane" ]]; then
  bash "$ROOT/scripts/check-wlan-sim.sh" --lane "$wlan_lane" --log "$UART_LOG" || {
    echo "[error] first_failed_phase=net missing_marker='SELFTEST: wlan sim restart ok' (or its order)" >&2
    exit 1
  }
fi

# TASK-0348 Phase 6 (RFC-0112): the many-windows lane's restart. The ladder is a presence check;
# here the order and the counts: the twelve drawn again AFTER the restart and the desktop revealed
# again — the reveal waits for the shell's own frame, so a shell that never drew fails here (the
# windows alone came back without it once) —, no app's notice failed, no app gave up its rejoin.
if [[ "${PROFILE:-}" == "many-windows" ]]; then
  restart_at=$(grep -aFn "windowd: restart requested (chord)" "$UART_LOG" | head -n1 | cut -d: -f1 || true)
  back_at=$(grep -aFn "windowd: windows drawn (n=12)" "$UART_LOG" | tail -n1 | cut -d: -f1 || true)
  if [[ -z "$restart_at" || -z "$back_at" || "$back_at" -le "$restart_at" ]]; then
    echo "[error] first_failed_phase=end missing_marker='windowd: windows drawn (n=12)' after 'windowd: restart requested (chord)'" >&2
    exit 1
  fi
  shell_at=$(grep -aFn "windowd: desktop revealed (seq=" "$UART_LOG" | tail -n1 | cut -d: -f1 || true)
  if [[ -z "$shell_at" || "$shell_at" -le "$restart_at" ]]; then
    echo "[error] first_failed_phase=end missing_marker='windowd: desktop revealed (seq=' after 'windowd: restart requested (chord)' (the shell never drew)" >&2
    exit 1
  fi
  if ! grep -aEq "execd: compositor back \(apps=[0-9]+ owed=[0-9]+ failed=0\)" "$UART_LOG"; then
    echo "[error] the compositor-back notice failed for an app: $(grep -aF 'execd: compositor back (' "$UART_LOG" | head -n1)" >&2
    exit 1
  fi
  if grep -aEq "APPHOST: FAIL (rejoin|surface after rejoin)" "$UART_LOG"; then
    echo "[error] an app gave up its rejoin: $(grep -aE 'APPHOST: FAIL (rejoin|surface after rejoin)' "$UART_LOG" | head -n1)" >&2
    exit 1
  fi
  # TASK-0348 P11: a requested restart is never a crash — five chords, five respawns, no block.
  restarts=$(grep -acF "init: service restarted name=windowd" "$UART_LOG" || true)
  if [[ "${restarts:-0}" -lt 5 ]]; then
    echo "[error] first_failed_phase=end missing_marker='init: service restarted name=windowd' x5 (saw ${restarts:-0})" >&2
    exit 1
  fi
  if grep -aFq "init: crash-loop blocked svc=windowd" "$UART_LOG"; then
    echo "[error] the restart chord burned init's crash budget: $(grep -aF 'init: crash-loop blocked svc=windowd' "$UART_LOG" | head -n1)" >&2
    exit 1
  fi
  # TASK-0348 P12: after a restart the wait ring ends on the kept answer, never by its failsafe.
  if tail -n "+$restart_at" "$UART_LOG" | grep -aFq "windowd: wait ring ended (by=failsafe)"; then
    echo "[error] the pointer's wait ring ran out its failsafe after the restart (the kept answer must end it)" >&2
    exit 1
  fi
  # TASK-0348 P14: a field took focus on the last compositor (its surface ids are past 65535).
  last_restart_at=$(grep -aFn "init: service restarted name=windowd" "$UART_LOG" | tail -n1 | cut -d: -f1 || true)
  if ! tail -n "+${last_restart_at:-1}" "$UART_LOG" | grep -aFq "windowd: caret layer on"; then
    echo "[error] first_failed_phase=end missing_marker='windowd: caret layer on' after the last 'init: service restarted name=windowd'" >&2
    exit 1
  fi
  # TASK-0348 P9 (RFC-0112 Phase 3): the first restarted compositor showed the twelve windows as
  # ghosts (and the shell's desktop) before its first frame — the apps' own pixels, not a blank.
  ghosts=$(grep -aoE "windowd: restarted \(ghosts=[0-9]+\)" "$UART_LOG" | head -n1 | grep -oE "[0-9]+" || true)
  if [[ -z "$ghosts" || "$ghosts" -lt 12 ]]; then
    echo "[error] first_failed_phase=end the first restarted compositor adopted ${ghosts:-no} ghosts (12 windows were shown)" >&2
    exit 1
  fi
  if grep -aFq "windowd: FAIL adopt" "$UART_LOG"; then
    echo "[error] a compositor refused gpud's adopt page: $(grep -aF 'windowd: FAIL adopt' "$UART_LOG" | head -n1)" >&2
    exit 1
  fi
  echo "[PASS] compositor restart: twelve windows and the shell back as ghosts (${ghosts}), every app told and rejoined, five requested restarts, a field focused on the last"
fi

# No-fake-green (CLAUDE.md): the ladder above is a PRESENCE check — a proof
# that also printed a FAIL marker used to pass unnoticed (metrics, audit and
# core-log proofs were red for weeks behind green lanes, 2026-09-08). Any
# `SELFTEST:`/`KSELFTEST:` FAIL marker in the UART fails the lane unless it
# is listed — with its tracking reference — in config/fail-marker-allow.txt.
# FAIL_MARKER_GATE=0 disables (exotic manual profiles only).
if [[ "${FAIL_MARKER_GATE:-1}" == "1" ]]; then
  allow_file="$ROOT/config/fail-marker-allow.txt"
  # `gpud: FAIL …` = scanout-policy fatals (TASK-0324 P0), never allow-listable.
  # The kernel's markers arrive behind its logger prefix (`[ERROR smp] KSELFTEST: … FAIL`);
  # the gate reads them with it (scripts/board-test.sh keeps the same expression).
  # RFC-0113: a key lost on the way (a sequence gap, a send that failed, a key windowd could not
  # hand its receiver) is a FAIL of the lane, never a line to scroll past.
  fail_lines=$(grep -aE "^(\[[A-Z]+ [^]]*\] )?(K?SELFTEST): .* FAIL|^gpud: FAIL|^xhcid: FAIL|^inputd: FAIL (input gap|key send)|^WINDOWD: FAIL key input" "$UART_LOG" || true)
  if [[ -n "$fail_lines" && -f "$allow_file" ]]; then
    fail_lines=$(printf '%s\n' "$fail_lines" | grep -vFf <(grep -v '^#' "$allow_file" | sed '/^[[:space:]]*$/d') || true)
  fi
  # Several harts run under MTTCG (no icount): the guest's clock is the host's wall clock,
  # so the timing verdicts named in config/fail-marker-allow-mttcg.txt are rungs there, not
  # verdicts — one-hart lanes (icount) and the board keep judging them.
  mttcg_allow_file="$ROOT/config/fail-marker-allow-mttcg.txt"
  if [[ -n "$fail_lines" && "${SMP:-1}" -gt 1 && -f "$mttcg_allow_file" ]]; then
    fail_lines=$(printf '%s\n' "$fail_lines" | grep -vFf <(grep -v '^#' "$mttcg_allow_file" | sed '/^[[:space:]]*$/d') || true)
  fi
  # A lane may carry a list of its own (config/fail-marker-allow-<profile>.txt): each entry
  # with why that lane cannot judge the line and the phase that removes it.
  lane_allow_file="$ROOT/config/fail-marker-allow-${PROFILE:-full}.txt"
  if [[ -n "$fail_lines" && -f "$lane_allow_file" ]]; then
    fail_lines=$(printf '%s\n' "$fail_lines" | grep -vFf <(grep -v '^#' "$lane_allow_file" | sed '/^[[:space:]]*$/d') || true)
  fi
  if [[ -n "$fail_lines" ]]; then
    echo "[error] FAIL markers present in the UART (not allow-listed in config/fail-marker-allow.txt, nor — on a multi-hart lane — in config/fail-marker-allow-mttcg.txt, nor in the lane's own list):" >&2
    printf '%s\n' "$fail_lines" | sort | uniq -c >&2
    exit 1
  fi
fi

echo "SELFTEST: Completed (markers verified)" >&2
