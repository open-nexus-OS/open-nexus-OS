#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# Opt-in 2-VM harness for cross-VM DSoftBus proof (TASK-0005 / RFC-0010 / TASK-0016).
#
# Debug-first design:
# - Deterministic modern virtio-mmio (`force-legacy=off`) and bounded phase budgets.
# - Phase-gated execution for fast reruns (`RUN_PHASE`, `OS2VM_SKIP_BUILD`).
# - Structured summaries (`os2vm-summary-<run>.json/.txt`) with first-failure localization.
# - Packet capture modes (`off|on|auto`) with packet-to-marker correlation hints.
#
# Usage:
#   RUN_OS2VM=1 RUN_TIMEOUT=180s tools/os2vm.sh
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)

# ---------------------------------------------------------------------------
# TASK-0023B P4-07: harness profile dispatch (manifest = SSOT).
#
# Optional `--profile=<name>` flag (defaults to `os2vm` for backward
# compatibility with the legacy invocation): sources env + expected-marker
# context from the proof-manifest (P5-00: now a v2 split tree under
# `source/apps/selftest-client/proof-manifest/`; root is `manifest.toml`)
# via the host CLI (`nexus-proof-manifest list-env --profile=<name>`).
#
# Mirror-check: confirms the in-script `mux_markers` array (declared in
# `phase_mux`) is a subset of the manifest's `os2vm` marker projection;
# drift (rename / removal) hard-fails BEFORE we boot any QEMU.
# Full bash-array purge is deferred to a follow-up cut; this one closes the
# env-wiring side per the plan's incremental rollout guidance.
# ---------------------------------------------------------------------------
PM_PROFILE="os2vm"
PM_CLI_DEFAULT="$ROOT/target/debug/nexus-proof-manifest"
NEXUS_PROOF_MANIFEST_BIN=${NEXUS_PROOF_MANIFEST_BIN:-}
# P5-00: legacy single-file `proof-manifest.toml` deleted; default to the
# v2 root manifest under `proof-manifest/manifest.toml`.
NEXUS_PROOF_MANIFEST_PATH=${NEXUS_PROOF_MANIFEST_PATH:-"$ROOT/source/apps/selftest-client/proof-manifest/manifest.toml"}
PM_MIRROR_CHECK=${PM_MIRROR_CHECK:-1}

new_args=()
for arg in "$@"; do
  case "$arg" in
    --profile=*) PM_PROFILE="${arg#--profile=}" ;;
    *) new_args+=("$arg") ;;
  esac
done
if [[ ${#new_args[@]} -gt 0 ]]; then
  set -- "${new_args[@]}"
else
  set --
fi

pm_cli() {
  if [[ -n "$NEXUS_PROOF_MANIFEST_BIN" && -x "$NEXUS_PROOF_MANIFEST_BIN" ]]; then
    echo "$NEXUS_PROOF_MANIFEST_BIN"
    return 0
  fi
  if [[ -x "$PM_CLI_DEFAULT" ]]; then
    echo "$PM_CLI_DEFAULT"
    return 0
  fi
  for cand in \
    "$ROOT/target/debug/nexus-proof-manifest" \
    /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-proof-manifest; do
    if [[ -x "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  echo "[info] building nexus-proof-manifest CLI..." >&2
  (cd "$ROOT" && cargo build -p nexus-proof-manifest --bin nexus-proof-manifest --quiet) 1>&2
  for cand in \
    "$ROOT/target/debug/nexus-proof-manifest" \
    /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-proof-manifest; do
    if [[ -x "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  echo "[error] could not locate nexus-proof-manifest binary" >&2
  return 1
}

pm_apply_profile_env() {
  local profile=$1
  local cli
  cli=$(pm_cli) || return 1
  local env_lines
  if ! env_lines=$("$cli" list-env --profile="$profile" --manifest="$NEXUS_PROOF_MANIFEST_PATH" 2>&1); then
    echo "[error] proof-manifest list-env failed for profile '$profile':" >&2
    echo "$env_lines" >&2
    return 1
  fi
  while IFS='=' read -r k v; do
    [[ -z "$k" ]] && continue
    if [[ "$v" == \'*\' ]]; then v="${v#\'}"; v="${v%\'}"; fi
    # The caller's environment wins (`OS2VM_DROP_SESSION_EVERY=0 just test-os os2vm` runs the
    # lossless lane); the profile supplies every value the caller left unset.
    if [[ -n "${!k+x}" ]]; then
      echo "[info] proof-manifest($profile): $k=${!k} (caller; profile says $v)" >&2
      continue
    fi
    export "$k=$v"
    echo "[info] proof-manifest($profile): $k=$v" >&2
  done <<< "$env_lines"
}

# Apply profile-resolved env BEFORE the rest of the script reads its
# environment defaults (e.g. OS2VM_DROP_SESSION_EVERY, the relay's loss).
if pm_apply_profile_env "$PM_PROFILE"; then
  :
else
  echo "[warn] proof-manifest profile env not applied; continuing with raw env" >&2
fi

# ---------------------------------------------------------------------------
# Mirror-check helper: validates that the in-script mux_markers subset is
# present in the manifest's profile projection. Used by phase_mux below.
# ---------------------------------------------------------------------------
pm_mirror_subset_check() {
  local profile=${1:-os2vm}
  local label=$2
  shift 2
  [[ "$PM_MIRROR_CHECK" != "1" ]] && return 0
  local cli
  cli=$(pm_cli) || return 1
  local manifest_seq
  manifest_seq=$("$cli" list-markers --profile="$profile" --manifest="$NEXUS_PROOF_MANIFEST_PATH") || return 1
  local missing=""
  local m
  for m in "$@"; do
    if ! grep -qxF "$m" <<< "$manifest_seq"; then
      missing+=" '${m}'"
    fi
  done
  if [[ -n "$missing" ]]; then
    echo "[error] proof-manifest mirror-check ($label, profile=$profile): markers missing from manifest:$missing" >&2
    return 1
  fi
}

if [[ "${RUN_OS2VM:-0}" != "1" ]]; then
  echo "[error] RUN_OS2VM is not set to 1. Refusing to run 2-VM harness." >&2
  echo "[info] Usage: RUN_OS2VM=1 RUN_TIMEOUT=180s tools/os2vm.sh" >&2
  exit 2
fi

# ADR-0099: userspace is hard float, the kernel and the loader are integer-only.
TARGET=${TARGET:-riscv64gc-unknown-none-elf}
KERNEL_TARGET=${KERNEL_TARGET:-riscv64imac-unknown-none-elf}
# The workspace target: scripts/build.sh builds there (NEXUS_FORCE_WORKSPACE_TARGET).
BUILD_TARGET_DIR="$ROOT/target"
# ADR-0107 (amendment 2026-12-18): the shipped policy names no remote principal. This lane's two
# machines admit each other through its remote overlay — the test ids of their fixed MACs — which
# policyd's build reads from this variable. Exported for the whole run, so no step of the lane
# builds policyd without it; any other build (a lane, the board image) has no such variable and
# compiles an empty remote table.
export NEXUS_REMOTE_OVERLAY="$ROOT/policies/overlays/os2vm-remotes.toml"
RUN_TIMEOUT=${RUN_TIMEOUT:-180s}
AGENT_RUN_ID=${AGENT_RUN_ID:-os2vm--$(date +%Y-%m-%dT%H-%M-%S)}
DEBUG_SESSION_ID=${DEBUG_SESSION_ID:-17b977}
# AGENT_DEBUG_LOG / DEBUG_LOG_PATH defaults derive from LOG_DIR (set below).

set_default_if_unset() {
  local name=$1
  local value=$2
  if [[ -z "${!name+x}" ]]; then
    printf -v "$name" '%s' "$value"
  fi
}

OS2VM_PROFILE=${OS2VM_PROFILE:-debug}
case "$OS2VM_PROFILE" in
  debug)
    set_default_if_unset RUN_PHASE "end"
    set_default_if_unset OS2VM_SKIP_BUILD "0"
    set_default_if_unset OS2VM_EXIT_CODE_MODE "typed"
    set_default_if_unset OS2VM_SUMMARY_STDOUT "1"
    set_default_if_unset OS2VM_PCAP "on"
    ;;
  ci)
    set_default_if_unset RUN_PHASE "end"
    set_default_if_unset OS2VM_SKIP_BUILD "0"
    set_default_if_unset OS2VM_EXIT_CODE_MODE "typed"
    set_default_if_unset OS2VM_SUMMARY_STDOUT "1"
    set_default_if_unset OS2VM_PCAP "auto"
    ;;
  fast-local)
    set_default_if_unset RUN_PHASE "session"
    set_default_if_unset OS2VM_SKIP_BUILD "1"
    set_default_if_unset OS2VM_EXIT_CODE_MODE "typed"
    set_default_if_unset OS2VM_SUMMARY_STDOUT "1"
    set_default_if_unset OS2VM_PCAP "off"
    ;;
  *)
    echo "[warn] Unknown OS2VM_PROFILE='$OS2VM_PROFILE'; using debug defaults." >&2
    set_default_if_unset RUN_PHASE "end"
    set_default_if_unset OS2VM_SKIP_BUILD "0"
    set_default_if_unset OS2VM_EXIT_CODE_MODE "typed"
    set_default_if_unset OS2VM_SUMMARY_STDOUT "1"
    set_default_if_unset OS2VM_PCAP "on"
    ;;
esac

# 2-VM runs land beside all other QEMU runs: build/logs/os2vm--<timestamp>/
OS2VM_ARTIFACT_ROOT=${OS2VM_ARTIFACT_ROOT:-"$ROOT/build/logs"}
OS2VM_RUNS_DIR=${OS2VM_RUNS_DIR:-"$OS2VM_ARTIFACT_ROOT"}
LOG_DIR=${LOG_DIR:-"$OS2VM_RUNS_DIR/$AGENT_RUN_ID"}
AGENT_DEBUG_LOG=${AGENT_DEBUG_LOG:-"$LOG_DIR/hypothesis.json"}
DEBUG_LOG_PATH=${DEBUG_LOG_PATH:-"$LOG_DIR/hypothesis-session.jsonl"}
OS2VM_PCAP_BASENAME=${OS2VM_PCAP_BASENAME:-packets}
OS2VM_SUMMARY_JSON=${OS2VM_SUMMARY_JSON:-"$LOG_DIR/summary.json"}
OS2VM_SUMMARY_TXT=${OS2VM_SUMMARY_TXT:-"$LOG_DIR/summary.txt"}
OS2VM_RELEASE_BUNDLE_JSON=${OS2VM_RELEASE_BUNDLE_JSON:-"$LOG_DIR/release-evidence.json"}
OS2VM_PID_FILE=${OS2VM_PID_FILE:-"$LOG_DIR/pids.env"}
OS2VM_RESULT_FILE=${OS2VM_RESULT_FILE:-"$LOG_DIR/result.txt"}
OS2VM_RETENTION_ENABLE=${OS2VM_RETENTION_ENABLE:-1}
OS2VM_RETENTION_KEEP_SUCCESS=${OS2VM_RETENTION_KEEP_SUCCESS:-4}
OS2VM_RETENTION_KEEP_FAILURE=${OS2VM_RETENTION_KEEP_FAILURE:-12}
OS2VM_RETENTION_MAX_TOTAL_MB=${OS2VM_RETENTION_MAX_TOTAL_MB:-3072}
OS2VM_RETENTION_MAX_AGE_DAYS=${OS2VM_RETENTION_MAX_AGE_DAYS:-14}
OS2VM_SANDBOX_CACHE_GC=${OS2VM_SANDBOX_CACHE_GC:-auto}
OS2VM_SANDBOX_CACHE_DIR=${OS2VM_SANDBOX_CACHE_DIR:-/tmp/cursor-sandbox-cache}
OS2VM_SANDBOX_CACHE_MAX_MB=${OS2VM_SANDBOX_CACHE_MAX_MB:-1024}
OS2VM_SANDBOX_CACHE_TARGET_FREE_MB=${OS2VM_SANDBOX_CACHE_TARGET_FREE_MB:-1024}
OS2VM_SANDBOX_CACHE_MIN_AGE_SECS=${OS2VM_SANDBOX_CACHE_MIN_AGE_SECS:-1800}

A_MAC=${A_MAC:-52:54:00:12:34:0a}
B_MAC=${B_MAC:-52:54:00:12:34:0b}

# The link (TASK-0331 P0): each node speaks `-netdev dgram` to `nx lab link`, the host relay
# that forwards Ethernet frames A<->B and drops every Nth bus-session frame per direction when
# OS2VM_DROP_SESSION_EVERY > 0 (QEMU has no loss filter; loss inside a guest would be a knob the
# proof turns itself). Four localhost ports from OS2VM_LINK_PORT: A's local, the relay's side
# for A, B's local, the relay's side for B. Its counters land in link-summary.json.
OS2VM_LINK_PORT=${OS2VM_LINK_PORT:-37100}
OS2VM_DROP_SESSION_EVERY=${OS2VM_DROP_SESSION_EVERY:-0}
LINK_A_LOCAL=$OS2VM_LINK_PORT
LINK_A_RELAY=$((OS2VM_LINK_PORT + 1))
LINK_B_LOCAL=$((OS2VM_LINK_PORT + 2))
LINK_B_RELAY=$((OS2VM_LINK_PORT + 3))
NETDEV_A=${NETDEV_A:-"-netdev dgram,id=n0,local.type=inet,local.host=127.0.0.1,local.port=${LINK_A_LOCAL},remote.type=inet,remote.host=127.0.0.1,remote.port=${LINK_A_RELAY}"}
NETDEV_B=${NETDEV_B:-"-netdev dgram,id=n0,local.type=inet,local.host=127.0.0.1,local.port=${LINK_B_LOCAL},remote.type=inet,remote.host=127.0.0.1,remote.port=${LINK_B_RELAY}"}
LINK_SUMMARY_JSON="$LOG_DIR/link-summary.json"
PID_LINK=""

start_link() {
  (cd "$ROOT" && env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo build -q --release -p nx)
  "$ROOT/target/release/nx" lab link \
    --listen-a "127.0.0.1:${LINK_A_RELAY}" --to-a "127.0.0.1:${LINK_A_LOCAL}" \
    --listen-b "127.0.0.1:${LINK_B_RELAY}" --to-b "127.0.0.1:${LINK_B_LOCAL}" \
    --drop-session-every "$OS2VM_DROP_SESSION_EVERY" --summary "$LINK_SUMMARY_JSON" \
    >"$LOG_DIR/link.txt" 2>&1 &
  PID_LINK=$!
}

UART_A="$LOG_DIR/uart-A.txt"
UART_B="$LOG_DIR/uart-B.txt"
HOST_A="$LOG_DIR/host-A.txt"
HOST_B="$LOG_DIR/host-B.txt"
PCAP_A="$LOG_DIR/${OS2VM_PCAP_BASENAME}-A.pcap"
PCAP_B="$LOG_DIR/${OS2VM_PCAP_BASENAME}-B.pcap"

mkdir -p "$OS2VM_RUNS_DIR" "$LOG_DIR"
if [[ -z "${TMPDIR:-}" ]]; then
  export TMPDIR="$LOG_DIR/tmp"
fi
mkdir -p "$TMPDIR"
mkdir -p "$(dirname "$DEBUG_LOG_PATH")" "$(dirname "$AGENT_DEBUG_LOG")"
: >"$UART_A"
: >"$UART_B"
: >"$HOST_A"
: >"$HOST_B"
if [[ "$OS2VM_PCAP" == "1" || "$OS2VM_PCAP" == "on" || "$OS2VM_PCAP" == "auto" ]]; then
  : >"$PCAP_A"
  : >"$PCAP_B"
fi

#region agent log
agent_debug_log() {
  local hypothesis_id=$1
  local location=$2
  local message=$3
  local data=$4
  printf '{"id":"log_%s_%s","runId":"%s","hypothesisId":"%s","location":"%s","message":"%s","data":%s,"timestamp":%s}\n' \
    "$(date +%s%N)" "$hypothesis_id" "$AGENT_RUN_ID" "$hypothesis_id" "$location" "$message" "$data" "$(date +%s%3N)" >>"$AGENT_DEBUG_LOG"
}
#endregion

#region agent session log
agent_session_log() {
  local hypothesis_id=$1
  local location=$2
  local message=$3
  local data_json=$4
  local ts
  ts=$(date +%s%3N 2>/dev/null || date +%s000)
  printf '{"sessionId":"%s","id":"log_%s_%s","timestamp":%s,"location":"%s","message":"%s","data":%s,"runId":"%s","hypothesisId":"%s"}\n' \
    "$DEBUG_SESSION_ID" "$ts" "$hypothesis_id" "$ts" "$location" "$message" "$data_json" "$AGENT_RUN_ID" "$hypothesis_id" >>"$DEBUG_LOG_PATH"
}
#endregion

parse_timeout_seconds() {
  local raw=$1
  local value
  local unit
  if [[ "$raw" =~ ^([0-9]+)([smh]?)$ ]]; then
    value=${BASH_REMATCH[1]}
    unit=${BASH_REMATCH[2]}
    case "$unit" in
      m) echo $(( value * 60 )) ;;
      h) echo $(( value * 3600 )) ;;
      *) echo "$value" ;;
    esac
    return 0
  fi
  echo 180
}

now_ms() {
  date +%s%3N 2>/dev/null || echo "$(( $(date +%s) * 1000 ))"
}

json_escape() {
  local s=${1:-}
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  s=${s//$'\n'/\\n}
  s=${s//$'\r'/\\r}
  printf '%s' "$s"
}

count_marker() {
  local file=$1
  local pattern=$2
  local c
  c=$(grep -c "$pattern" "$file" 2>/dev/null || true)
  if [[ -z "$c" ]]; then
    c=0
  fi
  echo "$c"
}

file_mtime_or_zero() {
  local p=$1
  if [[ -f "$p" ]]; then
    stat -c %Y "$p" 2>/dev/null || echo 0
  else
    echo 0
  fi
}

marker_line() {
  local file=$1
  local pattern=$2
  grep -n "$pattern" "$file" 2>/dev/null | head -n1 | cut -d: -f1 || true
}

RUN_TIMEOUT_SECS=$(parse_timeout_seconds "$RUN_TIMEOUT")
if (( RUN_TIMEOUT_SECS <= 0 )); then
  RUN_TIMEOUT_SECS=180
fi

resolve_timeout_secs() {
  local raw=$1
  local fallback=$2
  local s
  if [[ -z "$raw" ]]; then
    echo "$fallback"
    return 0
  fi
  s=$(parse_timeout_seconds "$raw")
  if ! [[ "$s" =~ ^[0-9]+$ ]]; then
    echo "$fallback"
    return 0
  fi
  if (( s <= 0 )); then
    s=$fallback
  fi
  if (( s > RUN_TIMEOUT_SECS )); then
    s=$RUN_TIMEOUT_SECS
  fi
  echo "$s"
}

resolve_timeout_secs_uncapped() {
  local raw=$1
  local fallback=$2
  local s
  if [[ -z "$raw" ]]; then
    echo "$fallback"
    return 0
  fi
  s=$(parse_timeout_seconds "$raw")
  if ! [[ "$s" =~ ^[0-9]+$ ]]; then
    echo "$fallback"
    return 0
  fi
  if (( s <= 0 )); then
    s=$fallback
  fi
  echo "$s"
}

df_available_kb() {
  local path=$1
  if ! command -v df >/dev/null 2>&1; then
    echo -1
    return 0
  fi
  df -Pk "$path" 2>/dev/null | awk 'NR==2 {print $4}' || echo -1
}

is_pid_alive() {
  local pid=${1:-}
  if [[ -z "$pid" ]]; then
    return 1
  fi
  kill -0 "$pid" 2>/dev/null
}

sanitize_run_tag() {
  local raw=$1
  local cleaned
  cleaned=$(echo "$raw" | tr -cd '[:alnum:]_-' )
  if [[ -z "$cleaned" ]]; then
    cleaned="os2vmrun"
  fi
  echo "$cleaned"
}

RUN_TAG=$(sanitize_run_tag "$AGENT_RUN_ID")

qemu_name_for_node() {
  local node=$1
  echo "os2vm-${RUN_TAG}-${node}"
}

terminate_pid() {
  local pid=${1:-}
  local grace_secs=${2:-5}
  if [[ -z "$pid" ]]; then
    return 0
  fi
  if ! is_pid_alive "$pid"; then
    return 0
  fi
  kill "$pid" 2>/dev/null || true
  local deadline=$(( $(date +%s) + grace_secs ))
  while is_pid_alive "$pid"; do
    if (( $(date +%s) >= deadline )); then
      break
    fi
    sleep 1
  done
  if is_pid_alive "$pid"; then
    kill -9 "$pid" 2>/dev/null || true
    sleep 1
  fi
}

terminate_named_qemu() {
  local qemu_name=$1
  local pids=""
  pids=$(pgrep -f "qemu-system-riscv64.*-name[[:space:]]${qemu_name}" 2>/dev/null || true)
  if [[ -z "$pids" ]]; then
    return 0
  fi
  local pid
  while IFS= read -r pid; do
    [[ -z "$pid" ]] && continue
    terminate_pid "$pid" 4
  done <<<"$pids"
}

persist_pid_snapshot() {
  cat >"$OS2VM_PID_FILE" <<EOF
RUN_ID=$AGENT_RUN_ID
PID_A=$PID_A
PID_B=$PID_B
EOF
}

cleanup_stale_pid_records() {
  local pid_file
  local run_id
  local pid_a
  local pid_b
  local cmd
  shopt -s nullglob
  for pid_file in "$OS2VM_RUNS_DIR"/os2vm--*/pids.env; do
    [[ "$pid_file" == "$OS2VM_PID_FILE" ]] && continue
    run_id=""
    pid_a=""
    pid_b=""
    while IFS='=' read -r key value; do
      case "$key" in
        RUN_ID) run_id="$value" ;;
        PID_A) pid_a="$value" ;;
        PID_B) pid_b="$value" ;;
      esac
    done <"$pid_file"
    if [[ "$run_id" == "$AGENT_RUN_ID" ]]; then
      continue
    fi
    for pid in "$pid_a" "$pid_b"; do
      [[ -z "$pid" ]] && continue
      if ! is_pid_alive "$pid"; then
        continue
      fi
      cmd=$(ps -o args= -p "$pid" 2>/dev/null || true)
      if [[ "$cmd" == *"qemu-system-riscv64"* && "$cmd" == *"os2vm-"* ]]; then
        terminate_pid "$pid" 4
      fi
    done
  done
  shopt -u nullglob
}

sandbox_cache_usage_kb() {
  local cache_root=$1
  if [[ ! -d "$cache_root" ]]; then
    echo 0
    return 0
  fi
  du -sk "$cache_root" 2>/dev/null | awk '{print $1}' || echo 0
}

gc_sandbox_cache() {
  local mode=${OS2VM_SANDBOX_CACHE_GC:-auto}
  local cache_root=${OS2VM_SANDBOX_CACHE_DIR:-/tmp/cursor-sandbox-cache}
  case "$mode" in
    off|OFF|0|false|FALSE)
      return 0
      ;;
    on|ON|1|true|TRUE)
      mode="on"
      ;;
    auto|AUTO|*)
      mode="auto"
      ;;
  esac
  if [[ ! -d "$cache_root" ]]; then
    return 0
  fi

  local max_cache_kb=$(( OS2VM_SANDBOX_CACHE_MAX_MB * 1024 ))
  local target_free_kb=$(( OS2VM_SANDBOX_CACHE_TARGET_FREE_MB * 1024 ))
  local min_age_secs=${OS2VM_SANDBOX_CACHE_MIN_AGE_SECS:-1800}
  local cache_kb
  local tmp_free_kb
  cache_kb=$(sandbox_cache_usage_kb "$cache_root")
  tmp_free_kb=$(df_available_kb /tmp)

  local need_gc=0
  if [[ "$mode" == "on" ]]; then
    need_gc=1
  elif (( cache_kb > max_cache_kb )); then
    need_gc=1
  elif [[ "$tmp_free_kb" =~ ^[0-9]+$ ]] && (( tmp_free_kb >= 0 && tmp_free_kb < target_free_kb )); then
    need_gc=1
  fi
  if (( need_gc == 0 )); then
    return 0
  fi

  local now
  now=$(date +%s)
  local -a entries=()
  shopt -s nullglob
  entries=( "$cache_root"/* )
  shopt -u nullglob
  if (( ${#entries[@]} == 0 )); then
    return 0
  fi
  IFS=$'\n' entries=($(ls -1dt "${entries[@]}" 2>/dev/null || true))
  unset IFS

  local idx
  local entry
  local mtime
  local age
  local removed=0
  local before_kb=$cache_kb
  for (( idx=${#entries[@]} - 1; idx>=0; idx-- )); do
    entry=${entries[$idx]}
    [[ -e "$entry" ]] || continue
    mtime=$(stat -c %Y "$entry" 2>/dev/null || echo "$now")
    age=$(( now - mtime ))
    if [[ "$mode" == "auto" ]] && (( age < min_age_secs )); then
      continue
    fi
    rm -rf "$entry" 2>/dev/null || true
    removed=$(( removed + 1 ))
    cache_kb=$(sandbox_cache_usage_kb "$cache_root")
    tmp_free_kb=$(df_available_kb /tmp)
    if (( cache_kb <= max_cache_kb )); then
      if ! [[ "$tmp_free_kb" =~ ^[0-9]+$ ]] || (( tmp_free_kb >= target_free_kb )); then
        break
      fi
    fi
  done

  if (( removed > 0 )); then
    echo "[info] sandbox cache gc: removed=${removed} before_kb=${before_kb} after_kb=${cache_kb} tmp_free_kb=${tmp_free_kb}"
    # #region agent log
    agent_session_log "GC" "tools/os2vm.sh:gc_sandbox_cache" "sandbox cache gc run" "{\"mode\":\"$mode\",\"cacheDir\":\"$cache_root\",\"removed\":$removed,\"beforeKb\":$before_kb,\"afterKb\":$cache_kb,\"tmpFreeKb\":$tmp_free_kb,\"maxCacheKb\":$max_cache_kb,\"targetFreeKb\":$target_free_kb,\"minAgeSecs\":$min_age_secs}"
    # #endregion
  fi
}

MARKER_TIMEOUT_LEGACY=${MARKER_TIMEOUT:-$RUN_TIMEOUT_SECS}
MARKER_TIMEOUT_DEFAULT=$(resolve_timeout_secs "$MARKER_TIMEOUT_LEGACY" "$RUN_TIMEOUT_SECS")
MARKER_TIMEOUT_DISCOVERY_SECS=$(resolve_timeout_secs "${OS2VM_MARKER_TIMEOUT_DISCOVERY:-}" "$MARKER_TIMEOUT_DEFAULT")
MARKER_TIMEOUT_SESSION_SECS=$(resolve_timeout_secs "${OS2VM_MARKER_TIMEOUT_SESSION:-}" "$MARKER_TIMEOUT_DEFAULT")
MARKER_TIMEOUT_MUX_SECS=$(resolve_timeout_secs "${OS2VM_MARKER_TIMEOUT_MUX:-}" "$MARKER_TIMEOUT_DEFAULT")
MARKER_TIMEOUT_REMOTE_SECS=$(resolve_timeout_secs "${OS2VM_MARKER_TIMEOUT_REMOTE:-}" "$MARKER_TIMEOUT_DEFAULT")
# Phase-D style deterministic runtime budgets (opt-out via OS2VM_BUDGET_ENABLE=0).
OS2VM_BUDGET_ENABLE=${OS2VM_BUDGET_ENABLE:-1}
OS2VM_BUDGET_DISCOVERY_MS=${OS2VM_BUDGET_DISCOVERY_MS:-15000}
OS2VM_BUDGET_SESSION_MS=${OS2VM_BUDGET_SESSION_MS:-5000}
OS2VM_BUDGET_MUX_MS=${OS2VM_BUDGET_MUX_MS:-5000}
# Remote: from the mux session to the last remote line — node A's selftest ladder up to its
# remote phase (~50 s) plus the bus ladder itself (~10 s); measured 62.5 s on 2026-12-11
# (build/logs/os2vm--2026-12-11T10-30-21), budget with margin.
OS2VM_BUDGET_REMOTE_MS=${OS2VM_BUDGET_REMOTE_MS:-90000}
OS2VM_BUDGET_TOTAL_MS=${OS2VM_BUDGET_TOTAL_MS:-120000}
# Phase-E style bounded soak stability gate (opt-out via OS2VM_SOAK_ENABLE=0).
OS2VM_SOAK_ENABLE=${OS2VM_SOAK_ENABLE:-1}
OS2VM_SOAK_DURATION_SECS=$(resolve_timeout_secs_uncapped "${OS2VM_SOAK_DURATION:-15s}" "15")
if (( OS2VM_SOAK_DURATION_SECS < 0 )); then
  OS2VM_SOAK_DURATION_SECS=0
fi
OS2VM_SOAK_ROUNDS=${OS2VM_SOAK_ROUNDS:-1}
if ! [[ "$OS2VM_SOAK_ROUNDS" =~ ^[0-9]+$ ]]; then
  OS2VM_SOAK_ROUNDS=1
fi
if (( OS2VM_SOAK_ROUNDS < 1 )); then
  OS2VM_SOAK_ROUNDS=1
fi
# QEMU lifetime must outlive phase-gated waits; otherwise nodes can terminate before session/remote markers.
QEMU_TIMEOUT_SECS=$(resolve_timeout_secs_uncapped "${OS2VM_QEMU_TIMEOUT:-}" "$(( RUN_TIMEOUT_SECS * 4 ))")
if (( QEMU_TIMEOUT_SECS < RUN_TIMEOUT_SECS )); then
  QEMU_TIMEOUT_SECS=$RUN_TIMEOUT_SECS
fi

LAST_WAIT_HIT_MS=""
LAST_WAIT_LINE=""
LAST_WAIT_A_LINE=""
LAST_WAIT_B_LINE=""

wait_marker() {
  local file=$1
  local pattern=$2
  local terminal_pattern=${3:-}
  local timeout_secs=$4
  local deadline=$(( $(date +%s) + timeout_secs ))
  LAST_WAIT_HIT_MS=""
  LAST_WAIT_LINE=""
  while (( $(date +%s) < deadline )); do
    if [[ -s "$file" ]] && grep -q "$pattern" "$file" 2>/dev/null; then
      LAST_WAIT_HIT_MS=$(now_ms)
      LAST_WAIT_LINE=$(marker_line "$file" "$pattern")
      return 0
    fi
    if [[ -n "$terminal_pattern" ]] && [[ -s "$file" ]] && grep -q "$terminal_pattern" "$file" 2>/dev/null; then
      return 2
    fi
    sleep 1
  done
  return 1
}

wait_dual_markers() {
  local file_a=$1
  local pattern_a=$2
  local file_b=$3
  local pattern_b=$4
  local terminal_pattern=${5:-}
  local timeout_secs=$6
  local pid_a=${7:-}
  local pid_b=${8:-}
  local deadline=$(( $(date +%s) + timeout_secs ))
  local started_at=$(date +%s)
  local next_progress_at=$(( started_at + 5 ))
  LAST_WAIT_A_LINE=""
  LAST_WAIT_B_LINE=""

  while (( $(date +%s) < deadline )); do
    local a_ok=0
    local b_ok=0

    if [[ -s "$file_a" ]] && grep -q "$pattern_a" "$file_a" 2>/dev/null; then
      a_ok=1
      LAST_WAIT_A_LINE=$(marker_line "$file_a" "$pattern_a")
    fi
    if [[ -s "$file_b" ]] && grep -q "$pattern_b" "$file_b" 2>/dev/null; then
      b_ok=1
      LAST_WAIT_B_LINE=$(marker_line "$file_b" "$pattern_b")
    fi

    if (( a_ok == 1 && b_ok == 1 )); then
      LAST_WAIT_HIT_MS=$(now_ms)
      return 0
    fi

    if (( $(date +%s) >= next_progress_at )); then
      local now_ts
      local elapsed
      local remaining
      now_ts=$(date +%s)
      elapsed=$(( now_ts - started_at ))
      remaining=$(( deadline - now_ts ))
      if (( remaining < 0 )); then
        remaining=0
      fi
      echo "[wait] cross-vm markers pending: A=$a_ok B=$b_ok elapsed=${elapsed}s remaining=${remaining}s"
      next_progress_at=$(( now_ts + 5 ))
    fi

    if [[ -n "$terminal_pattern" ]]; then
      if (( a_ok == 0 )) && [[ -s "$file_a" ]] && grep -q "$terminal_pattern" "$file_a" 2>/dev/null; then
        return 2
      fi
      if (( b_ok == 0 )) && [[ -s "$file_b" ]] && grep -q "$terminal_pattern" "$file_b" 2>/dev/null; then
        return 3
      fi
    fi
    if (( a_ok == 0 )) && [[ -n "$pid_a" ]] && ! is_pid_alive "$pid_a"; then
      return 2
    fi
    if (( b_ok == 0 )) && [[ -n "$pid_b" ]] && ! is_pid_alive "$pid_b"; then
      return 3
    fi

    sleep 1
  done

  return 1
}

declare -a PHASE_ORDER=("build" "launch" "discovery" "session" "mux" "remote" "perf" "soak" "end")
declare -A PHASE_START_MS
declare -A PHASE_END_MS
declare -A PHASE_DURATION_MS
declare -A PHASE_STATUS
declare -A MARKER_LINES
declare -A EVIDENCE
declare -A PCAP_STATS

phase_index() {
  local needle=$1
  local i=0
  for p in "${PHASE_ORDER[@]}"; do
    if [[ "$p" == "$needle" ]]; then
      echo "$i"
      return 0
    fi
    i=$(( i + 1 ))
  done
  echo "-1"
}

TARGET_PHASE_INDEX=$(phase_index "$RUN_PHASE")
if (( TARGET_PHASE_INDEX < 0 )); then
  echo "[error] Unknown RUN_PHASE='$RUN_PHASE' (supported: ${PHASE_ORDER[*]})" >&2
  exit 2
fi

phase_should_run() {
  local idx
  idx=$(phase_index "$1")
  (( idx >= 0 && idx <= TARGET_PHASE_INDEX ))
}

phase_begin() {
  local phase=$1
  PHASE_START_MS["$phase"]=$(now_ms)
  PHASE_STATUS["$phase"]="running"
  echo "[info] Phase start: $phase"
}

phase_finish() {
  local phase=$1
  local status=$2
  local end_ms
  local start_ms
  end_ms=$(now_ms)
  start_ms=${PHASE_START_MS["$phase"]:-$end_ms}
  PHASE_END_MS["$phase"]=$end_ms
  PHASE_DURATION_MS["$phase"]=$(( end_ms - start_ms ))
  PHASE_STATUS["$phase"]=$status
  echo "[info] Phase done: $phase status=$status duration_ms=${PHASE_DURATION_MS["$phase"]}"
}

OS2VM_PCAP_MODE="off"
case "$OS2VM_PCAP" in
  0|off|OFF|false|FALSE)
    OS2VM_PCAP_MODE="off"
    ;;
  1|on|ON|true|TRUE)
    OS2VM_PCAP_MODE="on"
    ;;
  auto|AUTO)
    OS2VM_PCAP_MODE="auto"
    ;;
  *)
    echo "[warn] Unknown OS2VM_PCAP='$OS2VM_PCAP', using 'off'." >&2
    OS2VM_PCAP_MODE="off"
    ;;
esac
ENABLE_PCAP_CAPTURE=0
if [[ "$OS2VM_PCAP_MODE" == "on" || "$OS2VM_PCAP_MODE" == "auto" ]]; then
  ENABLE_PCAP_CAPTURE=1
fi

RESULT="running"
FAILED_PHASE=""
MISSING_MARKER=""
ERROR_CODE=""
ERROR_NODE=""
ERROR_SUBSYSTEM=""
ERROR_MESSAGE=""
ERROR_HINT=""
ERROR_CONFIDENCE="0.00"
ERROR_TYPED_EXIT=1
FINAL_EXIT_CODE=0
PID_A=""
PID_B=""
QEMU_EXIT_A="not_started"
QEMU_EXIT_B="not_started"
CLEANUP_DONE=0
TCPDUMP_AVAILABLE=0
if command -v tcpdump >/dev/null 2>&1; then
  TCPDUMP_AVAILABLE=1
fi

apply_error_matrix() {
  case "$ERROR_CODE" in
    OS2VM_E_DISCOVERY_TIMEOUT)
      ERROR_SUBSYSTEM="dsoftbusd/discovery"
      ERROR_HINT="check discovery announce/recv flow and UDP port 37020 packet path"
      ERROR_CONFIDENCE="0.78"
      ERROR_TYPED_EXIT=31
      ;;
    OS2VM_E_DISCOVERY_NODE_A_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-a"
      ERROR_HINT="node A reached terminal marker before discovery success"
      ERROR_CONFIDENCE="0.88"
      ERROR_TYPED_EXIT=32
      ;;
    OS2VM_E_DISCOVERY_NODE_B_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-b"
      ERROR_HINT="node B reached terminal marker before discovery success"
      ERROR_CONFIDENCE="0.88"
      ERROR_TYPED_EXIT=33
      ;;
    OS2VM_E_SESSION_TIMEOUT)
      ERROR_SUBSYSTEM="dsoftbusd/session"
      ERROR_HINT="session marker missing; inspect transport connect/accept and handshake steps"
      ERROR_CONFIDENCE="0.72"
      ERROR_TYPED_EXIT=41
      ;;
    OS2VM_E_SESSION_NODE_A_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-a"
      ERROR_HINT="node A reached terminal marker before cross-vm session success"
      ERROR_CONFIDENCE="0.88"
      ERROR_TYPED_EXIT=42
      ;;
    OS2VM_E_SESSION_NODE_B_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-b"
      ERROR_HINT="node B reached terminal marker before cross-vm session success"
      ERROR_CONFIDENCE="0.88"
      ERROR_TYPED_EXIT=43
      ;;
    OS2VM_E_SESSION_NO_SYN)
      ERROR_SUBSYSTEM="netstackd/connect"
      ERROR_HINT="no SYN seen in PCAP; inspect dial issuance and netstack connect path"
      ERROR_CONFIDENCE="0.92"
      ERROR_TYPED_EXIT=44
      ;;
    OS2VM_E_SESSION_NO_SYNACK)
      ERROR_SUBSYSTEM="netstackd/accept-or-network"
      ERROR_HINT="SYN seen without SYN-ACK; inspect peer listen readiness and link path"
      ERROR_CONFIDENCE="0.90"
      ERROR_TYPED_EXIT=45
      ;;
    OS2VM_E_MUX_TIMEOUT)
      ERROR_SUBSYSTEM="dsoftbusd/mux-crossvm"
      ERROR_HINT="cross-vm mux marker ladder timed out; inspect mux handshake/data flow in both nodes"
      ERROR_CONFIDENCE="0.84"
      ERROR_TYPED_EXIT=46
      ;;
    OS2VM_E_MUX_NODE_A_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-a"
      ERROR_HINT="node A ended before cross-vm mux marker ladder completed"
      ERROR_CONFIDENCE="0.90"
      ERROR_TYPED_EXIT=47
      ;;
    OS2VM_E_MUX_NODE_B_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-b"
      ERROR_HINT="node B ended before cross-vm mux marker ladder completed"
      ERROR_CONFIDENCE="0.90"
      ERROR_TYPED_EXIT=48
      ;;
    OS2VM_E_PERF_BUDGET_DISCOVERY)
      ERROR_SUBSYSTEM="dsoftbusd/perf-discovery"
      ERROR_HINT="discovery phase exceeded deterministic budget; inspect discovery churn and retries"
      ERROR_CONFIDENCE="0.91"
      ERROR_TYPED_EXIT=81
      ;;
    OS2VM_E_PERF_BUDGET_SESSION)
      ERROR_SUBSYSTEM="dsoftbusd/perf-session"
      ERROR_HINT="session phase exceeded deterministic budget; inspect dial/accept/handshake latency"
      ERROR_CONFIDENCE="0.91"
      ERROR_TYPED_EXIT=82
      ;;
    OS2VM_E_PERF_BUDGET_MUX)
      ERROR_SUBSYSTEM="dsoftbusd/perf-mux"
      ERROR_HINT="cross-vm mux ladder exceeded deterministic budget; inspect mux roundtrip flow"
      ERROR_CONFIDENCE="0.91"
      ERROR_TYPED_EXIT=83
      ;;
    OS2VM_E_PERF_BUDGET_REMOTE)
      ERROR_SUBSYSTEM="dsoftbusd/perf-remote"
      ERROR_HINT="remote proxy phase exceeded deterministic budget; inspect remote fs/rpc path latency"
      ERROR_CONFIDENCE="0.91"
      ERROR_TYPED_EXIT=84
      ;;
    OS2VM_E_PERF_BUDGET_TOTAL)
      ERROR_SUBSYSTEM="dsoftbusd/perf-total"
      ERROR_HINT="total 2-VM runtime exceeded deterministic budget; inspect cross-phase regressions"
      ERROR_CONFIDENCE="0.90"
      ERROR_TYPED_EXIT=85
      ;;
    OS2VM_E_SOAK_NODE_A_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-a"
      ERROR_HINT="node A terminated during bounded soak window"
      ERROR_CONFIDENCE="0.92"
      ERROR_TYPED_EXIT=86
      ;;
    OS2VM_E_SOAK_NODE_B_ENDED)
      ERROR_SUBSYSTEM="selftest-client/node-b"
      ERROR_HINT="node B terminated during bounded soak window"
      ERROR_CONFIDENCE="0.92"
      ERROR_TYPED_EXIT=87
      ;;
    OS2VM_E_SOAK_FAIL_MARKER)
      ERROR_SUBSYSTEM="dsoftbusd/soak-guard"
      ERROR_HINT="fail/panic marker appeared during bounded soak window; inspect UART logs"
      ERROR_CONFIDENCE="0.95"
      ERROR_TYPED_EXIT=88
      ;;
    OS2VM_E_REMOTE_RESOLVE_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-resolve"
      ERROR_HINT="remote resolve marker missing; inspect proxy dependency and resolve RPC path"
      ERROR_CONFIDENCE="0.82"
      ERROR_TYPED_EXIT=51
      ;;
    OS2VM_E_REMOTE_QUERY_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-query"
      ERROR_HINT="remote query marker missing; inspect bundle-list proxy request/response path"
      ERROR_CONFIDENCE="0.82"
      ERROR_TYPED_EXIT=52
      ;;
    OS2VM_E_REMOTE_PKGFS_STAT_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-packagefs-stat"
      ERROR_HINT="remote pkgfs STAT marker missing; inspect packagefs resolve/status path"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=53
      ;;
    OS2VM_E_REMOTE_PKGFS_OPEN_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-packagefs-open"
      ERROR_HINT="remote pkgfs OPEN marker missing; inspect open handle allocation/limits"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=54
      ;;
    OS2VM_E_REMOTE_PKGFS_READ_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-packagefs-read"
      ERROR_HINT="remote pkgfs READ marker missing; inspect read transport and status mapping"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=55
      ;;
    OS2VM_E_REMOTE_PKGFS_CLOSE_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-packagefs-close"
      ERROR_HINT="remote pkgfs CLOSE marker missing; inspect close status and handle lifecycle"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=56
      ;;
    OS2VM_E_REMOTE_PKGFS_FLOW_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-packagefs"
      ERROR_HINT="remote packagefs final flow marker missing; inspect step ladder and selftest loop"
      ERROR_CONFIDENCE="0.84"
      ERROR_TYPED_EXIT=57
      ;;
    OS2VM_E_REMOTE_SERVED_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-node-b"
      ERROR_HINT="node B did not emit remote packagefs served marker"
      ERROR_CONFIDENCE="0.84"
      ERROR_TYPED_EXIT=58
      ;;
    OS2VM_E_REMOTE_STATEFS_FLOW_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-statefs"
      ERROR_HINT="remote statefs final flow marker missing; inspect statefs proxy and backend path"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=60
      ;;
    OS2VM_E_REMOTE_STATEFS_SERVED_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/remote-proxy-statefs-node-b"
      ERROR_HINT="node B did not emit remote statefs served marker"
      ERROR_CONFIDENCE="0.86"
      ERROR_TYPED_EXIT=65
      ;;
    OS2VM_E_REMOTE_NEGATIVE_MARKER)
      ERROR_SUBSYSTEM="selftest-client/remote"
      ERROR_HINT="remote FAIL marker observed despite success ladder; treat as fake-green contradiction"
      ERROR_CONFIDENCE="0.96"
      ERROR_TYPED_EXIT=66
      ;;
    OS2VM_E_REMOTE_TRANSFER_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/diag-transfer"
      ERROR_HINT="node A's diag transfer, its recovery/backpressure deltas or ping missing; read 'SELFTEST: quic transfer stats' on A and 'bus stats' on both"
      ERROR_CONFIDENCE="0.84"
      ERROR_TYPED_EXIT=59
      ;;
    OS2VM_E_REMOTE_ACL_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/admission"
      ERROR_HINT="the intruder burst (node B) or its refusal on node A missing; check 'SELFTEST: intruder' on B and '!cap-deny' for 239.42.0.1:37020 / :34567"
      ERROR_CONFIDENCE="0.84"
      ERROR_TYPED_EXIT=63
      ;;
    OS2VM_E_REMOTE_TRACE_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/trace"
      ERROR_HINT="the cross-node trace missing; node B's 'trace context propagated' and its dsoftbusd.trace logd record"
      ERROR_CONFIDENCE="0.82"
      ERROR_TYPED_EXIT=64
      ;;
    OS2VM_E_REMOTE_OBS_MISSING)
      ERROR_SUBSYSTEM="dsoftbusd/obs"
      ERROR_HINT="an obs read, its acl/rate refusal or node B's record missing; check 'obs: scrape rejected' on both nodes"
      ERROR_CONFIDENCE="0.82"
      ERROR_TYPED_EXIT=67
      ;;
    OS2VM_E_LINK_NO_LOSS)
      ERROR_SUBSYSTEM="host/link"
      ERROR_HINT="the lossy lane dropped no session frame in a direction; inspect link-summary.json and link.txt"
      ERROR_CONFIDENCE="0.95"
      ERROR_TYPED_EXIT=69
      ;;
    OS2VM_E_CHAIN_CONTRACT)
      ERROR_SUBSYSTEM="contract/markers"
      ERROR_HINT="a line of tools/nx/chains/markers.txt (group os2vm) is missing in a node's UART; see chain-contract-A.txt / -B.txt in the run dir"
      ERROR_CONFIDENCE="0.95"
      ERROR_TYPED_EXIT=73
      ;;
    OS2VM_E_BUILD_ARTIFACT_MISSING)
      ERROR_SUBSYSTEM="build/artifacts"
      ERROR_HINT="required build artifacts missing; run build phase or verify target dir"
      ERROR_CONFIDENCE="0.98"
      ERROR_TYPED_EXIT=61
      ;;
    OS2VM_E_HOST_ENOSPC)
      ERROR_SUBSYSTEM="host/storage"
      ERROR_HINT="insufficient free disk space for build/log/tmp paths"
      ERROR_CONFIDENCE="0.99"
      ERROR_TYPED_EXIT=62
      ;;
    OS2VM_E_LAUNCH_LINK_FAILED)
      ERROR_SUBSYSTEM="host/link"
      ERROR_HINT="the nx lab link relay did not start; inspect link.txt (a port of OS2VM_LINK_PORT..+3 in use?)"
      ERROR_CONFIDENCE="0.95"
      ERROR_TYPED_EXIT=70
      ;;
    OS2VM_E_LAUNCH_NODE_A_FAILED)
      ERROR_SUBSYSTEM="qemu/launch"
      ERROR_HINT="node A did not start; inspect host-A.txt and qemu invocation"
      ERROR_CONFIDENCE="0.99"
      ERROR_TYPED_EXIT=71
      ;;
    OS2VM_E_LAUNCH_NODE_B_FAILED)
      ERROR_SUBSYSTEM="qemu/launch"
      ERROR_HINT="node B did not start; inspect host-B.txt and qemu invocation"
      ERROR_CONFIDENCE="0.99"
      ERROR_TYPED_EXIT=72
      ;;
    *)
      ERROR_SUBSYSTEM="unknown"
      ERROR_HINT="inspect summary + UART + host logs for unexpected error"
      ERROR_CONFIDENCE="0.40"
      ERROR_TYPED_EXIT=99
      ;;
  esac
}

set_failure() {
  local code=$1
  local phase=$2
  local node=$3
  local message=$4
  if [[ "$RESULT" == "failed" ]]; then
    return 0
  fi
  RESULT="failed"
  ERROR_CODE=$code
  FAILED_PHASE=$phase
  ERROR_NODE=$node
  ERROR_MESSAGE=$message
  apply_error_matrix
}

resolve_exit_code() {
  if [[ "$RESULT" == "success" ]]; then
    echo 0
    return 0
  fi
  if [[ "$OS2VM_EXIT_CODE_MODE" == "typed" ]]; then
    echo "$ERROR_TYPED_EXIT"
  else
    echo 1
  fi
}

set_env_var() {
  local name=$1
  local value=$2
  printf -v "$name" '%s' "$value"
  export "$name"
}

# ADR-0081 / TASK-0331 P0: the lane boots the ONE image — the payload and system volume
# `scripts/build.sh` builds for `just test-os` and the board (init's hand-off files, the
# services spawned from the verified volume). A lane never assembles a system of its own: the
# private builder this script had proved a different system and broke when the image grew.
build_os_once() {
  (
    cd "$ROOT"
    export QEMU_SESSION_MODE="${QEMU_SESSION_MODE:-proof}"
    export LOG_DIR HYPOTHESIS_LOG="${HYPOTHESIS_LOG:-$LOG_DIR/hypothesis.json}"
    export RUN_ID="${RUN_ID:-os2vm-$(date +%s)-$$}"
    # shellcheck source=/dev/null
    source "$ROOT/scripts/build.sh"
    build_all
  )
}

# Each node is the single-VM launcher with its own disk, data seed, logs and machine name;
# only the link differs (`NETDEV_A`/`NETDEV_B`) and the MAC that picks the node's declared
# static address (netstackd `os/address.rs`). The launcher builds the node's disk under the
# shared disk lock, so the two nodes' image builds never interleave.
launch_qemu() {
  local name=$1
  local mac=$2
  local uart=$3
  local hostlog=$4
  local qemu_name
  qemu_name=$(qemu_name_for_node "$name")
  local netdev="$NETDEV_A" pcap="$PCAP_A"
  if [[ "$name" == "B" ]]; then
    netdev="$NETDEV_B"
    pcap="$PCAP_B"
  fi
  local device="-device virtio-net-device,netdev=n0,mac=$mac"
  if (( ENABLE_PCAP_CAPTURE == 1 )); then
    device+=" -object filter-dump,id=pcap${name}${RUN_TAG:-run},netdev=n0,file=${pcap}"
  fi
  NEXUS_SKIP_BUILD=1 \
  QEMU_NAME="$qemu_name" \
  LOG_DIR="$LOG_DIR" \
  UART_LOG="$uart" \
  QEMU_LOG="$LOG_DIR/qemu-${name}.stderr" \
  HYPOTHESIS_LOG="$LOG_DIR/hypothesis-${name}.json" \
  QEMU_BLK_IMG="$LOG_DIR/blk-${name}.img" \
  QEMU_BLK_LOCK_FILE="$LOG_DIR/.blk-${name}.lock" \
  QEMU_DATA_SEED="$LOG_DIR/data-seed-${name}.img" \
  INTERACTIVE_READY_SENTINEL="$LOG_DIR/.ready-${name}" \
  QEMU_NETDEV="$netdev" \
  QEMU_NETDEV_DEVICE="$device" \
  QEMU_DISPLAY_BACKEND=none \
  NEXUS_DISPLAY_BOOTSTRAP=0 \
  SMP="${SMP:-1}" \
  RUN_TIMEOUT="${QEMU_TIMEOUT_SECS}s" \
  RUN_UNTIL_MARKER=0 \
  QEMU_SESSION_MODE="${QEMU_SESSION_MODE:-proof}" \
    "$ROOT/scripts/qemu-launcher.sh" >"$hostlog" 2>&1 &
  echo $!
}

verify_required_artifacts() {
  local -a required=(
    "$BUILD_TARGET_DIR/$TARGET/release/netstackd"
    "$BUILD_TARGET_DIR/$TARGET/release/virtionetd"
    "$BUILD_TARGET_DIR/$TARGET/release/dsoftbusd"
    "$BUILD_TARGET_DIR/$TARGET/release/selftest-client"
    "$BUILD_TARGET_DIR/$TARGET/release/init-lite"
    "$BUILD_TARGET_DIR/$KERNEL_TARGET/release/neuron-boot"
    "$BUILD_TARGET_DIR/$KERNEL_TARGET/release/boot-payload.bin"
  )
  local missing=0
  for path in "${required[@]}"; do
    if [[ ! -f "$path" ]]; then
      echo "[error] missing artifact: $path" >&2
      missing=1
    fi
  done
  if (( missing == 1 )); then
    set_failure "OS2VM_E_BUILD_ARTIFACT_MISSING" "build" "host" "required OS2VM artifacts are missing"
    return 1
  fi
  return 0
}

phase_build() {
  echo "[info] Build target dir: $BUILD_TARGET_DIR"
  local logdir_free_kb
  local tmp_free_kb
  local tmp_path
  local tmp_min_kb=65536
  if [[ "$OS2VM_SKIP_BUILD" != "1" ]]; then
    tmp_min_kb=524288
  fi
  logdir_free_kb=$(df_available_kb "$LOG_DIR")
  tmp_path="${TMPDIR:-/tmp}"
  gc_sandbox_cache
  tmp_free_kb=$(df_available_kb "$tmp_path")
  # #region agent log
  agent_session_log "I" "tools/os2vm.sh:phase_build" "host disk free preflight" "{\"logDir\":\"$LOG_DIR\",\"tmpDir\":\"$tmp_path\",\"logDirFreeKb\":$logdir_free_kb,\"tmpFreeKb\":$tmp_free_kb,\"tmpMinKb\":$tmp_min_kb}"
  # #endregion
  if [[ "$tmp_free_kb" =~ ^[0-9]+$ ]] && (( tmp_free_kb >= 0 && tmp_free_kb < tmp_min_kb )); then
    local auto_tmp="$LOG_DIR/tmp-fallback"
    mkdir -p "$auto_tmp"
    export TMPDIR="$auto_tmp"
    tmp_path="$TMPDIR"
    tmp_free_kb=$(df_available_kb "$tmp_path")
    echo "[warn] low tmp free space; using TMPDIR=$TMPDIR"
    # #region agent log
    agent_session_log "I" "tools/os2vm.sh:phase_build" "tmp fallback applied" "{\"fallbackTmpDir\":\"$tmp_path\",\"tmpFreeKb\":$tmp_free_kb,\"tmpMinKb\":$tmp_min_kb}"
    # #endregion
  fi
  if [[ "$logdir_free_kb" =~ ^[0-9]+$ ]] && (( logdir_free_kb < 65536 )); then
    set_failure "OS2VM_E_HOST_ENOSPC" "build" "host" "insufficient disk space in LOG_DIR for harness outputs"
    return 1
  fi
  if [[ "$tmp_free_kb" =~ ^[0-9]+$ ]] && (( tmp_free_kb >= 0 && tmp_free_kb < tmp_min_kb )); then
    set_failure "OS2VM_E_HOST_ENOSPC" "build" "host" "insufficient tmp disk space for rust/qemu operations"
    return 1
  fi
  if [[ "$OS2VM_SKIP_BUILD" == "1" ]]; then
    echo "[info] OS2VM_SKIP_BUILD=1 -> validating artifacts only."
    verify_required_artifacts
  else
    echo "[info] Building OS artifacts once..."
    build_os_once
    verify_required_artifacts
  fi

  local netstackd_elf="$BUILD_TARGET_DIR/$TARGET/release/netstackd"
  local dsoftbusd_elf="$BUILD_TARGET_DIR/$TARGET/release/dsoftbusd"
  local crossvm_src="$ROOT/source/services/dsoftbusd/src/os/sessions.rs"
  local skip_build=false
  local build_executed=false
  local netstackd_exists=false
  local dsoftbusd_exists=false
  local dsoftbusd_mtime=0
  local crossvm_src_mtime=0
  if [[ "$OS2VM_SKIP_BUILD" == "1" ]]; then
    skip_build=true
  fi
  if [[ "$OS2VM_SKIP_BUILD" != "1" ]]; then
    build_executed=true
  fi
  if [[ -f "$netstackd_elf" ]]; then
    netstackd_exists=true
  fi
  if [[ -f "$dsoftbusd_elf" ]]; then
    dsoftbusd_exists=true
  fi
  dsoftbusd_mtime=$(file_mtime_or_zero "$dsoftbusd_elf")
  crossvm_src_mtime=$(file_mtime_or_zero "$crossvm_src")
  agent_session_log "A" "tools/os2vm.sh:build_artifacts" "verify os2vm build artifact paths" "{\"buildTargetDir\":\"$BUILD_TARGET_DIR\",\"target\":\"$TARGET\",\"skipBuild\":$skip_build,\"buildExecuted\":$build_executed,\"netstackdElf\":\"$netstackd_elf\",\"netstackdExists\":$netstackd_exists,\"dsoftbusdElf\":\"$dsoftbusd_elf\",\"dsoftbusdExists\":$dsoftbusd_exists,\"dsoftbusdMtime\":$dsoftbusd_mtime,\"crossVmSrcMtime\":$crossvm_src_mtime}"
}

phase_launch() {
  cleanup_stale_pid_records
  terminate_named_qemu "$(qemu_name_for_node A)"
  terminate_named_qemu "$(qemu_name_for_node B)"
  start_link
  if ! is_pid_alive "$PID_LINK"; then
    set_failure "OS2VM_E_LAUNCH_LINK_FAILED" "launch" "host" "the relay link did not start (see link.txt)"
    return 1
  fi
  echo "[info] Launching Node A..."
  PID_A=$(launch_qemu A "$A_MAC" "$UART_A" "$HOST_A")
  # Node B starts once node A's launcher has written its disk: both share the loader's flat
  # binary, which the first launcher refreshes, and B must not read it half-written. Bounded.
  local waited=0
  while [[ ! -s "$LOG_DIR/blk-A.img" ]] && is_pid_alive "$PID_A" && (( waited < 120 )); do
    sleep 1
    waited=$((waited + 1))
  done
  echo "[info] Launching Node B..."
  PID_B=$(launch_qemu B "$B_MAC" "$UART_B" "$HOST_B")
  persist_pid_snapshot
  if ! is_pid_alive "$PID_A"; then
    set_failure "OS2VM_E_LAUNCH_NODE_A_FAILED" "launch" "A" "node A process did not stay alive after launch"
    return 1
  fi
  if ! is_pid_alive "$PID_B"; then
    set_failure "OS2VM_E_LAUNCH_NODE_B_FAILED" "launch" "B" "node B process did not stay alive after launch"
    return 1
  fi
  agent_debug_log "H2" "tools/os2vm.sh:launch" "qemu nodes launched" "{\"runTimeout\":\"$RUN_TIMEOUT\",\"qemuTimeoutSecs\":$QEMU_TIMEOUT_SECS,\"markerTimeoutDefault\":$MARKER_TIMEOUT_DEFAULT,\"pidA\":$PID_A,\"pidB\":$PID_B,\"pcapMode\":\"$OS2VM_PCAP_MODE\"}"
  # #region agent log
  agent_session_log "D" "tools/os2vm.sh:launch" "verify socket backend launch parameters" "{\"netdevA\":\"$NETDEV_A\",\"netdevB\":\"$NETDEV_B\",\"pidA\":\"$PID_A\",\"pidB\":\"$PID_B\"}"
  # #endregion
  agent_session_log "F" "tools/os2vm.sh:launch" "verify modern virtio-mmio launch setting" "{\"qemuArg\":\"-global virtio-mmio.force-legacy=off\",\"enabled\":true}"
}

# RFC-0128 (TASK-0331 P0 S9): the one session path's ladder literals. Both nodes print the
# dsoftbusd lines; the SELFTEST lines are per role (node A 10.42.0.10, node B 10.42.0.11). The
# chain contract (tools/nx/chains/markers.txt, group os2vm) lists the same lines and is checked
# on both logs once the waits pass.
OS2VM_M_DISCOVERY="dsoftbusd: discovery up (group 239.42.0.1:37020)"
OS2VM_M_ADMITTED="dsoftbusd: peer admitted device="
OS2VM_M_SESSION="dsoftbusd: session up peer="
OS2VM_M_TCP="dsoftbusd: transport selected tcp"
OS2VM_M_MUX_SESSION="dsoftbus:mux session up"
OS2VM_M_MUX_DATA="dsoftbus:mux data ok"

phase_discovery() {
  local marker=""
  local rc=0
  echo "[info] Waiting for discovery and admission on both nodes..."
  for marker in "$OS2VM_M_DISCOVERY" "$OS2VM_M_ADMITTED"; do
    rc=0
    wait_dual_markers "$UART_A" "$marker" "$UART_B" "$marker" "" "$MARKER_TIMEOUT_DISCOVERY_SECS" "$PID_A" "$PID_B" || rc=$?
    if [[ $rc -ne 0 ]]; then
      EVIDENCE["a_discovery"]=$(count_marker "$UART_A" "$OS2VM_M_DISCOVERY")
      EVIDENCE["b_discovery"]=$(count_marker "$UART_B" "$OS2VM_M_DISCOVERY")
      EVIDENCE["a_admitted"]=$(count_marker "$UART_A" "$OS2VM_M_ADMITTED")
      EVIDENCE["b_admitted"]=$(count_marker "$UART_B" "$OS2VM_M_ADMITTED")
      # A pinned peer refused at admission means policyd's os2vm pins and the nodes' keys differ.
      EVIDENCE["a_acl_refused"]=$(count_marker "$UART_A" "dsoftbusd: peer refused (acl)")
      EVIDENCE["b_acl_refused"]=$(count_marker "$UART_B" "dsoftbusd: peer refused (acl)")
      # RFC-0105 §2: an os2vm node takes its declared static profile; a DHCP lease there means
      # the node's MAC is missing from the profile table.
      EVIDENCE["a_static_profile"]=$(count_marker "$UART_A" "net: static address 10.42.")
      EVIDENCE["b_static_profile"]=$(count_marker "$UART_B" "net: static address 10.42.")
      EVIDENCE["a_dhcp_bound"]=$(count_marker "$UART_A" "net: dhcp bound")
      EVIDENCE["b_dhcp_bound"]=$(count_marker "$UART_B" "net: dhcp bound")
      MISSING_MARKER="$marker (both nodes)"
      if [[ $rc -eq 2 ]]; then
        set_failure "OS2VM_E_DISCOVERY_NODE_A_ENDED" "discovery" "A" "node A ended before: $marker"
        return 1
      elif [[ $rc -eq 3 ]]; then
        set_failure "OS2VM_E_DISCOVERY_NODE_B_ENDED" "discovery" "B" "node B ended before: $marker"
        return 1
      fi
      set_failure "OS2VM_E_DISCOVERY_TIMEOUT" "discovery" "both" "timeout waiting for: $marker"
      return 1
    fi
    if [[ "$marker" == "$OS2VM_M_DISCOVERY" ]]; then
      MARKER_LINES["A_discovery"]=$LAST_WAIT_A_LINE
      MARKER_LINES["B_discovery"]=$LAST_WAIT_B_LINE
    else
      MARKER_LINES["A_admitted"]=$LAST_WAIT_A_LINE
      MARKER_LINES["B_admitted"]=$LAST_WAIT_B_LINE
    fi
  done
  return 0
}

phase_session() {
  local rc=0
  echo "[info] Waiting for the QUIC session on both nodes..."
  wait_dual_markers "$UART_A" "$OS2VM_M_SESSION" "$UART_B" "$OS2VM_M_SESSION" "" "$MARKER_TIMEOUT_SESSION_SECS" "$PID_A" "$PID_B" || rc=$?
  if [[ $rc -ne 0 ]]; then
    EVIDENCE["a_identity_bound"]=$(count_marker "$UART_A" "dsoftbusd: identity bound peer=")
    EVIDENCE["b_identity_bound"]=$(count_marker "$UART_B" "dsoftbusd: identity bound peer=")
    EVIDENCE["a_msg1_refused"]=$(count_marker "$UART_A" "dsoftbusd: msg1 refused")
    EVIDENCE["b_msg1_refused"]=$(count_marker "$UART_B" "dsoftbusd: msg1 refused")
    EVIDENCE["a_selftest_end"]=$(count_marker "$UART_A" "SELFTEST: end")
    EVIDENCE["b_selftest_end"]=$(count_marker "$UART_B" "SELFTEST: end")
    MISSING_MARKER="$OS2VM_M_SESSION (both nodes)"
    if [[ $rc -eq 2 ]]; then
      set_failure "OS2VM_E_SESSION_NODE_A_ENDED" "session" "A" "node A ended before session marker"
      return 1
    elif [[ $rc -eq 3 ]]; then
      set_failure "OS2VM_E_SESSION_NODE_B_ENDED" "session" "B" "node B ended before session marker"
      return 1
    fi
    set_failure "OS2VM_E_SESSION_TIMEOUT" "session" "both" "session marker timeout"
    return 1
  fi
  MARKER_LINES["A_session"]=$LAST_WAIT_A_LINE
  MARKER_LINES["B_session"]=$LAST_WAIT_B_LINE
  # The one session path is QUIC: the session line names it on both nodes, TCP never appears.
  local node file
  for node in A B; do
    file=$UART_A
    [[ "$node" == "B" ]] && file=$UART_B
    if ! grep -a "$OS2VM_M_SESSION" "$file" 2>/dev/null | grep -q "transport=quic"; then
      MISSING_MARKER="$OS2VM_M_SESSION… transport=quic (node $node)"
      set_failure "OS2VM_E_SESSION_TIMEOUT" "session" "$node" "session line without transport=quic"
      return 1
    fi
    if grep -aqF "$OS2VM_M_TCP" "$file" 2>/dev/null; then
      MISSING_MARKER="$OS2VM_M_TCP absent (node $node)"
      set_failure "OS2VM_E_SESSION_TIMEOUT" "session" "$node" "forbidden: $OS2VM_M_TCP"
      return 1
    fi
  done
  return 0
}

phase_mux() {
  # The mux phase proves the mux SESSION on both nodes. `dsoftbus:mux data ok` comes with the
  # first answered call — when node A's selftest reaches its remote phase, tens of seconds of
  # boot ladder later — so it is waited for in the remote phase, where it belongs; here it would
  # time the selftest's progress, not the mux (perf budget, 2026-12-11).
  local -a mux_markers=("$OS2VM_M_MUX_SESSION")
  # TASK-0023B P4-07: mirror-check ensures these markers still exist in
  # the manifest's `os2vm` projection. Drift = hard fail (don't burn QEMU
  # walltime on a contract that's already broken at SSOT level).
  pm_mirror_subset_check "$PM_PROFILE" "phase_mux" "${mux_markers[@]}" || return 1
  local marker=""
  local rc=0
  echo "[info] Waiting for the mux on both nodes..."
  for marker in "${mux_markers[@]}"; do
    rc=0
    wait_dual_markers "$UART_A" "$marker" "$UART_B" "$marker" "" "$MARKER_TIMEOUT_MUX_SECS" "$PID_A" "$PID_B" || rc=$?
    if [[ $rc -ne 0 ]]; then
      EVIDENCE["a_mux_marker_hits"]=$(count_marker "$UART_A" "$marker")
      EVIDENCE["b_mux_marker_hits"]=$(count_marker "$UART_B" "$marker")
      MISSING_MARKER="$marker (both nodes)"
      if [[ $rc -eq 2 ]]; then
        set_failure "OS2VM_E_MUX_NODE_A_ENDED" "mux" "A" "node A ended before mux marker"
        return 1
      elif [[ $rc -eq 3 ]]; then
        set_failure "OS2VM_E_MUX_NODE_B_ENDED" "mux" "B" "node B ended before mux marker"
        return 1
      fi
      set_failure "OS2VM_E_MUX_TIMEOUT" "mux" "both" "mux marker timeout"
      return 1
    fi
    if [[ "$marker" == "$OS2VM_M_MUX_SESSION" ]]; then
      MARKER_LINES["A_mux_session"]=$LAST_WAIT_A_LINE
      MARKER_LINES["B_mux_session"]=$LAST_WAIT_B_LINE
    else
      MARKER_LINES["A_mux_data"]=$LAST_WAIT_A_LINE
      MARKER_LINES["B_mux_data"]=$LAST_WAIT_B_LINE
    fi
  done
  return 0
}

# The remote ladder, in the order each node's selftest and dsoftbusd print it. One row:
# "node|MARKER_LINES key|error code|own|marker". `own=1`: the node's own selftest prints it, so
# that node's `SELFTEST: end` without it ends the wait at once; `own=0`: the OTHER node's action
# makes this node print it (a refusal, a served stream), which may come after this node's
# selftest ended — only the timeout ends that wait.
OS2VM_REMOTE_LADDER=(
  "A|A_mux_data|OS2VM_E_MUX_TIMEOUT|0|dsoftbus:mux data ok"
  "B|B_mux_data|OS2VM_E_MUX_TIMEOUT|0|dsoftbus:mux data ok"
  "A|A_remote_resolve|OS2VM_E_REMOTE_RESOLVE_MISSING|1|SELFTEST: remote resolve ok"
  "A|A_remote_query|OS2VM_E_REMOTE_QUERY_MISSING|1|SELFTEST: remote query ok"
  "A|A_remote_statefs_flow|OS2VM_E_REMOTE_STATEFS_FLOW_MISSING|1|SELFTEST: remote statefs rw ok"
  "A|A_remote_pkgfs_stat|OS2VM_E_REMOTE_PKGFS_STAT_MISSING|1|SELFTEST: remote pkgfs stat ok"
  "A|A_remote_pkgfs_open|OS2VM_E_REMOTE_PKGFS_OPEN_MISSING|1|SELFTEST: remote pkgfs open ok"
  "A|A_remote_pkgfs_read|OS2VM_E_REMOTE_PKGFS_READ_MISSING|1|SELFTEST: remote pkgfs read step ok"
  "A|A_remote_pkgfs_close|OS2VM_E_REMOTE_PKGFS_CLOSE_MISSING|1|SELFTEST: remote pkgfs close ok"
  "A|A_remote_pkgfs_flow|OS2VM_E_REMOTE_PKGFS_FLOW_MISSING|1|SELFTEST: remote pkgfs read ok"
  "A|A_transfer|OS2VM_E_REMOTE_TRANSFER_MISSING|1|SELFTEST: quic data transfer ok (bytes=262144"
  "A|A_recovery|OS2VM_E_REMOTE_TRANSFER_MISSING|1|SELFTEST: quic recovery ok (retransmits="
  "A|A_mux_backpressure|OS2VM_E_REMOTE_TRANSFER_MISSING|1|SELFTEST: quic backpressure ok"
  "A|A_mux_bulk|OS2VM_E_REMOTE_TRANSFER_MISSING|1|SELFTEST: mux bulk ok"
  "A|A_ping|OS2VM_E_REMOTE_TRANSFER_MISSING|1|SELFTEST: bus ping ok (rtt_us="
  "A|A_trace|OS2VM_E_REMOTE_TRACE_MISSING|1|SELFTEST: trace cross-node ok (trace="
  "A|A_obs_logs|OS2VM_E_REMOTE_OBS_MISSING|1|SELFTEST: obs logs read ok"
  "A|A_obs_metrics|OS2VM_E_REMOTE_OBS_MISSING|1|SELFTEST: obs metrics read ok"
  "A|A_acl_deny|OS2VM_E_REMOTE_ACL_MISSING|1|SELFTEST: acl deny ok"
  "A|A_acl_allow|OS2VM_E_REMOTE_ACL_MISSING|1|SELFTEST: acl allow ok"
  "A|A_obs_rate|OS2VM_E_REMOTE_OBS_MISSING|1|SELFTEST: obs logs rate ok"
  "A|A_peer_refused|OS2VM_E_REMOTE_ACL_MISSING|0|dsoftbusd: peer refused (acl) device="
  "A|A_rate_limit|OS2VM_E_REMOTE_ACL_MISSING|0|dsoftbusd: rate-limit active (discovery)"
  "A|A_msg1_refused|OS2VM_E_REMOTE_ACL_MISSING|0|dsoftbusd: msg1 refused (unadmitted)"
  "A|A_scrape_acl|OS2VM_E_REMOTE_OBS_MISSING|0|dsoftbusd: obs: scrape rejected (acl)"
  "B|B_remote_statefs_served|OS2VM_E_REMOTE_STATEFS_SERVED_MISSING|0|dsoftbusd: remote statefs served"
  "B|B_remote_served|OS2VM_E_REMOTE_SERVED_MISSING|0|dsoftbusd: remote packagefs served"
  "B|B_trace_propagated|OS2VM_E_REMOTE_TRACE_MISSING|0|dsoftbusd: trace context propagated root="
  "B|B_obs_denied|OS2VM_E_REMOTE_OBS_MISSING|1|SELFTEST: obs scrape denied ok"
  "B|B_intruder|OS2VM_E_REMOTE_ACL_MISSING|1|SELFTEST: intruder sent"
  "B|B_scrape_rate|OS2VM_E_REMOTE_OBS_MISSING|0|dsoftbusd: obs: scrape rejected (rate_limit)"
)

# Every FAIL line of the os2vm phase (either node): one is a contradiction of the ladder.
OS2VM_REMOTE_FAILS=(
  "SELFTEST: bus peer FAIL"
  "SELFTEST: remote resolve FAIL"
  "SELFTEST: remote query FAIL"
  "SELFTEST: remote statefs rw FAIL"
  "SELFTEST: remote pkgfs read FAIL"
  "SELFTEST: quic data transfer FAIL"
  "SELFTEST: bus ping FAIL"
  "SELFTEST: trace cross-node FAIL"
  "SELFTEST: obs logs read FAIL"
  "SELFTEST: obs metrics read FAIL"
  "SELFTEST: obs logs rate FAIL"
  "SELFTEST: obs logs record FAIL"
  "SELFTEST: obs scrape denied FAIL"
  "SELFTEST: acl deny FAIL"
  "SELFTEST: acl allow FAIL"
  "SELFTEST: intruder FAIL"
)

# link-summary.json's `dropped` count of one direction (a_to_b | b_to_a); empty when absent.
link_dropped() {
  grep -o "\"$1\":{[^}]*}" "$LINK_SUMMARY_JSON" 2>/dev/null | grep -o '"dropped":[0-9]*' | cut -d: -f2
}

phase_remote() {
  local row node key code own marker file terminal rc
  echo "[info] Waiting for the remote ladder (node A) and its far side (node B)..."
  for row in "${OS2VM_REMOTE_LADDER[@]}"; do
    IFS='|' read -r node key code own marker <<< "$row"
    # Recovery needs a lossy link: required only when the relay drops session frames.
    if [[ "$key" == "A_recovery" ]] && (( OS2VM_DROP_SESSION_EVERY <= 0 )); then
      continue
    fi
    file=$UART_A
    [[ "$node" == "B" ]] && file=$UART_B
    terminal=""
    [[ "$own" == "1" ]] && terminal="SELFTEST: end"
    rc=0
    wait_marker "$file" "$marker" "$terminal" "$MARKER_TIMEOUT_REMOTE_SECS" || rc=$?
    if [[ $rc -ne 0 ]]; then
      local f
      for f in "${OS2VM_REMOTE_FAILS[@]}"; do
        if grep -aqF "$f" "$file" 2>/dev/null; then
          EVIDENCE["${node,,}_first_remote_fail"]="$f"
          break
        fi
      done
      EVIDENCE["${node,,}_selftest_end"]=$(count_marker "$file" "SELFTEST: end")
      MISSING_MARKER="$marker (node $node)"
      set_failure "$code" "remote" "$node" "node $node missing: $marker"
      return 1
    fi
    MARKER_LINES["$key"]=$LAST_WAIT_LINE
  done

  # Fake-green guard: a FAIL line of the phase on either node fails the run even when every
  # success line is there.
  local f hits=0
  for f in "${OS2VM_REMOTE_FAILS[@]}"; do
    for file in "$UART_A" "$UART_B"; do
      if grep -aqF "$f" "$file" 2>/dev/null; then
        hits=$(( hits + 1 ))
        EVIDENCE["remote_fail_line"]="$f"
      fi
    done
  done
  EVIDENCE["remote_fail_lines"]=$hits
  if (( hits > 0 )); then
    MISSING_MARKER="remote-fail-marker-absent"
    set_failure "OS2VM_E_REMOTE_NEGATIVE_MARKER" "remote" "both" "remote FAIL marker observed in successful marker ladder"
    return 1
  fi

  # A lossy lane must really have lost frames, in BOTH directions (TASK-0024 P1).
  if (( OS2VM_DROP_SESSION_EVERY > 0 )); then
    local ab ba
    ab=$(link_dropped a_to_b)
    ba=$(link_dropped b_to_a)
    EVIDENCE["link_dropped_a_to_b"]=${ab:-0}
    EVIDENCE["link_dropped_b_to_a"]=${ba:-0}
    if (( ${ab:-0} < 1 || ${ba:-0} < 1 )); then
      MISSING_MARKER="link-summary dropped >= 1 per direction"
      set_failure "OS2VM_E_LINK_NO_LOSS" "remote" "host" "OS2VM_DROP_SESSION_EVERY=$OS2VM_DROP_SESSION_EVERY but dropped a_to_b=${ab:-0} b_to_a=${ba:-0}"
      return 1
    fi
  fi
  agent_debug_log "H4" "tools/os2vm.sh:remote_markers_done" "remote ladder reached on both nodes" "{\"status\":\"ok\"}"
  return 0
}

phase_perf() {
  if [[ "$OS2VM_BUDGET_ENABLE" != "1" ]]; then
    echo "[info] Phase-D perf budgets disabled (OS2VM_BUDGET_ENABLE=$OS2VM_BUDGET_ENABLE)."
    return 0
  fi

  local discovery_ms=${PHASE_DURATION_MS["discovery"]:-0}
  local session_ms=${PHASE_DURATION_MS["session"]:-0}
  local mux_ms=${PHASE_DURATION_MS["mux"]:-0}
  local remote_ms=${PHASE_DURATION_MS["remote"]:-0}
  local now_ms_value
  local build_start_ms
  local total_ms
  now_ms_value=$(now_ms)
  # From the machines' launch: the build's compile time is the host's, not the system's.
  build_start_ms=${PHASE_START_MS["launch"]:-$now_ms_value}
  total_ms=$(( now_ms_value - build_start_ms ))

  EVIDENCE["perf_discovery_ms"]=$discovery_ms
  EVIDENCE["perf_session_ms"]=$session_ms
  EVIDENCE["perf_mux_ms"]=$mux_ms
  EVIDENCE["perf_remote_ms"]=$remote_ms
  EVIDENCE["perf_total_ms"]=$total_ms

  if (( discovery_ms > OS2VM_BUDGET_DISCOVERY_MS )); then
    set_failure "OS2VM_E_PERF_BUDGET_DISCOVERY" "perf" "both" "discovery_ms=${discovery_ms} exceeds budget=${OS2VM_BUDGET_DISCOVERY_MS}"
    return 1
  fi
  if (( session_ms > OS2VM_BUDGET_SESSION_MS )); then
    set_failure "OS2VM_E_PERF_BUDGET_SESSION" "perf" "both" "session_ms=${session_ms} exceeds budget=${OS2VM_BUDGET_SESSION_MS}"
    return 1
  fi
  if (( mux_ms > OS2VM_BUDGET_MUX_MS )); then
    set_failure "OS2VM_E_PERF_BUDGET_MUX" "perf" "both" "mux_ms=${mux_ms} exceeds budget=${OS2VM_BUDGET_MUX_MS}"
    return 1
  fi
  if (( remote_ms > OS2VM_BUDGET_REMOTE_MS )); then
    set_failure "OS2VM_E_PERF_BUDGET_REMOTE" "perf" "both" "remote_ms=${remote_ms} exceeds budget=${OS2VM_BUDGET_REMOTE_MS}"
    return 1
  fi
  if (( total_ms > OS2VM_BUDGET_TOTAL_MS )); then
    set_failure "OS2VM_E_PERF_BUDGET_TOTAL" "perf" "both" "total_ms=${total_ms} exceeds budget=${OS2VM_BUDGET_TOTAL_MS}"
    return 1
  fi

  return 0
}

phase_soak() {
  if [[ "$OS2VM_SOAK_ENABLE" != "1" ]]; then
    echo "[info] Phase-E soak gate disabled (OS2VM_SOAK_ENABLE=$OS2VM_SOAK_ENABLE)."
    return 0
  fi
  if (( OS2VM_SOAK_DURATION_SECS <= 0 )); then
    echo "[info] Phase-E soak duration is 0s; skipping soak checks."
    return 0
  fi

  local rounds_target=$OS2VM_SOAK_ROUNDS
  local rounds_completed=0
  local round=0
  local round_started=0
  local round_deadline=0
  local next_progress_at=0
  local a_mux_fail_hits=0
  local b_mux_fail_hits=0
  local a_remote_fail_hits=0
  local b_remote_fail_hits=0
  local a_panic_hits=0
  local b_panic_hits=0
  local now_ts
  local remaining

  echo "[info] Running bounded soak stability checks (${OS2VM_SOAK_DURATION_SECS}s x ${rounds_target} round(s))..."
  for (( round=1; round<=rounds_target; round++ )); do
    round_started=$(date +%s)
    round_deadline=$(( round_started + OS2VM_SOAK_DURATION_SECS ))
    next_progress_at=$(( round_started + 5 ))
    while (( $(date +%s) < round_deadline )); do
      if ! is_pid_alive "$PID_A"; then
        set_failure "OS2VM_E_SOAK_NODE_A_ENDED" "soak" "A" "node A terminated during soak window"
        return 1
      fi
      if ! is_pid_alive "$PID_B"; then
        set_failure "OS2VM_E_SOAK_NODE_B_ENDED" "soak" "B" "node B terminated during soak window"
        return 1
      fi

      a_mux_fail_hits=$(count_marker "$UART_A" "SELFTEST: quic data transfer FAIL")
      b_mux_fail_hits=$(count_marker "$UART_B" "SELFTEST: quic data transfer FAIL")
      a_remote_fail_hits=$(count_marker "$UART_A" "SELFTEST: remote .* FAIL")
      b_remote_fail_hits=$(count_marker "$UART_B" "SELFTEST: remote .* FAIL")
      a_panic_hits=$(count_marker "$UART_A" "panic")
      b_panic_hits=$(count_marker "$UART_B" "panic")
      if (( a_mux_fail_hits > 0 || b_mux_fail_hits > 0 || a_remote_fail_hits > 0 || b_remote_fail_hits > 0 || a_panic_hits > 0 || b_panic_hits > 0 )); then
        EVIDENCE["soak_a_mux_fail_hits"]=$a_mux_fail_hits
        EVIDENCE["soak_b_mux_fail_hits"]=$b_mux_fail_hits
        EVIDENCE["soak_a_remote_fail_hits"]=$a_remote_fail_hits
        EVIDENCE["soak_b_remote_fail_hits"]=$b_remote_fail_hits
        EVIDENCE["soak_a_panic_hits"]=$a_panic_hits
        EVIDENCE["soak_b_panic_hits"]=$b_panic_hits
        EVIDENCE["soak_rounds_completed"]=$rounds_completed
        EVIDENCE["soak_rounds_target"]=$rounds_target
        MISSING_MARKER="soak-fail-marker-absent"
        set_failure "OS2VM_E_SOAK_FAIL_MARKER" "soak" "both" "fail/panic marker observed during soak window"
        return 1
      fi

      now_ts=$(date +%s)
      if (( now_ts >= next_progress_at )); then
        remaining=$(( round_deadline - now_ts ))
        if (( remaining < 0 )); then
          remaining=0
        fi
        echo "[wait] soak round ${round}/${rounds_target}: remaining=${remaining}s"
        next_progress_at=$(( now_ts + 5 ))
      fi
      sleep 1
    done

    rounds_completed=$round
  done

  EVIDENCE["soak_duration_secs"]=$OS2VM_SOAK_DURATION_SECS
  EVIDENCE["soak_rounds_target"]=$rounds_target
  EVIDENCE["soak_rounds_completed"]=$rounds_completed
  EVIDENCE["soak_a_mux_fail_hits"]=$a_mux_fail_hits
  EVIDENCE["soak_b_mux_fail_hits"]=$b_mux_fail_hits
  EVIDENCE["soak_a_remote_fail_hits"]=$a_remote_fail_hits
  EVIDENCE["soak_b_remote_fail_hits"]=$b_remote_fail_hits
  EVIDENCE["soak_a_panic_hits"]=$a_panic_hits
  EVIDENCE["soak_b_panic_hits"]=$b_panic_hits
  return 0
}

phase_end() {
  # The chain contract (tools/nx/chains/markers.txt, group os2vm) on BOTH logs: the plain lines
  # on each node, the `[A]`/`[B]` lines on theirs.
  local node file
  for node in A B; do
    file=$UART_A
    [[ "$node" == "B" ]] && file=$UART_B
    if ! bash "$ROOT/scripts/check-chain-markers.sh" --log "$file" --groups os2vm --node "$node" \
      >"$LOG_DIR/chain-contract-$node.txt" 2>&1; then
      MISSING_MARKER="$(grep -m1 '^\[MISS\]' "$LOG_DIR/chain-contract-$node.txt" | cut -c8-) (node $node)"
      set_failure "OS2VM_E_CHAIN_CONTRACT" "end" "$node" "chain-marker contract incomplete on node $node"
      return 1
    fi
  done
  echo "[info] All required markers observed (chain contract complete on both nodes)."
}

run_phase() {
  local phase=$1
  local fn=$2
  phase_begin "$phase"
  if "$fn"; then
    phase_finish "$phase" "ok"
    return 0
  fi
  phase_finish "$phase" "failed"
  if [[ "$RESULT" == "running" ]]; then
    set_failure "OS2VM_E_UNEXPECTED" "$phase" "host" "phase returned non-zero without classification"
  fi
  return 1
}

collect_qemu_exit() {
  local pid=$1
  if [[ -z "$pid" ]]; then
    echo "not_started"
    return 0
  fi
  if wait "$pid" 2>/dev/null; then
    echo 0
  else
    local rc=$?
    if (( rc == 127 )); then
      # Detached/non-child process (can happen with pipeline/background wrapping).
      if is_pid_alive "$pid"; then
        echo "detached_running"
      else
        echo "detached"
      fi
      return 0
    fi
    echo "$rc"
  fi
}

cleanup_qemu() {
  if (( CLEANUP_DONE == 1 )); then
    return 0
  fi
  CLEANUP_DONE=1
  terminate_pid "$PID_A" 5
  terminate_pid "$PID_B" 5
  terminate_named_qemu "$(qemu_name_for_node A)"
  terminate_named_qemu "$(qemu_name_for_node B)"
  # The relay ends after both machines; its summary was written while the counters moved.
  terminate_pid "$PID_LINK" 2
  QEMU_EXIT_A=$(collect_qemu_exit "$PID_A")
  QEMU_EXIT_B=$(collect_qemu_exit "$PID_B")
}

run_dir_result() {
  local run_dir=$1
  local result_file="$run_dir/result.txt"
  if [[ -f "$result_file" ]]; then
    tr -d '\n' <"$result_file" 2>/dev/null || echo "unknown"
  else
    echo "unknown"
  fi
}

run_dir_size_bytes() {
  local run_dir=$1
  du -sb "$run_dir" 2>/dev/null | awk '{print $1}' || echo 0
}

gc_run_artifacts() {
  if [[ "$OS2VM_RETENTION_ENABLE" != "1" ]]; then
    return 0
  fi
  if [[ ! -d "$OS2VM_RUNS_DIR" ]]; then
    return 0
  fi
  local keep_success=$OS2VM_RETENTION_KEEP_SUCCESS
  local keep_failure=$OS2VM_RETENTION_KEEP_FAILURE
  local max_age_days=$OS2VM_RETENTION_MAX_AGE_DAYS
  local max_total_bytes=$(( OS2VM_RETENTION_MAX_TOTAL_MB * 1024 * 1024 ))
  local now_secs
  now_secs=$(date +%s)
  local -a runs=()
  local run
  shopt -s nullglob
  runs=( "$OS2VM_RUNS_DIR"/os2vm--* )
  shopt -u nullglob
  if (( ${#runs[@]} == 0 )); then
    return 0
  fi
  IFS=$'\n' runs=($(ls -1dt "${runs[@]}" 2>/dev/null || true))
  unset IFS

  local success_seen=0
  local failure_seen=0
  local result
  local mtime
  local age_days
  local delete=0
  for run in "${runs[@]}"; do
    [[ -d "$run" ]] || continue
    [[ "$run" == "$LOG_DIR" ]] && continue
    result=$(run_dir_result "$run")
    mtime=$(stat -c %Y "$run" 2>/dev/null || echo 0)
    age_days=$(( (now_secs - mtime) / 86400 ))
    delete=0
    if [[ "$result" == "success" ]]; then
      success_seen=$(( success_seen + 1 ))
      if (( success_seen > keep_success )); then
        delete=1
      fi
    else
      failure_seen=$(( failure_seen + 1 ))
      if (( failure_seen > keep_failure )); then
        delete=1
      fi
    fi
    if (( age_days > max_age_days )); then
      delete=1
    fi
    if (( delete == 1 )); then
      rm -rf "$run"
    fi
  done

  shopt -s nullglob
  runs=( "$OS2VM_RUNS_DIR"/os2vm--* )
  shopt -u nullglob
  if (( ${#runs[@]} == 0 )); then
    return 0
  fi
  local total_bytes=0
  local size_bytes=0
  for run in "${runs[@]}"; do
    [[ -d "$run" ]] || continue
    size_bytes=$(run_dir_size_bytes "$run")
    total_bytes=$(( total_bytes + size_bytes ))
  done
  if (( total_bytes <= max_total_bytes )); then
    return 0
  fi
  # Size budget enforcement: trim oldest non-current runs first.
  IFS=$'\n' runs=($(ls -1dt "${runs[@]}" 2>/dev/null || true))
  unset IFS
  local idx
  for (( idx=${#runs[@]}-1; idx>=0 && total_bytes>max_total_bytes; idx-- )); do
    run=${runs[$idx]}
    [[ -d "$run" ]] || continue
    [[ "$run" == "$LOG_DIR" ]] && continue
    size_bytes=$(run_dir_size_bytes "$run")
    rm -rf "$run"
    total_bytes=$(( total_bytes - size_bytes ))
  done
}

pcap_count() {
  local pcap=$1
  local filter=$2
  if [[ ! -f "$pcap" ]]; then
    echo -1
    return 0
  fi
  if (( TCPDUMP_AVAILABLE == 0 )); then
    echo -1
    return 0
  fi
  tcpdump -nn -r "$pcap" "$filter" 2>/dev/null | wc -l | tr -d ' '
}

collect_pcap_summary() {
  local node=$1
  local pcap=$2
  local exists=false
  local size=0
  if [[ -f "$pcap" ]]; then
    exists=true
    size=$(wc -c <"$pcap" 2>/dev/null || echo 0)
  fi
  PCAP_STATS["${node}_exists"]=$exists
  PCAP_STATS["${node}_path"]=$pcap
  PCAP_STATS["${node}_size"]=$size
  PCAP_STATS["${node}_arp"]=$(pcap_count "$pcap" "arp")
  PCAP_STATS["${node}_udp_disc"]=$(pcap_count "$pcap" "udp and port 37020")
  PCAP_STATS["${node}_tcp_session"]=$(pcap_count "$pcap" "tcp and (port 34567 or port 34568)")
  PCAP_STATS["${node}_syn"]=$(pcap_count "$pcap" "tcp[tcpflags] & tcp-syn != 0 and tcp[tcpflags] & tcp-ack == 0")
  PCAP_STATS["${node}_synack"]=$(pcap_count "$pcap" "tcp[tcpflags] & (tcp-syn|tcp-ack) == (tcp-syn|tcp-ack)")
  PCAP_STATS["${node}_rst"]=$(pcap_count "$pcap" "tcp[tcpflags] & tcp-rst != 0")
}

nz() {
  local v=${1:-0}
  if [[ -z "$v" || "$v" == "-1" ]]; then
    echo 0
  else
    echo "$v"
  fi
}

refine_failure_by_packets() {
  if [[ "$ERROR_CODE" != "OS2VM_E_SESSION_TIMEOUT" ]]; then
    return 0
  fi
  if (( TCPDUMP_AVAILABLE == 0 )); then
    return 0
  fi
  local syn_total=$(( $(nz "${PCAP_STATS[A_syn]:-0}") + $(nz "${PCAP_STATS[B_syn]:-0}") ))
  local synack_total=$(( $(nz "${PCAP_STATS[A_synack]:-0}") + $(nz "${PCAP_STATS[B_synack]:-0}") ))
  if (( syn_total == 0 )); then
    ERROR_CODE="OS2VM_E_SESSION_NO_SYN"
    apply_error_matrix
  elif (( synack_total == 0 )); then
    ERROR_CODE="OS2VM_E_SESSION_NO_SYNACK"
    apply_error_matrix
  fi
}

collect_marker_lines() {
  MARKER_LINES["A_discovery"]=${MARKER_LINES["A_discovery"]:-$(marker_line "$UART_A" "$OS2VM_M_DISCOVERY")}
  MARKER_LINES["B_discovery"]=${MARKER_LINES["B_discovery"]:-$(marker_line "$UART_B" "$OS2VM_M_DISCOVERY")}
  MARKER_LINES["A_admitted"]=${MARKER_LINES["A_admitted"]:-$(marker_line "$UART_A" "$OS2VM_M_ADMITTED")}
  MARKER_LINES["B_admitted"]=${MARKER_LINES["B_admitted"]:-$(marker_line "$UART_B" "$OS2VM_M_ADMITTED")}
  MARKER_LINES["A_session"]=${MARKER_LINES["A_session"]:-$(marker_line "$UART_A" "$OS2VM_M_SESSION")}
  MARKER_LINES["B_session"]=${MARKER_LINES["B_session"]:-$(marker_line "$UART_B" "$OS2VM_M_SESSION")}
  MARKER_LINES["A_mux_session"]=${MARKER_LINES["A_mux_session"]:-$(marker_line "$UART_A" "$OS2VM_M_MUX_SESSION")}
  MARKER_LINES["B_mux_session"]=${MARKER_LINES["B_mux_session"]:-$(marker_line "$UART_B" "$OS2VM_M_MUX_SESSION")}
  MARKER_LINES["A_mux_data"]=${MARKER_LINES["A_mux_data"]:-$(marker_line "$UART_A" "$OS2VM_M_MUX_DATA")}
  MARKER_LINES["B_mux_data"]=${MARKER_LINES["B_mux_data"]:-$(marker_line "$UART_B" "$OS2VM_M_MUX_DATA")}
  local row node key code own marker file
  for row in "${OS2VM_REMOTE_LADDER[@]}"; do
    IFS='|' read -r node key code own marker <<< "$row"
    file=$UART_A
    [[ "$node" == "B" ]] && file=$UART_B
    MARKER_LINES["$key"]=${MARKER_LINES["$key"]:-$(marker_line "$file" "$marker")}
  done
}

# `"key": line,` per ladder line (the first UART line number, 0 = absent), the last without comma.
marker_lines_json() {
  local -a keys=(A_discovery B_discovery A_admitted B_admitted A_session B_session
    A_mux_session B_mux_session A_mux_data B_mux_data)
  local row node key rest
  for row in "${OS2VM_REMOTE_LADDER[@]}"; do
    IFS='|' read -r node key rest <<< "$row"
    keys+=("$key")
  done
  local i last=$(( ${#keys[@]} - 1 ))
  for i in "${!keys[@]}"; do
    key=${keys[$i]}
    if (( i < last )); then
      echo "    \"$key\": ${MARKER_LINES["$key"]:-0},"
    else
      echo "    \"$key\": ${MARKER_LINES["$key"]:-0}"
    fi
  done
}

write_summary_json() {
  local end_ms
  local start_ms
  local total_ms
  end_ms=$(now_ms)
  start_ms=${PHASE_START_MS["build"]:-$end_ms}
  total_ms=$(( end_ms - start_ms ))
  cat >"$OS2VM_SUMMARY_JSON" <<EOF
{
  "runId": "$(json_escape "$AGENT_RUN_ID")",
  "result": "$(json_escape "$RESULT")",
  "phaseTarget": "$(json_escape "$RUN_PHASE")",
  "classification": {
    "errorCode": "$(json_escape "$ERROR_CODE")",
    "phase": "$(json_escape "$FAILED_PHASE")",
    "node": "$(json_escape "$ERROR_NODE")",
    "subsystem": "$(json_escape "$ERROR_SUBSYSTEM")",
    "message": "$(json_escape "$ERROR_MESSAGE")",
    "missingMarker": "$(json_escape "$MISSING_MARKER")",
    "hint": "$(json_escape "$ERROR_HINT")",
    "confidence": "$ERROR_CONFIDENCE"
  },
  "timing": {
    "runTimeoutSecs": $RUN_TIMEOUT_SECS,
    "discoveryTimeoutSecs": $MARKER_TIMEOUT_DISCOVERY_SECS,
    "sessionTimeoutSecs": $MARKER_TIMEOUT_SESSION_SECS,
    "muxTimeoutSecs": $MARKER_TIMEOUT_MUX_SECS,
    "remoteTimeoutSecs": $MARKER_TIMEOUT_REMOTE_SECS,
    "totalDurationMs": $total_ms
  },
  "performanceBudgetsMs": {
    "enabled": $OS2VM_BUDGET_ENABLE,
    "discovery": $OS2VM_BUDGET_DISCOVERY_MS,
    "session": $OS2VM_BUDGET_SESSION_MS,
    "mux": $OS2VM_BUDGET_MUX_MS,
    "remote": $OS2VM_BUDGET_REMOTE_MS,
    "total": $OS2VM_BUDGET_TOTAL_MS
  },
  "performanceObservedMs": {
    "discovery": ${EVIDENCE["perf_discovery_ms"]:-0},
    "session": ${EVIDENCE["perf_session_ms"]:-0},
    "mux": ${EVIDENCE["perf_mux_ms"]:-0},
    "remote": ${EVIDENCE["perf_remote_ms"]:-0},
    "total": ${EVIDENCE["perf_total_ms"]:-0}
  },
  "soakGate": {
    "enabled": $OS2VM_SOAK_ENABLE,
    "durationSecs": $OS2VM_SOAK_DURATION_SECS,
    "rounds": $OS2VM_SOAK_ROUNDS,
    "observed": {
      "durationSecs": ${EVIDENCE["soak_duration_secs"]:-0},
      "roundsTarget": ${EVIDENCE["soak_rounds_target"]:-0},
      "roundsCompleted": ${EVIDENCE["soak_rounds_completed"]:-0},
      "aMuxFailHits": ${EVIDENCE["soak_a_mux_fail_hits"]:-0},
      "bMuxFailHits": ${EVIDENCE["soak_b_mux_fail_hits"]:-0},
      "aRemoteFailHits": ${EVIDENCE["soak_a_remote_fail_hits"]:-0},
      "bRemoteFailHits": ${EVIDENCE["soak_b_remote_fail_hits"]:-0},
      "aPanicHits": ${EVIDENCE["soak_a_panic_hits"]:-0},
      "bPanicHits": ${EVIDENCE["soak_b_panic_hits"]:-0}
    }
  },
  "paths": {
    "runDir": "$(json_escape "$LOG_DIR")",
    "uartA": "$(json_escape "$UART_A")",
    "uartB": "$(json_escape "$UART_B")",
    "hostA": "$(json_escape "$HOST_A")",
    "hostB": "$(json_escape "$HOST_B")",
    "summaryTxt": "$(json_escape "$OS2VM_SUMMARY_TXT")",
    "summaryJson": "$(json_escape "$OS2VM_SUMMARY_JSON")",
    "releaseBundleJson": "$(json_escape "$OS2VM_RELEASE_BUNDLE_JSON")"
  },
  "phaseDurationsMs": {
    "build": ${PHASE_DURATION_MS["build"]:-0},
    "launch": ${PHASE_DURATION_MS["launch"]:-0},
    "discovery": ${PHASE_DURATION_MS["discovery"]:-0},
    "session": ${PHASE_DURATION_MS["session"]:-0},
    "mux": ${PHASE_DURATION_MS["mux"]:-0},
    "remote": ${PHASE_DURATION_MS["remote"]:-0},
    "perf": ${PHASE_DURATION_MS["perf"]:-0},
    "soak": ${PHASE_DURATION_MS["soak"]:-0},
    "end": ${PHASE_DURATION_MS["end"]:-0}
  },
  "markerLines": {
$(marker_lines_json)
  },
  "qemu": {
    "pidA": "$(json_escape "$PID_A")",
    "pidB": "$(json_escape "$PID_B")",
    "exitA": "$(json_escape "$QEMU_EXIT_A")",
    "exitB": "$(json_escape "$QEMU_EXIT_B")"
  },
  "pcap": {
    "mode": "$(json_escape "$OS2VM_PCAP_MODE")",
    "tcpdumpAvailable": $TCPDUMP_AVAILABLE,
    "A": {
      "path": "$(json_escape "${PCAP_STATS[A_path]:-$PCAP_A}")",
      "exists": ${PCAP_STATS[A_exists]:-false},
      "sizeBytes": ${PCAP_STATS[A_size]:-0},
      "arp": ${PCAP_STATS[A_arp]:--1},
      "udpDiscovery": ${PCAP_STATS[A_udp_disc]:--1},
      "tcpSession": ${PCAP_STATS[A_tcp_session]:--1},
      "syn": ${PCAP_STATS[A_syn]:--1},
      "synAck": ${PCAP_STATS[A_synack]:--1},
      "rst": ${PCAP_STATS[A_rst]:--1}
    },
    "B": {
      "path": "$(json_escape "${PCAP_STATS[B_path]:-$PCAP_B}")",
      "exists": ${PCAP_STATS[B_exists]:-false},
      "sizeBytes": ${PCAP_STATS[B_size]:-0},
      "arp": ${PCAP_STATS[B_arp]:--1},
      "udpDiscovery": ${PCAP_STATS[B_udp_disc]:--1},
      "tcpSession": ${PCAP_STATS[B_tcp_session]:--1},
      "syn": ${PCAP_STATS[B_syn]:--1},
      "synAck": ${PCAP_STATS[B_synack]:--1},
      "rst": ${PCAP_STATS[B_rst]:--1}
    }
  }
}
EOF
}

write_summary_txt() {
  cat >"$OS2VM_SUMMARY_TXT" <<EOF
runId: $AGENT_RUN_ID
profile: $OS2VM_PROFILE
result: $RESULT
phaseTarget: $RUN_PHASE
failureCode: ${ERROR_CODE:-none}
failurePhase: ${FAILED_PHASE:-none}
failureNode: ${ERROR_NODE:-none}
missingMarker: ${MISSING_MARKER:-none}
subsystem: ${ERROR_SUBSYSTEM:-none}
hint: ${ERROR_HINT:-none}
qemuExitA: ${QEMU_EXIT_A}
qemuExitB: ${QEMU_EXIT_B}
pcapMode: $OS2VM_PCAP_MODE
perfBudgetEnabled: $OS2VM_BUDGET_ENABLE
perfBudgetDiscoveryMs: $OS2VM_BUDGET_DISCOVERY_MS
perfBudgetSessionMs: $OS2VM_BUDGET_SESSION_MS
perfBudgetMuxMs: $OS2VM_BUDGET_MUX_MS
perfBudgetRemoteMs: $OS2VM_BUDGET_REMOTE_MS
perfBudgetTotalMs: $OS2VM_BUDGET_TOTAL_MS
perfObservedDiscoveryMs: ${EVIDENCE["perf_discovery_ms"]:-0}
perfObservedSessionMs: ${EVIDENCE["perf_session_ms"]:-0}
perfObservedMuxMs: ${EVIDENCE["perf_mux_ms"]:-0}
perfObservedRemoteMs: ${EVIDENCE["perf_remote_ms"]:-0}
perfObservedTotalMs: ${EVIDENCE["perf_total_ms"]:-0}
soakEnabled: $OS2VM_SOAK_ENABLE
soakDurationSecs: $OS2VM_SOAK_DURATION_SECS
soakRounds: $OS2VM_SOAK_ROUNDS
soakObservedDurationSecs: ${EVIDENCE["soak_duration_secs"]:-0}
soakObservedRoundsTarget: ${EVIDENCE["soak_rounds_target"]:-0}
soakObservedRoundsCompleted: ${EVIDENCE["soak_rounds_completed"]:-0}
soakObservedMuxFailHitsA: ${EVIDENCE["soak_a_mux_fail_hits"]:-0}
soakObservedMuxFailHitsB: ${EVIDENCE["soak_b_mux_fail_hits"]:-0}
soakObservedRemoteFailHitsA: ${EVIDENCE["soak_a_remote_fail_hits"]:-0}
soakObservedRemoteFailHitsB: ${EVIDENCE["soak_b_remote_fail_hits"]:-0}
soakObservedPanicHitsA: ${EVIDENCE["soak_a_panic_hits"]:-0}
soakObservedPanicHitsB: ${EVIDENCE["soak_b_panic_hits"]:-0}
runDir: $LOG_DIR
summaryJson: $OS2VM_SUMMARY_JSON
releaseBundleJson: $OS2VM_RELEASE_BUNDLE_JSON
EOF
}

write_release_bundle_json() {
  cat >"$OS2VM_RELEASE_BUNDLE_JSON" <<EOF
{
  "runId": "$(json_escape "$AGENT_RUN_ID")",
  "generatedAtEpochMs": $(now_ms),
  "result": "$(json_escape "$RESULT")",
  "commands": {
    "distributed": "RUN_OS2VM=1 RUN_TIMEOUT=180s tools/os2vm.sh",
    "singleVm": "just test-os headless",
    "regression": "just test-e2e && just test-os-dhcp"
  },
  "gates": {
    "muxLadder": {
      "passed": $( [[ "${MARKER_LINES["A_mux_bulk"]:-0}" -gt 0 && "${MARKER_LINES["A_mux_backpressure"]:-0}" -gt 0 ]] && echo "true" || echo "false" ),
      "aBulkLine": ${MARKER_LINES["A_mux_bulk"]:-0},
      "aBackpressureLine": ${MARKER_LINES["A_mux_backpressure"]:-0}
    },
    "link": {
      "dropSessionEvery": $OS2VM_DROP_SESSION_EVERY,
      "droppedAtoB": ${EVIDENCE["link_dropped_a_to_b"]:-0},
      "droppedBtoA": ${EVIDENCE["link_dropped_b_to_a"]:-0}
    },
    "perf": {
      "enabled": $OS2VM_BUDGET_ENABLE,
      "passed": $( [[ "$RESULT" == "success" ]] && echo "true" || echo "false" ),
      "observedMs": {
        "discovery": ${EVIDENCE["perf_discovery_ms"]:-0},
        "session": ${EVIDENCE["perf_session_ms"]:-0},
        "mux": ${EVIDENCE["perf_mux_ms"]:-0},
        "remote": ${EVIDENCE["perf_remote_ms"]:-0},
        "total": ${EVIDENCE["perf_total_ms"]:-0}
      }
    },
    "soak": {
      "enabled": $OS2VM_SOAK_ENABLE,
      "durationSecs": $OS2VM_SOAK_DURATION_SECS,
      "rounds": $OS2VM_SOAK_ROUNDS,
      "observedRoundsCompleted": ${EVIDENCE["soak_rounds_completed"]:-0},
      "failHits": {
        "aMux": ${EVIDENCE["soak_a_mux_fail_hits"]:-0},
        "bMux": ${EVIDENCE["soak_b_mux_fail_hits"]:-0},
        "aRemote": ${EVIDENCE["soak_a_remote_fail_hits"]:-0},
        "bRemote": ${EVIDENCE["soak_b_remote_fail_hits"]:-0},
        "aPanic": ${EVIDENCE["soak_a_panic_hits"]:-0},
        "bPanic": ${EVIDENCE["soak_b_panic_hits"]:-0}
      }
    }
  },
  "artifacts": {
    "summaryJson": "$(json_escape "$OS2VM_SUMMARY_JSON")",
    "summaryTxt": "$(json_escape "$OS2VM_SUMMARY_TXT")",
    "uartA": "$(json_escape "$UART_A")",
    "uartB": "$(json_escape "$UART_B")",
    "hostA": "$(json_escape "$HOST_A")",
    "hostB": "$(json_escape "$HOST_B")"
  }
}
EOF
}

on_exit() {
  local shell_exit=$1
  set +e
  if [[ "$RESULT" == "running" && "$shell_exit" -ne 0 ]]; then
    set_failure "OS2VM_E_UNEXPECTED" "unknown" "host" "unexpected shell failure before classified result"
  fi
  cleanup_qemu
  collect_marker_lines
  collect_pcap_summary "A" "$PCAP_A"
  collect_pcap_summary "B" "$PCAP_B"
  refine_failure_by_packets
  if [[ "$RESULT" == "running" ]]; then
    RESULT="success"
  fi
  printf '%s\n' "$RESULT" >"$OS2VM_RESULT_FILE"
  FINAL_EXIT_CODE=$(resolve_exit_code)
  write_summary_json
  write_summary_txt
  write_release_bundle_json
  if [[ "$OS2VM_PCAP_MODE" == "auto" && "$RESULT" == "success" ]]; then
    rm -f "$PCAP_A" "$PCAP_B"
  fi
  gc_run_artifacts
  agent_session_log "SUM" "tools/os2vm.sh:summary" "os2vm run summary" "{\"result\":\"$RESULT\",\"errorCode\":\"$ERROR_CODE\",\"phase\":\"$FAILED_PHASE\",\"summaryJson\":\"$OS2VM_SUMMARY_JSON\"}"
  if [[ "$OS2VM_SUMMARY_STDOUT" == "1" ]]; then
    echo "[summary] result=$RESULT code=${ERROR_CODE:-none} phase=${FAILED_PHASE:-none} node=${ERROR_NODE:-none} summary=$OS2VM_SUMMARY_JSON"
  fi
}

trap 'on_exit $?' EXIT

if phase_should_run "build"; then
  if ! run_phase "build" phase_build; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "launch"; then
  if ! run_phase "launch" phase_launch; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "discovery"; then
  if ! run_phase "discovery" phase_discovery; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "session"; then
  if ! run_phase "session" phase_session; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "mux"; then
  if ! run_phase "mux" phase_mux; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "remote"; then
  if ! run_phase "remote" phase_remote; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "perf"; then
  if ! run_phase "perf" phase_perf; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "soak"; then
  if ! run_phase "soak" phase_soak; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi
if phase_should_run "end"; then
  if ! run_phase "end" phase_end; then
    FINAL_EXIT_CODE=$(resolve_exit_code)
    exit "$FINAL_EXIT_CODE"
  fi
fi

if [[ "$RESULT" == "running" ]]; then
  RESULT="success"
fi
if [[ "$RUN_PHASE" != "end" ]]; then
  echo "[info] RUN_PHASE target '$RUN_PHASE' reached."
fi

# TASK-0023B P5-05: post-pass evidence bundles for both nodes.
# Mirrors scripts/qemu-test.sh; see that script for the env knob
# semantics (NEXUS_EVIDENCE_SEAL / NEXUS_EVIDENCE_DISABLE / CI).
# The 2-VM harness produces TWO UART logs ($UART_A, $UART_B), so we
# emit a separate bundle per node with `-a` / `-b` suffixed in the
# filename. A failure in either bundle is fatal (`set_failure +
# resolve_exit_code` so on_exit prints a structured summary).
if [[ "$RESULT" == "success" && "$RUN_PHASE" == "end" ]]; then
  os2vm_seal_required=0
  if [[ "${CI:-0}" == "1" || "${NEXUS_EVIDENCE_SEAL:-0}" == "1" ]]; then
    os2vm_seal_required=1
  fi
  if [[ "${NEXUS_EVIDENCE_DISABLE:-0}" == "1" ]]; then
    if [[ "$os2vm_seal_required" == "1" ]]; then
      echo "[error] NEXUS_EVIDENCE_DISABLE=1 is rejected when CI=1 (or NEXUS_EVIDENCE_SEAL=1) — refusing to drop the audit trail" >&2
      set_failure "OS2VM_E_EVIDENCE_DISABLED" "evidence" "host" "NEXUS_EVIDENCE_DISABLE=1 forbidden in CI"
      FINAL_EXIT_CODE=$(resolve_exit_code)
      exit "$FINAL_EXIT_CODE"
    fi
    echo "[warn] NEXUS_EVIDENCE_DISABLE=1: skipping post-pass evidence bundles (local dev only)" >&2
  else
    os2vm_evidence_dir="$ROOT/target/evidence"
    mkdir -p "$os2vm_evidence_dir"
    os2vm_utc=$(date -u +%Y%m%dT%H%M%SZ)
    os2vm_git=$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo "no-git")
    os2vm_profile=${PROFILE:-os2vm}

    os2vm_ne_cli=""
    for cand in \
      "${NEXUS_EVIDENCE_BIN:-}" \
      "$ROOT/target/debug/nexus-evidence" \
      "$ROOT/target/release/nexus-evidence" \
      /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-evidence \
      /tmp/cursor-sandbox-cache/*/cargo-target/release/nexus-evidence; do
      if [[ -n "$cand" && -x "$cand" ]]; then
        os2vm_ne_cli="$cand"
        break
      fi
    done
    if [[ -z "$os2vm_ne_cli" ]]; then
      echo "[info] building nexus-evidence CLI..." >&2
      (cd "$ROOT" && cargo build -p nexus-evidence --bin nexus-evidence --quiet) 1>&2
      for cand in \
        "$ROOT/target/debug/nexus-evidence" \
        /tmp/cursor-sandbox-cache/*/cargo-target/debug/nexus-evidence; do
        if [[ -x "$cand" ]]; then
          os2vm_ne_cli="$cand"
          break
        fi
      done
    fi
    if [[ -z "$os2vm_ne_cli" || ! -x "$os2vm_ne_cli" ]]; then
      echo "[error] nexus-evidence binary not found — cannot assemble bundle" >&2
      set_failure "OS2VM_E_EVIDENCE_BIN" "evidence" "host" "nexus-evidence CLI missing"
      FINAL_EXIT_CODE=$(resolve_exit_code)
      exit "$FINAL_EXIT_CODE"
    fi

    os2vm_rustc=$(rustc -V 2>/dev/null || echo "")
    os2vm_qemu=$("${QEMU:-qemu-system-riscv64}" --version 2>/dev/null | head -n1 || echo "")
    os2vm_host="$(uname -srm 2>/dev/null || echo unknown)"
    os2vm_build_sha=$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)
    os2vm_wallclock=$(date -u +%Y-%m-%dT%H:%M:%SZ)

    os2vm_assemble_node() {
      local node="$1"; local uart_path="$2"
      local out="$os2vm_evidence_dir/${os2vm_utc}-${os2vm_profile}-${os2vm_git}-${node}.tar.gz"
      if [[ ! -f "$uart_path" ]]; then
        echo "[warn] node $node uart log missing ($uart_path); skipping evidence bundle for this node" >&2
        return 0
      fi
      echo "[info] assembling evidence bundle (node $node): $out" >&2
      if ! "$os2vm_ne_cli" assemble \
          --uart="$uart_path" \
          --manifest="$NEXUS_PROOF_MANIFEST_PATH" \
          --profile="$os2vm_profile" \
          --out="$out" \
          --host-info="$os2vm_host node=$node" \
          --build-sha="$os2vm_build_sha" \
          --rustc-version="$os2vm_rustc" \
          --qemu-version="$os2vm_qemu" \
          --wall-clock="$os2vm_wallclock" \
          --env="PROFILE=$os2vm_profile" \
          --env="OS2VM_NODE=$node"; then
        echo "[error] nexus-evidence assemble failed for node $node" >&2
        return 1
      fi
      if [[ "$os2vm_seal_required" == "1" ]]; then
        local label="bringup"
        if [[ -n "${NEXUS_EVIDENCE_CI_PRIVATE_KEY_BASE64:-}" ]]; then
          label="ci"
        fi
        echo "[info] sealing evidence bundle (node $node, label=$label)" >&2
        if ! NEXUS_EVIDENCE_BIN="$os2vm_ne_cli" "$ROOT/tools/seal-evidence.sh" "$out" --label="$label"; then
          echo "[error] tools/seal-evidence.sh failed for $out" >&2
          return 1
        fi
      fi
      return 0
    }

    if ! os2vm_assemble_node "a" "${UART_A:-$ROOT/uart-a.txt}"; then
      set_failure "OS2VM_E_EVIDENCE_NODE_A" "evidence" "A" "evidence pipeline failed for node A"
      FINAL_EXIT_CODE=$(resolve_exit_code)
      exit "$FINAL_EXIT_CODE"
    fi
    if ! os2vm_assemble_node "b" "${UART_B:-$ROOT/uart-b.txt}"; then
      set_failure "OS2VM_E_EVIDENCE_NODE_B" "evidence" "B" "evidence pipeline failed for node B"
      FINAL_EXIT_CODE=$(resolve_exit_code)
      exit "$FINAL_EXIT_CODE"
    fi

    if [[ "$os2vm_seal_required" != "1" ]]; then
      echo "[info] evidence bundles assembled unsigned (set NEXUS_EVIDENCE_SEAL=1 to seal)" >&2
    fi
  fi
fi

FINAL_EXIT_CODE=$(resolve_exit_code)
exit "$FINAL_EXIT_CODE"
