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
`AGPL-3.0-or-later`, chosen by the user; it links GPL-2.0+ `libxapian`). Deployment specifics,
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
  inotify/periodic hot-reload, viewer + themes (UI.md), security limits
  (SECURITY.md). Details: DESIGN.md.

## Verify

- `bash docs/scripts/fetch-test-zims.sh` (once), then `bash docs/scripts/gate.sh`
  (fmt + clippy -D warnings + tests, including in-process HTTP tests in
  `routes.rs`).
- Public fixtures: `climate.zim` (modern, bare-stem index) and
  `wikibooks_be_old.zim` (old A/ layout).
- Quick look: `cargo run -p zim --example dump -- <file>`;
  `cargo run -p xapian-sys --example xq -- <file> english <query>`.

## Standing requirements

- **One self-contained release binary**: shipped builds are fully static
  (musl, built in the Dockerfile's Alpine stage); local glibc builds have only
  glibc dynamic. Enforced by `docs/scripts/check-binary-deps.sh`. Never add a
  dependency that links a system `.so` without its static option.
- **Release profile**: fat LTO, codegen-units=1, no debug info, stripped (the
  user asked: "use LTO no debug symbols and optimized").
- **Container**: as simple as possible and non-root (the user's words) →
  `FROM scratch` + the static binary, `USER 65534:65534`.
- **Releases**: tag `vX.Y.Z` → `.github/workflows/release.yml` → GitHub
  Release tarballs (amd64 + arm64 musl) + `ghcr.io/alneb/arkw` multi-arch.
- **License: AGPL-3.0-or-later** (the user: "the licence is agpl"). Every page
  has a footer link to the source (AGPL §13).
- **GitHub CI** builds, tests against the public ZIMs, and smoke-tests the
  release binary with a real search (`.github/workflows/ci.yml`).

## Gotchas

- **Don't build locally** (the user, session 002): no local docker/podman
  image builds. Verify Dockerfile/release changes via CI (`gh workflow run
  release.yml` = dry run). cargo build/gate for normal dev is fine.

- `ccache` breaks C/C++ builds in read-only sandboxes: `.cargo/config.toml`
  sets `CCACHE_DISABLE=1`; build-xapian.sh exports it too.
- libstdc++ is static only where `libstdc++.a` exists (Fedora:
  `libstdc++-static`); CI requires it.
- Never assume one index style: real ZIMs store bare stems, `Z`-prefixed
  stems, or plain words (DESIGN.md "What a libzim index looks like").
- Session logs (`docs/memory/sessions/`) are gitignored by the user's choice.

_Updated in [session-002](sessions/session-002-2026-12-04.md) — 2026-12-04._

## Learned in session 004 (2026-12-05)

- `fixtures/fmhy.zim` is the OLD **wget-2-zim** capture (Jan 2026): VitePress
  per-page chunks missing, so in-page clicks hit "not found". It is NOT a fair
  test of arkw. The real downloader (emserv-config `emserv-zim`, zimit 3.1.3 +
  autoclick, since 2026-09-29) makes working ZIMs, e.g. the server's
  `/media/hdd1/webarchive/fmhy_2026-11.zim` (warc2zim, wombat replay). The
  user confirmed links work with that one in arkw.
- Books open in the **viewer** (`/viewer/…`: bar + sandboxed iframe), never
  with UI injected into the page (only the theme style is). See docs/UI.md.
- The look went through 4 passes; "too AIy" (gradients/glow/pills) and the
  teal/serif/keystone identity are both rejected. Current = plain catalogue.
- Real-click testing: drive headless chromium over CDP with python
  `websocket-client` (no Playwright on the laptop).

_Updated in [session-004](sessions/session-004-2026-12-05.md) — 2026-12-05._
