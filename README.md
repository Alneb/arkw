# arkw

[![CI](https://github.com/alneb/arkw/actions/workflows/ci.yml/badge.svg)](https://github.com/alneb/arkw/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/alneb/arkw)](https://github.com/alneb/arkw/releases)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)

A fast, self-reloading server for offline [ZIM](https://wiki.openzim.org/wiki/ZIM_file_format)
libraries such as Wikipedia, Wiktionary, Stack Exchange, Gutenberg and DevDocs.
It is a from-scratch Rust replacement for `kiwix-serve`.

Point it at a directory of `.zim` files and you get one site to browse and
search them all. Add or replace a file and it shows up within seconds, with no
restart.

## Quick start

**Docker** (amd64 / arm64):

```sh
docker run -d -p 8080:8080 -v /path/to/zims:/zims:ro ghcr.io/alneb/arkw
```

For a server, run it locked down. arkw needs nothing beyond reading the ZIMs
and its port, so take everything else away:

```sh
docker run -d --name arkw -p 127.0.0.1:8080:8080 \
  --read-only --cap-drop=ALL --security-opt=no-new-privileges \
  --memory=1g --pids-limit=256 \
  -v /path/to/zims:/zims:ro ghcr.io/alneb/arkw
```

| flag | why |
|---|---|
| `--read-only` | arkw writes nothing, so the container's own filesystem can be immutable |
| `--cap-drop=ALL` | arkw needs no Linux capabilities (it binds port 8080, not 80) |
| `--security-opt=no-new-privileges` | nothing inside can gain privileges (setuid etc.) |
| `--memory`, `--pids-limit` | a runaway request or hostile ZIM can't take the host down with it |
| `-p 127.0.0.1:…` | put a reverse proxy (TLS, rate limits) in front instead of exposing arkw directly |
| `:ro` on the ZIM mount | arkw only ever reads archives |

arkw also never needs to make outgoing connections. If your setup can block
egress for the container (a firewall rule, or podman's
`--network=…` with no route out), do. See [docs/SECURITY.md](docs/SECURITY.md).

**Binary**: download the tarball for your architecture from
[Releases](https://github.com/alneb/arkw/releases). It is a single static
executable that runs on any Linux.

```sh
./arkw --zim-dir /path/to/zims
```

Then open <http://localhost:8080>. Need ZIM files? Get them from the
[Kiwix library](https://library.kiwix.org/).

## Features

- **Hot-reload.** New, updated and deleted ZIMs are picked up live. Files
  still downloading (`.part`, incomplete archives) are ignored until they are
  complete.
- **Full-text search** across all books at once, with ranked results,
  highlighted snippets, and matching that ignores accents and word endings.
  It uses the Xapian index already embedded in each ZIM, opened in place:
  nothing is re-indexed or extracted.
- **kiwix-compatible URLs** (`/content/<book>/<path>`, `/search`, `/suggest`,
  `/random`), so existing links and bookmarks keep working. Date-less aliases
  (`wikipedia_en_all_maxi` → the newest `…_YYYY-MM` file) are supported too.
- **Tiny footprint.** One ~6 MB static binary. The container image holds only
  that binary (`FROM scratch`) and runs as a non-root user.
- **Fast**: memory-mapped archives, lazy decompression, ETag/304 caching and
  range requests for media.
- **A reader around every book.** Books open in a viewer with a slim bar
  (library · book · search in this book · random article · theme) above the
  page, so arkw never covers a site's own layout. Single-page sites (zimit
  captures such as VitePress) keep the address bar in sync, so reload and
  bookmarks work.
- **Light / dark / auto theme**, remembered in a cookie (no JavaScript
  needed), and applied *inside books* too: dark mode darkens any book while
  keeping photos natural.
- **Library filters**: browse by category and language; exact article counts.
- **zimit/warc2zim archives done right**: links to sites that weren't
  captured open the live site (from a click inside arkw) or an "open ↗" page
  — never a dead end, never an open redirect.
- **kiwix parity**: OPDS `/catalog/v2`, OpenSearch (`format=xml`), `/raw/…`,
  `/viewer#…`, `/catch/external`, `/nojs`.
- **Security-reviewed**: strict CSP on arkw's pages, no Referer leaks to other
  sites, a fuzzed ZIM parser, and machine-checked (Kani) proofs for the code
  that handles untrusted input. See [docs/SECURITY.md](docs/SECURITY.md).

## Configuration

Every option is a flag or an environment variable:

| flag | env | default | |
|---|---|---|---|
| `--zim-dir` | `ARKW_ZIM_DIR` | required (`/zims` in Docker) | directory containing the `.zim` files |
| `--listen` | `ARKW_LISTEN` | `127.0.0.1:8080` (`0.0.0.0:8080` in Docker) | address to listen on |
| `--index-dir` | `ARKW_INDEX_DIR` | none | folder on an SSD for copies of the search indexes (about a sixth of the library). For libraries on hard disks, where a search is slow otherwise |
| `--rescan-secs` | `ARKW_RESCAN_SECS` | `60` | full rescan interval, a fallback for filesystems where change notifications are unreliable (NFS) |

Logging is controlled by `RUST_LOG` (e.g. `RUST_LOG=debug`). In Docker, the
ZIM files must be readable by uid 65534.

## HTTP API

| route | |
|---|---|
| `/content/{book}/{path}` | an article or asset; `/content/{book}` redirects to the main page |
| `/search?pattern=…&books.name=…&start=…&pageLength=…` | full-text search (book filter and paging optional) |
| `/suggest?content={book}&term=…` | title suggestions (kiwix JSON format) |
| `/random?content={book}` | redirect to a random article |
| `/healthz` | `ok books=N`, for health checks |

## Building from source

You need Rust, a C/C++ toolchain, `make` and the zlib headers.

```sh
bash docs/scripts/build-xapian.sh       # once: builds a static libxapian into .deps/
cargo build --release -p arkw
```

Or build the image yourself with `docker build -t arkw .`.

For development, `bash docs/scripts/fetch-test-zims.sh` downloads the test
archives and `bash docs/scripts/gate.sh` runs formatting, lints and tests.
Design notes are in [docs/DESIGN.md](docs/DESIGN.md).

## License

[AGPL-3.0-or-later](LICENSE). If you run a modified version as a service,
make its source available to its users (every page links to the source).
ZIM content keeps its own license.

arkw is not affiliated with Kiwix or openZIM.
