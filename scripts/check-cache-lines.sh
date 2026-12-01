#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: TASK-0330 P10 gate. A hot word other harts write or spin on owns its cache line
# (`sync::CacheLine`): two that shared one hung the board (cycle 5), and the compiler undid the
# padding once (a static it split kept its alignment, not its size). Every `CacheLine` static of
# the kernel carries `#[used]` and lies in the link section `.data.cache_line`; the linker script
# asserts that the section is exactly one line per word. This script keeps the two in step: no
# `CacheLine` static outside the section, and the script's count is the sources' count. Every run
# first proves the scanner on fixtures (`--self-test` runs only that).
set -euo pipefail
cd "$(dirname "$0")/.."

SRC=source/kernel/neuron/src
LD=source/kernel/neuron-boot/kernel.ld

# scan <dir>: the CacheLine statics as "file:line ok|bare" (the attributes within three lines).
scan() {
  grep -rnE '^[[:space:]]*(pub(\([a-z]+\))? )?static [A-Z0-9_]+: CacheLine<' --include='*.rs' "$1" |
    while IFS=: read -r file line _; do
      from=$((line > 3 ? line - 3 : 1))
      attrs="$(sed -n "${from},$((line - 1))p" "$file")"
      if grep -q '#\[used\]' <<<"$attrs" && grep -q 'link_section = "\.data\.cache_line"' <<<"$attrs"; then
        echo "$file:$line ok"
      else
        echo "$file:$line bare"
      fi
    done || true
}

self_test() {
  local dir
  dir="$(mktemp -d)"
  trap 'rm -rf "$dir"' RETURN
  cat >"$dir/good.rs" <<'EOF'
#[used]
#[cfg_attr(target_os = "none", link_section = ".data.cache_line")]
static A: CacheLine<AtomicUsize> = CacheLine::new(AtomicUsize::new(0));
EOF
  cat >"$dir/bare.rs" <<'EOF'
#[used]
static B: CacheLine<AtomicUsize> = CacheLine::new(AtomicUsize::new(0));
EOF
  local got
  got="$(scan "$dir" | awk '{print $2}' | sort | tr '\n' ' ')"
  [ "$got" = "bare ok " ] || { echo "check-cache-lines: self-test failed: '$got'" >&2; exit 2; }
}

self_test
[ "${1:-}" = "--self-test" ] && exit 0

found="$(scan "$SRC")"
if grep -q ' bare$' <<<"$found"; then
  echo "[FAIL] a CacheLine static outside .data.cache_line (or without #[used]):" >&2
  grep ' bare$' <<<"$found" >&2
  exit 1
fi
count="$(grep -c ' ok$' <<<"$found")"
asserted="$(sed -nE 's/^ASSERT\(__cache_lines_end - __cache_lines_start == 64 \* ([0-9]+),.*/\1/p' "$LD")"
if [ "$count" != "$asserted" ]; then
  echo "[FAIL] $count CacheLine statics in $SRC, $LD asserts ${asserted:-none}" >&2
  exit 1
fi
echo "check-cache-lines: $count words, each on a line of its own (asserted by the link)"
