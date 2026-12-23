# arkw — design notes

## Why

A home server holding hundreds of GB of ZIM archives (Wikipedia, Wiktionary,
Wikisource, Stack Exchange, DevDocs, Gutenberg, …) usually runs upstream
`kiwix-serve`. Goals for a replacement: faster, prettier, and
**self-reloading** (kiwix reads ZIMs only at startup, forcing a restart on
every new download). arkw is standalone: nothing in it assumes a particular
deployment.

## The ZIM format, as arkw reads it

Reference: <https://wiki.openzim.org/wiki/ZIM_file_format>. `crates/zim`.

- **Header** (80 bytes): magic `0x044D495A` (`ZIM\x04`), entry/cluster counts,
  and positions of the URL pointer list, title pointer list, cluster pointer
  list, and MIME list. Main-page index lives here too.
- **MIME list**: null-terminated strings, empty string terminates.
- **URL pointer list**: `entryCount` × u64, each → a directory entry; **sorted
  by (namespace, path)**, so lookups are a binary search reading dirents.
- **Directory entry**: mimetype u16 (`0xFFFF` = redirect), 1-byte namespace,
  revision, then either (cluster u32, blob u32) for content or (target u32) for
  a redirect, then null-terminated path and title.
- **Namespaces** (new-format, v≥6): `C` content, `M` metadata, `W` well-known
  (`W/mainPage`), `X` search/listing (`X/fulltext/xapian`, `X/title/xapian`,
  `X/listing/titleOrdered/v1`).
- **Clusters**: at `clusterPtrPos`, `clusterCount` × u64 offsets. First byte =
  info: low nibble compression (`0/1` none, `4` xz, `5` zstd), bit `0x10` =
  extended (u64 blob offsets). Body is an offset table then the blobs; blob *i*
  spans `[off[i], off[i+1])`. We mmap the file and decompress a cluster once,
  cached (bounded). Uncompressed clusters are sliced straight from the map.

## Embedded full-text search (the de-risked part)

Each searchable ZIM carries a **Xapian single-file glass database** as the blob
of entry `X/fulltext/xapian` (and `X/title/xapian`). Verified on a real ZIM: the
blob starts with `\x0f\r Xapian Glass \x04` and sits in an **uncompressed**
cluster, so it is a contiguous byte range in the file.

`Xapian::Database(int fd, int flags)` reads from the fd's **current offset**, so
arkw will:
1. ask the reader for the blob's absolute `(offset, len)` — `Archive::direct_access`;
2. `dup` the ZIM's fd, `lseek` it to `offset`;
3. hand the fd to a small C++ shim (`crates/xapian-sys`, built with `cc`,
   linked to a static `libxapian`) that opens the `Database` and runs queries.

This is exactly libzim's mechanism (see Xapian single-file DB API; libzim
PR #1119). No multi-GB index is ever extracted to disk. **Proven** against
`fixtures/fmhy.zim`: fulltext index at offset 1850404, len 409600, in place —
and since session 002 **opened by real libxapian through the shim**
(`crates/xapian-sys/tests/fixture.rs`: 36 docs, `language=eng`,
`valuesmap=title:0;wordcount:1;geo.position:2`, queries return hits that
resolve to ZIM entries).

### What a libzim index looks like (observed)

- Document **data = the namespaced entry path** (`C/torrenting`) — strip the
  `C/` before looking it up in the archive.
- Value slots are named by the `valuesmap` metadata (title is slot 0 here).
- Metadata `language` is ISO 639-3 (`eng`).
- **Indexes store stems in different ways**, and a query only matches when it
  is parsed the same way the index was written:
  1. *Bare stems*: `climat` and `chang`, with no plain words and no prefix.
     Modern libzim Wikipedia ZIMs and zimit ZIMs (fmhy) look like this.
     libzim itself always queries with `STEM_ALL`.
  2. *Words plus `Z`-prefixed stems*: Xapian `TermGenerator` `STEM_SOME`.
  3. *Plain words only*: no stemmer for the language.

  Querying style 1 with `STEM_SOME` (arkw's first attempt) finds nothing.
  "warming" in the climate-change ZIM gave 0 hits instead of 615. Session 002
  first misread fmhy as "unstemmed" for the same reason: `torrent` matched
  only because it is its own stem. `Database::stemming(lang)` detects the
  style once per index. Any `Z` term means style 2. Otherwise it samples
  about 4000 lowercase words of at least 5 letters and counts how many the
  stemmer would still change: under 20% means style 1, otherwise style 3. A
  stemmed index is mostly fixed points (~5%); plain English text is full of
  `-ing`/`-ed`/`-s` words (~40%). The result is the typed
  `Stemming::{Off, Prefixed(lang), Unprefixed(lang)}`.
- Queries are parsed with `FLAG_DEFAULT | FLAG_CJK_NGRAM`. `NOT`/`OR`/`-word`
  work. Quoted phrases do not narrow anything: the indexes store no
  positions, so `"warming global"` matches exactly like `"global warming"`
  (verified on climate.zim). `FLAG_CJK_NGRAM` is there because libzim
  indexes CJK text as n-grams. Queries are also accent-folded
  (`café` → `cafe`), because libzim indexes unaccented text.

### The shim (`crates/xapian-sys`)

`shim/shim.cc` is a small C ABI over Xapian (C++ can't be called from Rust
directly). Every entry point catches all exceptions — unwinding C++ into Rust is
UB — and returns them as error strings. Ownership: Xapian takes the fd and
closes it, so Rust passes a `dup` (`File::try_clone`). Snippet highlights use
the control bytes `\x01`/`\x02` instead of `<b>` because Xapian does not
HTML-escape the text: the server escapes the snippet and only then swaps the
markers for `<mark>`. `Database` is `Send` but not `Sync` (Xapian DBs must not
be shared across threads), and an `MSet` mutably borrows its `Database` — both
enforced by the type system.

## Building: one self-contained binary

The user's requirement: everything bundled in the optimized binary. Two build
flavours share one recipe:

- **Shipped builds** (GitHub Release tarballs and the container image) are
  built in the Dockerfile's Alpine stage. Alpine's toolchain is musl, so the
  binary is **fully static**, with no dynamic dependencies at all. It runs on
  any Linux of its architecture and lets the image be `FROM scratch`.
- **Local / CI glibc builds** (`cargo build --release` on Fedora/Ubuntu) have
  **only glibc dynamic** (`libc`, `libm`, `libgcc_s`, the loader).

What gets bundled, in both:

| dependency | how it is bundled |
|---|---|
| Xapian | `docs/scripts/build-xapian.sh` builds xapian-core **1.4.33** from source as `libxapian.a` (`--disable-shared`), tarball pinned by SHA-256 (taken from a tarball whose GPG signature verified against Olly Betts' key `08E2 400F … 3BAD 2B07`). `build.rs` links it `static` from `$XAPIAN_PREFIX` or `.deps/xapian`; there is deliberately **no system-lib fallback**, so a dynamic link can never sneak in. |
| libuuid | configured **out** (`ac_cv_header_uuid_uuid_h=no`): Xapian then uses `/proc/sys/kernel/random/uuid`, and only when *creating* a DB — never for arkw. |
| zlib | `libz-sys` with `static` (compiled from source). |
| liblzma (xz clusters) | `liblzma` with `static`. |
| zstd | the `zstd` crate always builds libzstd statically. |
| libstdc++ | static when `libstdc++.a` is available (`ARKW_STATIC_STDCXX=auto`, default; `=1` makes it mandatory — CI release; `=0` forces dynamic). Fedora needs the `libstdc++-static` package; Ubuntu ships it with g++. |

| allocator | `mimalloc` (`#[global_allocator]`, compiled from source). musl's own malloc serialises a multi-threaded server, and mimalloc also beats glibc's. |

Verify with `bash docs/scripts/check-binary-deps.sh`. It passes a fully static
binary outright; for a dynamic one it allows only glibc (`STRICT_STDCXX=1` also
forbids `libstdc++.so`).

**Release profile** (`Cargo.toml`): `opt-level=3`, `lto="fat"` (whole-program
LTO across all Rust crates), `codegen-units=1`, `debug=false`,
`strip="symbols"`, `incremental=false`. Fat LTO made the glibc build about
1.5 min and 5.7 MB stripped (session 002). The C++ side (libxapian, shim) is
`-O2` from its own build and is not part of Rust's LTO.

### Container image (`Dockerfile`)

`builder` (rust:1-alpine: build-xapian.sh in its own cached layer, then
`cargo build --release --locked`, then the deps check) → `artifact` (scratch +
`/arkw`, for `--output type=local`) → `runtime` (scratch + `/arkw`,
`USER 65534:65534`, `ARKW_ZIM_DIR=/zims`, `ARKW_LISTEN=0.0.0.0:8080`, `EXPOSE
8080`). Nothing else is needed at runtime: no shell, no CA certificates (arkw
makes no outgoing connections), no `/etc/passwd` (numeric uid). The mounted
ZIM dir must be readable by uid 65534. There is no `HEALTHCHECK`, since
scratch has no curl; orchestrators should probe `GET /healthz`.

Gotcha: `ccache` (on PATH on Fedora) fails in read-only sandboxes/caches;
`.cargo/config.toml` sets `CCACHE_DISABLE=1` and build-xapian.sh does too.

## CI (`.github/workflows/ci.yml`)

- **gate**: build/cached static libxapian → fetch the public test ZIMs
  (`docs/scripts/fetch-test-zims.sh`, cached) → `docs/scripts/gate.sh` (fmt,
  clippy `-D warnings`, tests). Tests on local-only ZIMs (`fixtures/fmhy.zim`)
  self-skip.
- **release** (after gate): `cargo build --release --locked` with
  `ARKW_STATIC_STDCXX=1`, `check-binary-deps.sh` in strict mode, a smoke run
  (the release binary serves `climate.zim`; `/healthz` must say `books=1` and a
  `glaciers` search must return highlighted hits), upload the binary as an
  artifact.
- libxapian is cached by `hashFiles('docs/scripts/build-xapian.sh')`: bumping
  the version (which edits the script) rebuilds it.

## Releases (`.github/workflows/release.yml`)

Triggered by a tag `vX.Y.Z`, which must equal `Cargo.toml`'s version.
`workflow_dispatch` runs a dry run that publishes nothing. Per architecture,
natively on `ubuntu-24.04` (amd64) and `ubuntu-24.04-arm` (arm64), with no
QEMU:

1. `docker buildx build --target artifact` extracts the static binary
   (buildx layer cache in GHA, scoped per arch);
2. assert it is statically linked, then smoke it (serve `climate.zim`, a
   `glaciers` search must return `<mark>` hits);
3. package `arkw-vX.Y.Z-<arch>-linux-musl.tar.gz` (binary + LICENSE + README)
   and its sha256;
4. build the `runtime` image from the same cache and smoke it as uid 65534
   (`/healthz` must say `books=1`);
5. push `ghcr.io/<owner>/arkw:X.Y.Z-<arch>`.

Then `publish` merges the arch images into a multi-arch
`:X.Y.Z`/`:X.Y`/`:latest` (`buildx imagetools create`) and creates the GitHub
Release with the tarballs and a combined `SHA256SUMS`.

## Licensing

arkw is **AGPL-3.0-or-later** (the user's choice, session 002). The statically
linked `libxapian` is **GPL-2.0-or-later**, so it can be used under GPLv3,
whose §13 explicitly permits combining it with AGPLv3 code. AGPL §13 requires
offering the source to network users of a modified version, so every page's
footer links to `CARGO_PKG_REPOSITORY`; a fork must update `repository` in
`Cargo.toml`. Because Xapian is copyleft anyway, revisiting it is the only path
to a permissive license.

## Test ZIMs

ZIMs are never committed (`fixtures/*.zim` is gitignored).
`bash docs/scripts/fetch-test-zims.sh` downloads the public ones from openzim's
[zim-testing-suite](https://github.com/openzim/zim-testing-suite) (tag 0.10.0,
SHA-256 pinned):

| fixture | what it exercises |
|---|---|
| `climate.zim` (`wikipedia_en_climate_change_mini_2024-06`, 9 MB) | modern `C/` layout, ~20k entries, English full-text index with bare stems, title list, front articles |
| `wikibooks_be_old.zim` (`wikibooks_be_all_nopic_2017-02`, withns) | old `A/` namespace layout (header minor version 0), no index → title fallback |

Any other ZIM can be dropped in as `fixtures/fmhy.zim` for the original
local-only tests, e.g. a zimit capture of a small site.

## Deploy

ZIM directory, listen address and rescan interval come from flags/env and are
never hardcoded. Because arkw hot-reloads the ZIM directory itself, external
"restart kiwix when a file appears" watchers become unnecessary. A container
image (Phase 4) will build libxapian with the same `build-xapian.sh`.

## The HTTP server (`crates/arkw`)

Modules:
- `library.rs`: snapshot + scan, metadata caps.
- `watch.rs`: hot-reload.
- `routes.rs`: handlers, security headers, DoS limits, streaming; it also
  holds the authoritative URL table in its module doc.
- `views.rs` + `style.css`: Maud UI; see UI.md.
- `theme.rs`: light/auto/dark cookie + per-request context.
- `catalog.rs` + `xml.rs`: OPDS.
- `opensearch.rs`.
- `select.rs`: kiwix's book selection.
- `fts.rs`: Xapian.
- `main.rs`: flags, boot.

### Flags / env

| flag            | env                | default          | meaning                              |
|-----------------|--------------------|------------------|--------------------------------------|
| `--zim-dir`     | `ARKW_ZIM_DIR`     | (required)       | directory of `.zim` files            |
| `--listen`      | `ARKW_LISTEN`      | `127.0.0.1:8080` | bind address                         |
| `--rescan-secs` | `ARKW_RESCAN_SECS` | `60`             | safety-net full rescan interval      |
| `--max-concurrent-reads` | `ARKW_MAX_CONCURRENT_READS` | `128` | archive reads at once (memory bound) |

Logging via `RUST_LOG` (default `info`). Run locally:
`cargo run -p arkw -- --zim-dir fixtures --listen 127.0.0.1:8080`.

### URL surface (kiwix-compatible)

| route | behaviour |
|---|---|
| `/` (`?category=&lang=&view=`) | library: search box, category/language filters, books grouped by category |
| `/viewer/{book}[/{*path}]`, `/viewer#book/path` | arkw's bar above the book in a sandboxed frame (UI.md "Book viewer"); a browser's top-level load of a `/content/` HTML page 303s here |
| `/raw/{book}/content/{*path}`, `/raw/{book}/meta/{name}` | stored bytes, no viewer/theme (kiwix parity); one metadata value |
| `/catch/external?source=`, `/nojs` | kiwix parity: "not in the archive — open ↗"; → `/` |
| `/catalog/v2/…`, `/catalog/root.xml`, `/search?format=xml` | OPDS catalog and OpenSearch RSS (`catalog.rs`, `opensearch.rs`) |
| `/_arkw/theme?set=&back=` | remember light/auto/dark (cookie), back to a local page only |
| `/content/{book}`, `/content/{book}/` | 303 → main page (header `mainPage`, else `W/mainPage`) |
| `/content/{book}/{*path}` | the entry, stored MIME (+`charset=utf-8` for `text/*`); ZIM redirects become HTTP 303 so relative links resolve against the real path |
| `/random?content={book}` | 303 → random front article (`X/listing/titleOrdered/v1`, cached per book on first use; falls back to sampling `C` HTML entries) |
| `/suggest?content={book}&term=&count=` | kiwix JSON shape: `[{value,label,kind:"path",path}…, {kind:"pattern",…}]` |
| `/search?pattern=&books.name=&start=&pageLength=` (`content=` accepted) | full-text (Xapian) with highlighted snippets + title matches; see "Full-text `/search`" below. `pageLength` default 25, max 140 (kiwix's cap); `start` 0-based |
| `/healthz` | `ok books=N` (deploy gate) |
| `/_arkw/style.css`, `/_arkw/{viewer,forward,suggest,home}.js`, `/_arkw/favicon.svg`, `/_arkw/illustration/{book}` | arkw's own assets, namespaced to never collide with ZIM paths |

`{book}` = file stem (`wikipedia_en_all_maxi_2026-10`) **or** its date-less
alias (`wikipedia_en_all_maxi` → newest dated file), mirroring kiwix-serve's
default date aliases so undated links survive monthly updates.

Path lookup tries `C/<path>` first; for old-format archives / old kiwix URLs it
falls back to `<path>` = `<ns>/<rest>` (`A/Foo` → `C/Foo`, then `A/Foo`), then
`A/<path>`.

Caching: strong `ETag` = `"<archive-uuid-hex>-<url-index>"` (a ZIM's content
never changes for a UUID); `If-None-Match` → 304; `Cache-Control: public,
max-age=3600` (the URL may map to a newer archive after an update, so
revalidate hourly — cheap because of the ETag). `If-None-Match` accepts lists,
`*` and weak tags; a `Range` whose `If-Range` names another version gets the
full body. Single-range `Range` requests →
206 (for video/audio in ZIMs); multi-range gets the full body (RFC-allowed).
Book HTML is different: it carries the reader's theme, so its ETag adds the UI
version and theme, and it is `no-cache` + `Vary: Cookie, Sec-Fetch-Dest`.
Uncompressed entries of 1 MiB or more (media) are **streamed** from the mmap in
256 KB chunks instead of copied whole (SECURITY.md §5b).

Title search (`titles_with_prefix`) is a lower-bound binary search over the
header's title pointer list (sorted by `(namespace, title bytes)`), so it is
O(log n) dirent reads — fine on a 6M-entry Wikipedia. The index is
case-sensitive, so `title_matches` tries the term as typed, Capitalized,
lowercase and UPPERCASE and merges.

### Full-text `/search` (`crates/arkw/src/fts.rs`)

- **Lazy open.** `Book::fts()` opens `X/fulltext/xapian` in place (fd + offset)
  on the first search of that book and keeps it in a `OnceLock` for the
  book's lifetime (a rescan that keeps the `Arc<Book>` keeps the index open).
  No index → `None` silently (normal for small ZIMs); a compressed or broken
  index → one `warn!` and title search for that book.
- **One query at a time per book.** `xapian_sys::Database` is `Send` not
  `Sync`, so `Fts` holds it in a `Mutex`. Different books search in parallel.
- **Stemming matches the index style** (`Database::stemming`, see "What a
  libzim index looks like"). The language comes from the index's `language` metadata (libzim writes ISO
  639-3) and is mapped to a Xapian 1.4 stemmer name by `stemmer_for`. The
  mapping accepts 639-1/-2B/-3 codes, region/list suffixes (`pt_BR`,
  `fra,eng`) and the plain English name. A language without a stemmer means
  no stemming, which is still correct.
- **Titles / word counts** come from value slots named by the index's
  `valuesmap` (`title:0;wordcount:1`), falling back to the ZIM entry's title.
  Hit data `C/<path>` (or old-style `A/<path>`) has its namespace stripped.
- **Snippets.** The article HTML is reduced to text by `html_to_text` (drops
  tags; skips `head`/`script`/`style`/`noscript`/`template` bodies and
  comments; decodes common entities; collapses whitespace). It is capped at
  256 KiB and handed to Xapian's `MSet::snippet` (~300 bytes). Matches come
  back wrapped in control bytes `\x01…\x02`. The view HTML-escapes the
  snippet first, then swaps those bytes for `<mark>…</mark>`, so article text
  can never inject markup. `tidy_snippet` removes zero-width characters and
  variation selectors, which Xapian keeps and which would show as gaps.
- **Multi-book merge.** For several indexed books, phase 1 asks each for its
  top `start+pageLength` hits without snippets (no article reads) and merges
  them with a stable sort on relevance percent. Phase 2 re-queries each book
  for just the contiguous rank range that landed on the page, with snippets.
  The range is contiguous because the merge keeps each book's own order. The
  total shown is the sum of the per-book estimates. kiwix refuses to mix
  languages in one search; arkw merges anyway, so percent is only roughly
  comparable across books. Acceptable for a personal library; revisit if it
  ranks badly.
- **Title matches too** (first page): up to 5 per indexed book, shown above
  the full-text hits as a quick jump to a known article, and up to 25 for a
  book without an index. This matters because the index need not contain
  title words: fmhy's main page "Welcome to freemediaheckyeah" has no
  full-text hit for `Welcome`.
- **Bad query syntax** (e.g. an unbalanced `"`) is shown inline as a per-book
  error; it is never a 500.
- kiwix's `format=xml` (OpenSearch RSS), `books.id` and multiple
  `books.name` filters are supported (session 002/003).
- Limits: the pattern is capped at 256 characters, and at most one search
  per CPU runs at a time (wait ≤ 10 s, else 503). See SECURITY.md §5b.

Blocking archive work (page faults on a cold 127 GB mmap, zstd/xz cluster
decompression) runs on `spawn_blocking`.

### Hot-reload (replaces `kiwix-watch`)

- The library is an immutable `Library` snapshot behind `ArcSwap`. Requests
  `load()` it lock-free; a rescan builds a new one and `store()`s it. A request
  holding an `Arc<Book>` of a just-removed archive finishes normally.
- Triggers: inotify on the directory (debounced 2 s — a download emits a storm of
  events) **and** a periodic rescan (`--rescan-secs`) for filesystems where
  inotify is blind (network/bind mounts) or an event was missed.
- Opening and reading files are not changes: a rescan opens the directory, and
  counting that made arkw rescan every 2 s forever (up to 1.1.0). During a long
  download the debounce gives up waiting after 30 s, so other changes show.
- Rescans reuse an unchanged `Book` (same path + size + mtime) instead of
  re-mmaping it, so they are cheap.
- What is ignored: hidden files (the fetcher downloads to
  `.<name>.zim.part`), anything not ending exactly in `.zim` (`.part`, split
  `.zimaa`), and **incomplete archives**: a finished ZIM ends with its 16-byte
  MD5 at `checksumPos`, so `checksumPos + 16 == file length`
  (`Archive::looks_complete`). A file still being copied in place fails that
  and is retried on the next scan. The MD5 itself is not verified (it would read
  the whole file).
- One broken archive is logged and skipped; it never takes the library down.

**Failure mode to remember:** a ZIM *truncated or rewritten in place* while
mmapped can SIGBUS the process on access. Writers must write elsewhere and
`rename` into place (the fetcher does: `.part` → final). Replacing via rename is
safe — the old mmap keeps the old inode alive until its last request ends.

_Updated in [session-002](memory/sessions/session-002-2026-12-04.md) — 2026-12-04._

_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05 (1.0 cleanup)._
