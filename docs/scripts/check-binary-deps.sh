#!/usr/bin/env bash
# check-binary-deps.sh — assert the arkw binary is self-contained: its only
# dynamic dependencies are the glibc runtime every Linux system has. Xapian,
# zlib, liblzma, zstd (and libstdc++ when ARKW_STATIC_STDCXX=1 at build time)
# must be compiled in.
#
#   bash docs/scripts/check-binary-deps.sh [BINARY]   # default target/release/arkw
#   STRICT_STDCXX=1 ...                               # also forbid libstdc++.so
#
# Prints every dependency with a verdict, then a final PASS/FAIL line.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 2
BIN="${1:-target/release/arkw}"
[ -x "$BIN" ] || { echo "no binary at $BIN (cargo build --release -p arkw)"; echo "DEPS: FAIL"; exit 1; }

# Allowed: the glibc family + the kernel vDSO + the dynamic loader.
allowed='^(linux-vdso\.so|libc\.so|libm\.so|libgcc_s\.so|ld-linux[-a-z0-9_]*\.so|libpthread\.so|libdl\.so|librt\.so)'
if [ "${STRICT_STDCXX:-0}" != 1 ]; then
  allowed="${allowed%)}|libstdc\\+\\+\\.so)"
fi

fail=0
while read -r name _; do
  [ -z "$name" ] && continue
  base="${name##*/}"
  if [[ "$base" =~ $allowed ]]; then
    echo "  ok       $base"
  else
    echo "  BUNDLE?  $base  <- should be linked statically"
    fail=1
  fi
done < <(ldd "$BIN" | sed -E 's/^[[:space:]]+//')

echo "size: $(du -h "$BIN" | cut -f1)"
if [ "$fail" = 0 ]; then echo "DEPS: PASS"; else echo "DEPS: FAIL"; fi
exit "$fail"
