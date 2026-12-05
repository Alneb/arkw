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
| `range_is_always_in_bounds` | for any `Range` header (≤10 bytes) and any body length, `Partial(s,e)` ⇒ `s ≤ e < len`, so the slice can't panic | routes.rs |
| `external_url_is_a_valid_header` | any decoded path (≤6 B) + query (≤2 B) → the redirect target starts `https://` and is visible ASCII only: no CR/LF injection, no `Redirect::to` panic | routes.rs |
| `content_url_is_a_valid_header` | any book name + entry path → `/content/…`, visible ASCII only | routes.rs |
| `back_is_always_local` | any `back` → a local path (`/`, never `//` or `/\`, no controls): the theme switch can't be an open redirect | theme.rs |
| `theme_injection_preserves_the_page` | any page (≤9 B), any theme → no panic; the output is the page with one block inserted (or unchanged in light mode) | views.rs |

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

## 6. Not covered / open (be honest)

- **Per-book origins.** A malicious ZIM's script runs on arkw's origin (as in
  kiwix). Harmless today (no secrets, no writes); a real fix is a subdomain
  per book or a sandboxed origin.
- **Decompression bombs.** A crafted ZIM can declare a cluster that
  decompresses to gigabytes. Reads are capped in count, not size. Fix: a
  decompressed-size limit in `zim`.
- **Range reads load the whole entry.** This is a memory cost, not a
  correctness bug (open since session 003).
- **The C++ side.** libxapian (via the `xapian-sys` shim) is not fuzzed or
  proven. A malicious ZIM's embedded index reaches it.
- **Not proven:** the HTTP stack (hyper/axum), TLS (arkw runs behind a
  reverse proxy), browsers. Kani covers arkw's own input-handling functions
  only.

_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05._
