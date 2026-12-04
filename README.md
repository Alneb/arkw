# arkw

[![CI](https://github.com/alneb/arkw/actions/workflows/ci.yml/badge.svg)](https://github.com/alneb/arkw/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](#license)

**A fast, self-reloading server for offline [ZIM](https://wiki.openzim.org/wiki/ZIM_file_format) libraries,
written from scratch in Rust.** It replaces `kiwix-serve`.

ZIM files are how Wikipedia, Wiktionary, Stack Exchange, Project Gutenberg,
DevDocs and many other sites are packaged for offline use. Put a directory of
them behind arkw and you get one website for browsing and searching all of them.
Drop a new `.zim` into the directory and it appears within seconds, with no
restart.

> **Status: early, working.** Reading, serving, full-text search and
> hot-reload work and are tested against real archives. The interface is a
> tidy interim one; the designed UI is the next phase. See the
> [roadmap](docs/INDEX.md#roadmap-phases).

## Why another ZIM server?

| | kiwix-serve | arkw |
|---|---|---|
| New or updated ZIM | restart the server | picked up live (inotify + periodic rescan) |
| Half-downloaded file in the directory | n/a (files are only read at startup) | ignored until complete (`.part`, truncated archives) |
| Full-text search | libzim | the same embedded Xapian index, opened in place, nothing extracted |
| Index stemming styles | queries every index one way | detects how each index stored stems and queries it that way |
| Deployment | libzim + libkiwix + ICU + … | **one fully static binary**; the container image is `FROM scratch` |
| URLs | `/content/<book>/<path>`, `/search`, `/suggest`, `/random` | the same, so existing links and bookmarks keep working |

## Features

- **Pure-Rust ZIM reader** (`crates/zim`). The file is memory-mapped, and
  zstd/xz clusters are decompressed lazily with a small cache. It reads both
  the modern `C/` layout and old `A/`-namespace archives. No libzim.
- **Full-text search over the index already inside each ZIM.** The Xapian
  database embedded in the archive is opened in place (file descriptor +
  offset) through a small C++ shim over a statically linked `libxapian`
  (`crates/xapian-sys`), so there is no re-indexing and nothing is unpacked to
  disk.
  - Ranked results with highlighted snippets, and paging.
  - All books searched at once, merged by relevance.
  - Accent-insensitive queries, with CJK n-gram handling.
  - `AND`/`OR`/`NOT` and `+word`/`-word`. Quoted phrases act like AND,
    because ZIM indexes store no word positions.
  - Title matches shown on top, so you can jump straight to an article.
  - Books without an index fall back to title search.
- **Hot-reload.** The library is an immutable snapshot swapped atomically.
  In-flight requests keep reading a removed archive until they finish, and
  unchanged files are never reopened.
- **kiwix-compatible URL surface**:
  - Date-less aliases: `wikipedia_en_all_maxi` → the newest
    `wikipedia_en_all_maxi_YYYY-MM`.
  - Old-style `A/…` links still resolve.
  - Strong ETags with `304` responses, and `Range` requests for audio/video.
- **Light and dark theme**, server-rendered HTML, no JavaScript build, works
  fully offline.

## Install

**Container image** (amd64 and arm64). The image is `FROM scratch`: it holds
the arkw binary and nothing else, and runs as an unprivileged user (uid 65534).

```sh
docker run -d --name arkw -p 8080:8080 -v /path/to/zims:/zims:ro ghcr.io/alneb/arkw
# → http://localhost:8080   (the ZIM files must be readable by uid 65534)
```

**Prebuilt binary**: download `arkw-vX.Y.Z-{x86_64,aarch64}-linux-musl.tar.gz`
from [Releases](https://github.com/alneb/arkw/releases) and check it against
`SHA256SUMS`. It is fully static, so it runs on any Linux distribution.

```sh
./arkw --zim-dir /path/to/zims    # → http://127.0.0.1:8080
```

No ZIMs yet? Get some from the [Kiwix library](https://library.kiwix.org/).

## Build from source

Requirements: Linux, stable Rust, a C/C++ compiler, `make` and the zlib
headers (Debian/Ubuntu: `build-essential zlib1g-dev`; Fedora: `gcc-c++ make
zlib-devel`).

```sh
git clone https://github.com/alneb/arkw && cd arkw

# Once: download, verify (pinned SHA-256) and build a static libxapian into .deps/.
# Takes a few minutes and needs no root.
bash docs/scripts/build-xapian.sh

cargo build --release -p arkw
./target/release/arkw --zim-dir /path/to/zims
```

Or build the image yourself: `docker build -t arkw .`. Its build stage is
also how the release binaries are made.

## Configuration

Flags or environment variables. Nothing is read from config files.

| flag | env | default | |
|---|---|---|---|
| `--zim-dir <DIR>` | `ARKW_ZIM_DIR` | (required) | directory of `.zim` files; scanned non-recursively and watched live |
| `--listen <ADDR>` | `ARKW_LISTEN` | `127.0.0.1:8080` | address to bind; use `0.0.0.0:8080` to serve the network |
| `--rescan-secs <N>` | `ARKW_RESCAN_SECS` | `60` | safety-net full rescan, for filesystems where inotify misses events (NFS, some bind mounts) |

Logging uses `RUST_LOG`, e.g. `RUST_LOG=arkw=debug`.

## Which files are served

Every `*.zim` directly in `--zim-dir`. A book's id is its file stem
(`wikipedia_en_all_maxi_2026-10`). A trailing `_YYYY-MM` or `_YYYY-MM-DD` also
gives it a date-less alias that points at the newest file. Hidden files,
anything not ending exactly in `.zim` (`.zim.part`, split `.zimaa`) and
archives that are still being written are skipped until they are complete.

## HTTP endpoints

| route | |
|---|---|
| `/` | the library |
| `/content/{book}` | redirect to the book's main page |
| `/content/{book}/{path}` | an article or asset, with its stored MIME type |
| `/search?pattern=…[&books.name=…][&start=…][&pageLength=…]` | full-text search, in one book or all of them |
| `/suggest?content={book}&term=…[&count=…]` | title suggestions, kiwix JSON shape |
| `/random?content={book}` | redirect to a random article |
| `/healthz` | `ok books=N` |

Still to come for full kiwix parity: OpenSearch `/search?format=xml`, the OPDS
`/catalog`, and `books.id` / multi-book filters.

## One self-contained binary

Xapian, libstdc++, zlib, liblzma, zstd and the mimalloc allocator are all
compiled in. The release profile uses whole-program ("fat") LTO, a single
codegen unit, no debug info and stripped symbols.

- **Release binaries and the image** are built on Alpine (musl) and are
  **fully static**: no dynamic dependencies at all.
- **A local `cargo build`** on a glibc distro links only glibc dynamically,
  plus libstdc++ unless `libstdc++.a` is installed (Fedora:
  `libstdc++-static`).

`bash docs/scripts/check-binary-deps.sh` verifies either case.

**Releases**: pushing a tag `vX.Y.Z` makes CI build natively on amd64 and
arm64 and smoke-test each binary and image against a real ZIM. It then
publishes the tarballs plus `SHA256SUMS` as a GitHub Release, and the
multi-arch image as `ghcr.io/alneb/arkw:{X.Y.Z, X.Y, latest}`.

## Development

```sh
bash docs/scripts/fetch-test-zims.sh   # public test ZIMs from openzim's zim-testing-suite
bash docs/scripts/gate.sh              # fmt + clippy -D warnings + all tests → GATE: PASS/FAIL
```

| crate | |
|---|---|
| `crates/zim` | ZIM reader library (+ `examples/dump.rs`, `examples/titles.rs`) |
| `crates/xapian-sys` | C++ shim + safe Rust API over libxapian (+ `examples/xq.rs` to query an index) |
| `crates/arkw` | the server: library/hot-reload, routes, full-text search, views |

The design notes are in [`docs/DESIGN.md`](docs/DESIGN.md): how the ZIM format
is read, how the embedded index is opened, and the three stemming styles found
in real ZIMs. [`docs/INDEX.md`](docs/INDEX.md) indexes the rest of the docs
and holds the roadmap.

## License

[AGPL-3.0-or-later](LICENSE). If you run a modified arkw as a network
service, you must offer its source to its users. Every page links to the
source for that reason; point the link at your fork. arkw statically links
[Xapian](https://xapian.org/) (GPL-2.0-or-later), which may be combined with
AGPL-3.0 code under GPLv3 §13. ZIM files carry their
own licenses (Wikipedia content, for example, is CC BY-SA). arkw only serves
them.

Not affiliated with Kiwix or openZIM. Their format work and the
`zim-testing-suite` archives make this project possible.
