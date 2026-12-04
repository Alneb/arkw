#!/usr/bin/env bash
# fetch-test-zims.sh — download the public test ZIMs the fixture tests use.
#
#   bash docs/scripts/fetch-test-zims.sh
#
# Source: openzim's zim-testing-suite (the files libzim's own tests use),
# pinned to a release tag and verified by SHA-256. They land in fixtures/,
# which is gitignored. The ZIMs are downloaded, never committed. Idempotent:
# a file whose hash already matches is not downloaded again.
#
#   fixtures/climate.zim          wikipedia_en_climate_change_mini_2024-06
#                                 (9 MB, ~20k entries, new namespace scheme,
#                                 English full-text index with bare stems)
#   fixtures/wikibooks_be_old.zim wikibooks_be_all_nopic_2017-02, "withns"
#                                 (old A/-namespace layout, no index)
set -euo pipefail

TAG=0.10.0
BASE="https://raw.githubusercontent.com/openzim/zim-testing-suite/${TAG}/data"
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$REPO/fixtures"
mkdir -p "$OUT"

# name in fixtures/ | path in the suite | sha256
FILES=(
  "climate.zim|nons/wikipedia_en_climate_change_mini_2024-06.zim|3485a2c475a2356331f33f137ce26ed7116e62c7062d73a7773362d6dff005f4"
  "wikibooks_be_old.zim|withns/wikibooks_be_all_nopic_2017-02.zim|99465e14effc7f951e9c017b4b3cee91967eb49c556d9f4f0d674adbe80d78c2"
)

log() { echo "[fetch-test-zims] $*"; }

for spec in "${FILES[@]}"; do
  IFS='|' read -r name src sum <<<"$spec"
  dst="$OUT/$name"
  if [ -f "$dst" ] && echo "$sum  $dst" | sha256sum -c --quiet - 2>/dev/null; then
    log "$name: present, hash OK"
    continue
  fi
  log "$name: downloading $src (zim-testing-suite $TAG)"
  curl -sSfL "$BASE/$src" -o "$dst.part"
  echo "$sum  $dst.part" | sha256sum -c --quiet - || { rm -f "$dst.part"; log "$name: CHECKSUM MISMATCH"; exit 1; }
  mv "$dst.part" "$dst"
  log "$name: OK"
done
