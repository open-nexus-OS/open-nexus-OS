#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: BSD-3-Clause
#
# CONTEXT: The radio's reference (README.md): builds the openly licensed driver's C files against the
#          headers of the running kernel, links them without a kernel and runs the cases of
#          source/drivers/net/wifid/chip/tests/radio.rs, one trace a case.
# OWNERS: @drivers
# STATUS: Functional
# TEST_COVERAGE: WLAN_ORACLE=<out> cargo test -p wlan-chip --test radio
# USAGE: source/drivers/net/wifid/chip/oracle/oracle.sh <directory with the reference's sources> <output directory>

set -euo pipefail

[[ $# -eq 2 && -f "$1/rtw8852b.c" ]] || { sed -n 's/^# USAGE: //p' "$0" >&2; exit 2; }
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(cd "$1" && pwd)"
mkdir -p "$2"
OUT="$(cd "$2" && pwd)"
KERNEL="${KERNEL_HEADERS:-/usr/lib/modules/$(uname -r)/build}"
[[ -d "$KERNEL/include/linux" ]] || {
  # A kernel updated since the last start took its headers along.
  KERNEL="$(ls -d /usr/lib/modules/*/build | tail -1)"
}

FILES=(rtw8852b rtw8852b_common rtw8852b_rfk rtw8852b_table rtw8852b_rfk_table efuse util phy mac
       fw chan cam regd sar coex ps ser core)

compile() {
  local arch="$KERNEL/arch/x86"
  gcc -std=gnu11 -nostdinc -isystem "$(gcc -print-file-name=include)" -I"$HERE/include" \
    -I"$arch/include" -I"$arch/include/generated" -I"$KERNEL/include" \
    -I"$arch/include/uapi" -I"$arch/include/generated/uapi" \
    -I"$KERNEL/include/uapi" -I"$KERNEL/include/generated/uapi" \
    -include "$KERNEL/include/linux/compiler-version.h" -include "$KERNEL/include/linux/kconfig.h" \
    -include "$KERNEL/include/linux/compiler_types.h" -include "$HERE/include/compat.h" \
    -D__KERNEL__ -DMODULE -DKBUILD_MODNAME='"oracle"' -DKBUILD_BASENAME='"oracle"' \
    -DKBUILD_MODFILE='"oracle"' -I"$SRC" -O1 -w -fms-extensions -fno-strict-aliasing \
    -fno-stack-protector -fcf-protection=none -mno-red-zone -fno-pic -fno-pie -fno-common \
    -funsigned-char -c "$1" -o "$OUT/$(basename "$1" .c).o"
}
export -f compile
export HERE SRC OUT KERNEL
printf '%s\n' "${FILES[@]/%/.c}" | sed "s|^|$SRC/|" | cat - <(echo "$HERE/run.c") \
  | xargs -P "$(($(nproc) / 2 + 1))" -I{} bash -c 'compile {}'
objcopy --globalize-symbol=rtw89_fw_h2c_scan_list_offload_ax "$OUT/fw.o"

own=(-O1 -w -fno-pie -fno-builtin)
gcc "${own[@]}" -c "$HERE/host.c" -o "$OUT/host.o"
gcc "${own[@]}" -c "$HERE/registers.c" -o "$OUT/registers.o"
objects=("${FILES[@]/%/.o}" run.o host.o registers.o)
ld -r -o "$OUT/all.o" "${objects[@]/#/$OUT/}"

# What is still missing and is not the C library's does nothing. Locks and frees do so in silence.
nm "$OUT/all.o" | awk '$1 == "U" { print $2 }' | sort -u >"$OUT/missing"
{
  echo 'extern void oracle_stub(const char *);'
  while read -r name; do
    case "$name" in
      calloc | fflush | fputs | fprintf | vfprintf | stderr | stdout | setvbuf | strtol | strtoull | \
        __isoc23_strtol | __isoc23_strtoull | vsnprintf | memcmp | memcpy | memset | memmove | strlen | \
        snprintf | strcmp | memchr | strcpy | strnlen | fwrite | _GLOBAL_OFFSET_TABLE_) ;;
      *free* | *lock* | *might_resched* | *init_waitqueue* | *init_swait* | init_timer_key | *skb_reason*)
        echo "long $name(void) { return 0; }" ;;
      *) echo "long $name(void) { oracle_stub(\"$name\"); return 0; }" ;;
    esac
  done <"$OUT/missing"
} >"$OUT/stubs.c"
gcc "${own[@]}" -c "$OUT/stubs.c" -o "$OUT/stubs.o"
gcc -no-pie -z noexecstack "$OUT/all.o" "$OUT/stubs.o" -o "$OUT/oracle"

# Seed, front end, the country's place in the limits, then center, primary and width, twice.
n=0
while read -r -a case; do
  "$OUT/oracle" "${case[@]}" >"$OUT/c$n.txt" 2>"$OUT/c$n.err" &
  n=$((n + 1))
done <<'EOF'
1 1 0 6 6 0 38 36 1
2 2 1 1 1 0 106 100 2
3 1 2 13 13 0 155 161 2
4 3 3 14 14 0 52 52 0
5 5 1 3 1 1 165 165 0
6 4 2 11 13 1 142 144 1
7 1 1 42 48 2 11 11 0
8 2 0 100 100 0 58 60 2
9 1 3 36 36 0 40 40 0
10 1 2 1 1 0 6 6 0
11 6 1 149 149 0 173 173 0
12 7 0 8 6 1 122 116 2
EOF
wait
! grep -l '^BAD' "$OUT"/c*.txt || { echo "[oracle] a register outside the file" >&2; exit 1; }
echo "[oracle] $n traces in $OUT"
