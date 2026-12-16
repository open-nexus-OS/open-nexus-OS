#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: nothing that identifies a person or a device is committed (CLAUDE.md
#          `security-invariants`, operator 2026-12-14): no MAC address, no private key block, no
#          password, passphrase, Wi-Fi key or token written as a value. Found on 2026-12-14: the
#          board's MAC from its EEPROM in a measurement README (before push) and an access point's
#          address in a stock kernel log (pushed 2026-09-30). Every file of the tree is scanned —
#          tracked or new; git-ignored output (build/, target/) is not the tree — and, unlike the
#          retired-names gate, dated records are NOT exempt: a value that identifies a device does
#          not belong in a ledger, a measurement or the changelog either. A synthetic value (a test
#          MAC, a fixture key) is allowed only by a line in config/identifying-values-allow.txt
#          that names its class, its file (or `*`) and the value (or `*`), with the reason.
#          Measurements record the source and the format ("TLV 0x24, 6 bytes"), never the value.
#          Every run first proves the scanner on a fixture tree (`--self-test` runs only that).
# OWNERS:  @runtime @tools-team
# STATUS:  Functional
# API_STABILITY: Internal (a `just check` gate)
# TEST_COVERAGE: the built-in self-test (hits and skips on a fixture tree)
#
# Exit codes: 0 no unallowed value · 1 a value found · 2 the scanner's self-test failed
set -euo pipefail
cd "$(dirname "$0")/.."

ALLOW_FILE="config/identifying-values-allow.txt"
SELF="scripts/check-identifying-values.sh"

# class ; extended regex (git grep -E) ; case-insensitive (1/0)
CLASSES=(
  'mac;([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2};0'
  'mac;([0-9A-Fa-f]{2}-){5}[0-9A-Fa-f]{2};0'
  'private-key;-----BEGIN ([A-Z0-9]+ )*PRIVATE KEY-----;0'
  "credential;(password|passwd|passphrase|wpa_psk|psk|api[_-]?key|secret[_-]?key|access[_-]?token|auth[_-]?token)[\"']?[[:space:]]*[:=][[:space:]]*[\"'][^\"'[:space:]<\${][^\"'[:space:]]{5,}[\"'];1"
)
# (A placeholder — `<none>`, `${VAR}`, `{{name}}` — is not a value: its first character is excluded.)

# allowed <allow-file> <class> <path> <value>: 0 when a line of the allow file covers the hit.
allowed() {
  local file="$1" class="$2" path="$3" value="$4" c p v _
  [[ -f "$file" ]] || return 1
  while read -r c p v _; do
    [[ -z "$c" || "$c" == \#* ]] && continue
    [[ "$c" == "$class" ]] || continue
    # shellcheck disable=SC2053 # the path is a glob on purpose
    [[ "$p" == "*" || "$path" == $p ]] || continue
    [[ "$v" == "*" || "${v,,}" == "${value,,}" ]] && return 0
  done < "$file"
  return 1
}

# scan <repo> <allow-file>: one line per unallowed hit, `path:line: <class> <value>`.
scan() {
  local repo="$1" allow="$2" entry class regex fold hits path line value opts
  for entry in "${CLASSES[@]}"; do
    IFS=';' read -r class regex fold <<< "$entry"
    opts=(--untracked -n -I -o -w -E)
    [[ "$fold" == 1 ]] && opts+=(-i)
    hits="$(git -C "$repo" grep "${opts[@]}" -e "$regex" -- . \
      ":(exclude)$ALLOW_FILE" ":(exclude)$SELF" || true)"
    [[ -z "$hits" ]] && continue
    while IFS= read -r hit; do
      path="${hit%%:*}"
      line="${hit#*:}"; line="${line%%:*}"
      value="${hit#*:*:}"
      allowed "$repo/$allow" "$class" "$path" "$value" && continue
      # A credential's value is never echoed back, only where it is.
      [[ "$class" == credential ]] && value="<value withheld>"
      echo "$path:$line: $class $value"
    done <<< "$hits"
  done
}

self_test() {
  local dir hits
  dir="$(mktemp -d)"
  git -C "$dir" init -q
  mkdir -p "$dir/docs/measurements" "$dir/tests" "$dir/config" "$dir/build" "$dir/tasks"
  echo 'base MAC = aa:bb:cc:dd:ee:01' > "$dir/docs/measurements/README.md"     # hit (a device)
  echo 'node A: 52:54:00:12:34:0a' > "$dir/tasks/TASK-1.md"                  # allowed value
  echo 'at 12:34:56 the link came up' > "$dir/docs/time.md"                  # a time, no hit
  echo 'id 0x001cc916, pads 0x41' > "$dir/docs/regs.md"                      # register words
  printf -- '-----BEGIN PRIVATE KEY-----\nfixture\n' > "$dir/tests/fixture.rs" # allowed file
  printf -- '-----BEGIN RSA PRIVATE KEY-----\n' > "$dir/docs/leak.md"          # hit
  echo 'wpa_psk = "correct-horse-battery"' > "$dir/docs/wifi.conf"           # hit (credential)
  echo 'PASSWORD: "<none>"' > "$dir/docs/none.md"                            # placeholder, no hit
  echo 'build/' > "$dir/.gitignore"
  echo 'mac aa:bb:cc:dd:ee:02' > "$dir/build/uart.log"                       # ignored output
  {
    echo 'mac * 52:54:00:12:34:0a  # synthetic'
    echo 'private-key tests/fixture.rs *  # fixture'
  } > "$dir/$ALLOW_FILE"
  git -C "$dir" add docs tests tasks config .gitignore
  echo 'peer 11-22-33-44-55-66' > "$dir/new-untracked.md"                    # hit (not yet added)
  hits="$(scan "$dir" "$ALLOW_FILE" | wc -l)"
  rm -rf "$dir"
  if [[ "$hits" -ne 4 ]]; then
    echo "[FAIL] identifying-values scanner self-test: expected 4 hits on fixtures, got $hits" >&2
    exit 2
  fi
  echo "[ok]   identifying-values scanner self-test (4 hits: a MAC in a measurement, a key block, a Wi-Fi key, a new file; allowed values, times, register words, placeholders and ignored output skipped)"
}

self_test
[[ "${1:-}" == "--self-test" ]] && exit 0

found="$(scan . "$ALLOW_FILE")"
if [[ -n "$found" ]]; then
  echo "$found" >&2
  echo "[FAIL] $(wc -l <<< "$found") value(s) that identify a device or a person — record the source and the format, never the value; a synthetic value goes into $ALLOW_FILE with its reason" >&2
  exit 1
fi
echo "[PASS] identifying values: none in the tree outside $ALLOW_FILE"
