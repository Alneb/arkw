# arkw docs index

- [DESIGN.md](DESIGN.md) — why arkw exists, the ZIM format as the reader reads
  it, the embedded-Xapian mechanism (de-risked), licensing, deploy.
- [UI.md](UI.md) — the from-scratch UI design language (Phase 3; draft — homepage direction open).
- [memory/](memory/MEMORY.md) — durable project facts and session logs.
- [scripts/gate.sh](scripts/gate.sh) — the verdict: static libxapian + fmt + clippy + tests.
- [scripts/build-xapian.sh](scripts/build-xapian.sh) — build pinned, static xapian-core into `.deps/xapian` (local, CI, image).
- [scripts/check-binary-deps.sh](scripts/check-binary-deps.sh) — assert the release binary is self-contained (only glibc dynamic).
- [scripts/fetch-test-zims.sh](scripts/fetch-test-zims.sh) — download the public openzim test ZIMs into `fixtures/` (pinned, hashed; CI uses it).
- [../.github/workflows/ci.yml](../.github/workflows/ci.yml) — CI: gate + self-contained release binary artifact.
- [../.github/workflows/release.yml](../.github/workflows/release.yml) — on tag `vX.Y.Z`: static musl binaries (amd64/arm64) as a GitHub Release + multi-arch `FROM scratch` image on GHCR.
- [../Dockerfile](../Dockerfile) — Alpine builder → static binary → `scratch` runtime as uid 65534.

## Roadmap (phases)

0. **Spike** — ZIM reader + prove the embedded Xapian index opens in place. ✅
   (session 002: real libxapian, statically linked, queries the index in place.)
1. **Reader + content server** — `/content`, `/`, `/random`, `/suggest`,
   title-only `/search`, hot-reload. ✅ (session 002; see DESIGN.md "The HTTP server")
2. **Xapian FTS** — `crates/xapian-sys` ✅ (shim + safe API + tests);
   `/search` full-text with highlighted snippets, paging, multi-book merge ✅
   (session 002; DESIGN.md "Full-text `/search`"). OpenSearch `format=xml` still to do.
3. **The pretty UI** — designed from scratch (not a kiwix clone).
4. **Deploy + parity** — container image, OPDS `/catalog`, remaining kiwix surfaces.

Later, as separate projects: fold the ZIM fetcher into the UI; a Rust website
page-downloader.

_Updated in [session-002](memory/sessions/session-002-2026-12-04.md) — 2026-12-04._
