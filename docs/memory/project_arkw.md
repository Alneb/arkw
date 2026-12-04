---
name: project-arkw
description: What arkw is, its standing rules, and how to verify work.
metadata:
  type: project
---

# arkw

A from-scratch Rust replacement for `kiwix-serve`: serve offline ZIM archives
with embedded-Xapian full-text search, a lean axum+htmx UI, and **live
hot-reload** of the ZIM directory. Public on GitHub (`alneb/arkw`,
`GPL-3.0-or-later`, because it links GPL `libxapian`). Deployment specifics,
hosts and local-sandbox notes live in the gitignored `private.md`
([[private-deploy]]). Read it if present, and never commit it.

## Standing rules (from the user)

- **Design the UI from scratch**: do NOT clone kiwix's look. Only the URL
  scheme stays compatible. See [[parity-scope]].
- **Out of scope** (separate, later projects): a ZIM *fetcher* and a website
  *page-downloader*. Architect clean seams so a fetcher can later fold into
  arkw's UI.
- Search = bind `libxapian` via FFI, not a pure-Rust Xapian reader.
- Frontend = axum + htmx + Maud + hand-written CSS (one static binary, no Node).
- **Keep the repo publishable**: no hosts, home paths, personal tooling or
  ZIMs in tracked files. Public test data only comes from
  `docs/scripts/fetch-test-zims.sh`.

## Workspace

- `crates/zim`: pure-Rust ZIM reader (mmap, lazy zstd/xz clusters,
  `content_namespace()` C vs old A). `direct_access` gives the absolute byte
  range of an uncompressed blob, used to open the embedded Xapian index in
  place.
- `crates/xapian-sys`: C++ shim plus a safe Rust API over a **statically
  linked** libxapian 1.4.33, built from source by
  `docs/scripts/build-xapian.sh` (no sudo, no system xapian). `stemming()`
  detects the index's stem style.
- `crates/arkw`: the axum server. kiwix URL surface, date aliases,
  ETag/Range, suggest, full-text `/search` (`fts.rs`), ArcSwap plus
  inotify/periodic hot-reload. Interim UI in `views.rs`; the real one is
  Phase 3. Details: DESIGN.md.

## Verify

- `bash docs/scripts/fetch-test-zims.sh` (once), then `bash docs/scripts/gate.sh`
  (fmt + clippy -D warnings + tests, including in-process HTTP tests in
  `routes.rs`).
- Public fixtures: `climate.zim` (modern, bare-stem index) and
  `wikibooks_be_old.zim` (old A/ layout).
- Quick look: `cargo run -p zim --example dump -- <file>`;
  `cargo run -p xapian-sys --example xq -- <file> english <query>`.

## Standing requirements

- **One self-contained release binary**: only glibc dynamic. Enforced by
  `docs/scripts/check-binary-deps.sh` (CI runs it strict). Never add a
  dependency that links a system `.so` without its static option.
- **GitHub CI** builds, tests against the public ZIMs, and smoke-tests the
  release binary with a real search (`.github/workflows/ci.yml`).

## Gotchas

- `ccache` breaks C/C++ builds in read-only sandboxes: `.cargo/config.toml`
  sets `CCACHE_DISABLE=1`; build-xapian.sh exports it too.
- libstdc++ is static only where `libstdc++.a` exists (Fedora:
  `libstdc++-static`); CI requires it.
- Never assume one index style: real ZIMs store bare stems, `Z`-prefixed
  stems, or plain words (DESIGN.md "What a libzim index looks like").
- Session logs (`docs/memory/sessions/`) are gitignored by the user's choice.

_Updated in [session-002](sessions/session-002-2026-12-04.md) — 2026-12-04._
