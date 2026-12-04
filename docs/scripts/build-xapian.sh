#!/usr/bin/env bash
# build-xapian.sh — build a *static* libxapian into a prefix, so arkw's release
# binary carries Xapian inside it (no libxapian on the target machine).
#
#   bash docs/scripts/build-xapian.sh [PREFIX]     # default PREFIX: <repo>/.deps/xapian
#
# Used identically by local dev, GitHub CI (cached by version) and the
# container build — one recipe, no drift. Idempotent: exits early when PREFIX
# already holds this version. `crates/xapian-sys/build.rs` finds the result via
# $XAPIAN_PREFIX, else <repo>/.deps/xapian.
#
# Integrity: the tarball's SHA-256 is pinned below. It was taken from a tarball
# whose GPG signature verified against Olly Betts' release key
# 08E2400FF7FE8FEDE3ACB52818147B073BAD2B07 (session 002). Bumping VERSION
# means re-verifying the .asc and updating SHA256.
set -euo pipefail

VERSION=1.4.33
SHA256=615d97f14a598e415047b1337eae9cacaeed4a7601a8d20663b514e01a0ae119
URL="https://oligarchy.co.uk/xapian/${VERSION}/xapian-core-${VERSION}.tar.xz"

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
# An empty $1 (gate.sh passes "${XAPIAN_PREFIX:-}") also means the default.
PREFIX="${1:-$REPO/.deps/xapian}"
STAMP="$PREFIX/.arkw-xapian-version"

log() { echo "[build-xapian] $*"; }

if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$VERSION" ] && [ -f "$PREFIX/lib/libxapian.a" ]; then
  log "xapian-core $VERSION already in $PREFIX — nothing to do"
  exit 0
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/build-xapian.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

log "downloading xapian-core $VERSION"
curl -sSfL "$URL" -o "$WORK/src.tar.xz"

log "verifying SHA-256"
echo "$SHA256  $WORK/src.tar.xz" | sha256sum -c --quiet - || { log "CHECKSUM MISMATCH — refusing to build"; exit 1; }

tar -xf "$WORK/src.tar.xz" -C "$WORK"
cd "$WORK/xapian-core-$VERSION"

# ccache breaks inside read-only sandboxes and buys nothing for a one-off build.
export CCACHE_DISABLE=1
# -fPIC: the archive is linked into a Rust binary that may be PIE.
# ac_cv_header_uuid_*=no: pretend libuuid is absent so Xapian takes its Linux
# fallback (reads /proc/sys/kernel/random/uuid). That drops the libuuid link
# dependency, so the only thing libxapian.a still needs is zlib — which
# xapian-sys links statically via libz-sys. UUIDs are only generated when
# *creating* a database; arkw only reads, so the fallback is never even hit.
log "configuring (static only, no libuuid, prefix $PREFIX)"
./configure --prefix="$PREFIX" --disable-shared --enable-static \
  ac_cv_header_uuid_uuid_h=no ac_cv_header_uuid_h=no \
  --disable-documentation CXXFLAGS="-O2 -fPIC" CFLAGS="-O2 -fPIC" > "$WORK/configure.log" 2>&1 \
  || { tail -30 "$WORK/configure.log"; log "configure FAILED"; exit 1; }

log "compiling with $(nproc) jobs (a few minutes)"
make -j"$(nproc)" > "$WORK/make.log" 2>&1 || { tail -40 "$WORK/make.log"; log "make FAILED"; exit 1; }
make install > "$WORK/install.log" 2>&1 || { tail -20 "$WORK/install.log"; log "install FAILED"; exit 1; }

echo "$VERSION" > "$STAMP"
log "done: $PREFIX/lib/libxapian.a"
