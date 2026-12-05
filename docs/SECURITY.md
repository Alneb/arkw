# arkw security — threat model, what is proven, what is tested, what is not

Written in session 004 (2026-12-05). The user asked for "a very thorough
security test … can you use a theorem prover to prove it's foolproof?". The
honest answer, recorded here so nobody overclaims later: **no tool proves a
whole web server "foolproof"**, because "foolproof" isn't a property a prover
can state. What we do instead is layered:
1. state the threats;
2. **prove** the specific properties that matter for code handling untrusted
   input (Kani, for all inputs up to a bound);
3. **fuzz** the binary parser;
4. test the rest;
5. list what remains open.

## 1. Threat model

arkw is **read-only**: it serves ZIM archives and has no accounts, uploads,
database or admin API. Its only state is a theme cookie. So the questions are:
what can a **request** do, and what can a **ZIM file** do?

| attacker | can control | worst outcomes to prevent |
|---|---|---|
| any HTTP client | path, query, headers (Range, Cookie, Referer, Sec-Fetch-*) | crash/panic, header injection, open redirect, XSS in arkw pages, memory exhaustion |
| a crafted link someone clicks | the URL | phishing via arkw's trusted address (open redirect), clickjacking |
| a malicious or damaged ZIM | every byte of the file | reader panic/hang/out-of-bounds read; its scripts acting on arkw |
| a book's own JavaScript | runs in the reader's browser | escaping the viewer, framing tricks, leaking what you read |

**Trust boundary for book content.** A book's HTML and JS are served from
arkw's origin and run as their authors wrote them. That is the same model as
kiwix-serve. Because arkw holds no secrets and offers no state-changing
endpoints (the theme cookie aside), a hostile book can at most read other
books, which any visitor can do anyway. Per-book origins would remove even
that (open item, §6).

## 2. Proven — Kani (bounded model checking)

Kani compiles the harness to a logical formula and checks the property for
**every** input up to the stated size: every byte value, every length. That
is not sampling. Run: `cargo kani -p arkw`. Harnesses live next to the code
(`#[cfg(kani)] mod proofs`).

| harness | property | file |
|---|---|---|
| `range_bounds_are_always_in_bounds` ✅ | for **every** start/end/length (all of `usize`, no bound), `Partial(s,e)` ⇒ `s ≤ e < len`, so the slice can't panic | routes.rs |
| `external_url_is_a_valid_header` ⏳ | any decoded path (≤6 B) + query (≤2 B) → the redirect target starts `https://` and is visible ASCII only: no CR/LF injection, no `Redirect::to` panic | routes.rs |
| `content_url_is_a_valid_header` ⏳ | any book name + entry path → `/content/…`, visible ASCII only | routes.rs |
| `back_is_always_local` ✅ | any `back` → a local path (`/`, never `//` or `/\`, no controls): the theme switch can't be an open redirect | theme.rs |
| `light_theme_is_a_no_op` ✅ | any page: light mode returns it byte-for-byte | views.rs |
| `insertion_preserves_the_page` ⏳ | any page (≤8 B) + snippet (≤3 B): output = `page[..p] ++ snippet ++ page[p..]` with `p` = last `</body>` per an independent spec | views.rs |

✅ = verified. ⏳ = **not proven**: even at the smallest useful bounds
(page ≤ 7 bytes, URL parts ≤ 3 bytes) these exceed a 3 GB / one-core budget,
because the solver must model `Vec`/`String` growth and the percent-encoder.
They are covered by unit tests (e.g. CR/LF and non-ASCII through
`external_url`; insertion before `</body>`), not by proof. With a bigger machine:
raise `MemoryMax` and re-run. Original note: ⏳ = written, needs more than 3 GB of RAM at these bounds
(runs are capped to 3 GB / one core so they don't take the workstation down;
see below). The first "range proof FAILED" was CBMC running **out of memory**,
not a counterexample.

Run them capped:
```
systemd-run --user --scope -p MemoryMax=3G -p MemorySwapMax=0 -p CPUQuota=100% \
  nice -n 19 ionice -c3 env CARGO_BUILD_JOBS=2 cargo kani -p arkw --harness <name>
```

**What "bounded" means.** The bounds are small because model checking is
exponential in input size. The code under proof has no length-dependent
branches beyond loops over the input, so the small-bound proof is strong
evidence. It is not a proof for unbounded inputs; the unit tests and fuzzing
cover long inputs.

## 3. Fuzzed — the ZIM reader

`fuzz/` (cargo-fuzz/libFuzzer, standalone workspace). Target `zim_open` treats
any bytes as a ZIM and drives every request path: header, MIME list, entries,
redirect resolution, blob reads with xz/zstd decompression, metadata, and the
title index.

```
cargo +nightly fuzz run zim_open fuzz/corpus/zim_open -- -max_len=160000 -max_total_time=600
```

- **Found within minutes in the first run:** decompressing a cluster sliced
  `mmap[cl_off+1 .. next_cluster]` unchecked. A truncated or damaged ZIM
  **panicked**. It is now `Error::Malformed`, and the next-cluster index uses
  `checked_add`. The crashing input is kept in
  `crates/zim/tests/fuzz-regressions/` and replayed by
  `tests/fuzz_regressions.rs`. Every future crash file goes there too.

## 4. Fixed by review in this pass

- **Open redirect.** External links in zimit books
  (`/content/<book>/evil.example/login`) used to 303 anywhere. Now they
  redirect only for **same-origin** clicks (`Sec-Fetch-Site: same-origin`,
  which browsers send even under `rel=noreferrer`). A link from anywhere else
  gets an interstitial that shows the destination.
- **Header injection / panic.** The decoded path was put into `Location`
  verbatim. `%0d%0a` made axum's `Redirect::to` panic. It is now re-encoded,
  and that property is proven (§2).
- **Viewer escape.** A book's frame-buster (fmhy.net:
  `window.top.location=…`) ejected the page from the viewer, and the viewer's
  redirect turned it into a reload loop. Fixed by the iframe `sandbox` (no
  scripted top navigation, only `…-by-user-activation`) plus a Referer loop
  guard.

## 5. Headers (one middleware, `routes::security_headers`)

| header | where | why |
|---|---|---|
| `Referrer-Policy: same-origin` | everything | a click from a book to the web doesn't reveal what you were reading; arkw's own Referer checks still work |
| `X-Content-Type-Options: nosniff` | everything | archive bytes are untrusted: no sniffing an asset into something executable |
| `Content-Security-Policy` (`default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'self'; base-uri 'none'; form-action 'self'; object-src 'none'; img-src 'self' data:`) | arkw's own pages | no inline script anywhere (the viewer's scripts are `/_arkw/*.js`), so XSS in arkw's chrome has nothing to run |
| `X-Frame-Options: SAMEORIGIN` | arkw's own pages | clickjacking (older browsers) |
| — no CSP — | `/content/`, `/raw/` | books are arbitrary HTML and must run as written |

Other existing defences:
- Maud escapes every interpolation. Search snippets turn Xapian's
  control-byte markers into `<mark>` only *after* escaping.
- Paths are looked up inside the archive, never on the filesystem.
- Caps: `?start` ≤ 10 000, `pageLength` clamped, `count` clamped, and
  concurrent archive reads limited (`--max-concurrent-reads`).

## 5b. Denial of service (session 004, later)

- **Query caps.** `/search?pattern=` and `/suggest?term=` are limited to 256
  characters and rejected with 400 *before* Xapian sees them. Xapian runs
  without `FLAG_WILDCARD`, so there is no wildcard expansion to blow up.
- **Search concurrency.** At most one search per CPU. Others wait up to 10 s,
  then get `503` with `Retry-After: 5`. Searches can't starve pages and media,
  which are gated by the separate read limit (`--max-concurrent-reads`).
- **Streaming.** Uncompressed entries of 1 MiB or more (ZIMs store media
  uncompressed) are streamed from the mmap in 256 KB chunks on blocking
  threads, with Range support. Memory per request is one chunk instead of the
  whole file. This closes the old "Range reads load the whole entry" item for
  media; compressed entries are bounded by the cluster cap below.
- **Not in arkw:** per-client rate limiting and request timeouts. Behind a
  proxy every client looks the same to arkw, so that is the proxy's job
  (nginx `limit_req` on `/search` and `/suggest`, `proxy_read_timeout`).

## 5c. What a hostile ZIM can do, and the guard

| a malicious ZIM could… | guard |
|---|---|
| crash the reader with bad offsets | fuzzed (two crashes found and fixed); every file-derived offset uses checked arithmetic (`off`, `slice`, `fits`); regression inputs in `crates/zim/tests/fuzz-regressions` |
| decompress a tiny cluster to gigabytes ("bomb") | `MAX_CLUSTER_BYTES` = 512 MiB per cluster |
| fill the cluster cache (64 × 512 MiB = 32 GB) | cache bounded by bytes too (`MAX_CACHE_BYTES` = 256 MiB); a cluster bigger than the budget is served but not cached |
| carry huge metadata (a 100 MB title) copied into every page | capped at load (`library::cap_metadata`): title 256, other fields 4096, 64 tags; illustrations > 512 KB dropped |
| exhaust memory with huge entries | media streamed; concurrent reads capped |
| run scripts on arkw's origin | **open**: same model as kiwix; no secrets or writes to abuse today. Real fix: serve book content from a separate origin |
| ship a corrupted Xapian index (C++ parses it) | **open**: not fuzzed; arkw only opens indexes from ZIMs you put in the folder |

## 5d. Xapian (the C++ boundary)

The fuzz target `xapian_query` sends any query text (with each stemming
style arkw uses) through the query parser and matcher on a real index
(`fixtures/climate.zim`). First run: 2M+ queries, no crash or hang.
**Caveat:** libxapian is not instrumented, so libFuzzer's coverage guidance
only sees the Rust side. This is closer to random and mutation testing of
Xapian than to guided fuzzing. Guided fuzzing would need libxapian rebuilt
with `-fsanitize=fuzzer-no-link,address`: a heavy build, not done yet.

## 5e. Running it safely

See the README's locked-down `docker run`:
- `--read-only`, `--cap-drop=ALL`, `no-new-privileges`;
- memory and pid limits;
- loopback-only port behind a proxy;
- the ZIM folder mounted `:ro`;
- ideally no egress.

Even a hypothetical code-execution bug (the C++ side) then lands in an empty,
read-only, unprivileged box with nothing to read but your ZIMs.

## 6. Not covered / open (be honest)

- **Per-book origins.** A malicious ZIM's script runs on arkw's origin (as in
  kiwix). Harmless today (no secrets, no writes); a real fix is a subdomain
  per book or a sandboxed origin.
- **Compressed entries are still read whole** (bounded by the 512 MiB
  cluster cap). Media is streamed (§5b).
- **The C++ side.** libxapian (via the `xapian-sys` shim) is not fuzzed or
  proven. A malicious ZIM's embedded index reaches it.
- **Not proven:** the HTTP stack (hyper/axum), TLS (arkw runs behind a
  reverse proxy), browsers. Kani covers arkw's own input-handling functions
  only.

_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05._
