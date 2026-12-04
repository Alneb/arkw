#!/usr/bin/env bash
# gate.sh — the verdict for arkw. Prints a final PASS/FAIL line; trust the text,
# not any single exit code (zsh/bash pipe-status caveats in the user's CLAUDE.md).
#
#   fmt  -> clippy (warnings are errors) -> tests
# The fixture-backed tests self-skip when fixtures/*.zim is absent, so the gate
# is green on a clean checkout; place a ZIM in fixtures/ to exercise them.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 2

fail=0
step() { echo; echo "== $* =="; }

# xapian-sys links a static libxapian built by build-xapian.sh. Build it on
# first use (idempotent; minutes once, instant after) so a fresh clone gates.
step "static libxapian"
bash docs/scripts/build-xapian.sh "${XAPIAN_PREFIX:-}" || { echo "  xapian: FAIL"; echo; echo "GATE: FAIL"; exit 1; }

step "cargo fmt --check"
cargo fmt --all --check || { echo "  fmt: FAIL (run: cargo fmt --all)"; fail=1; }

step "cargo clippy (-D warnings)"
cargo clippy --workspace --all-targets -- -D warnings || { echo "  clippy: FAIL"; fail=1; }

step "cargo test"
cargo test --workspace || { echo "  test: FAIL"; fail=1; }

echo
if [ "$fail" = 0 ]; then echo "GATE: PASS"; else echo "GATE: FAIL"; fi
exit "$fail"
