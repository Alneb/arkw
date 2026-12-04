# arkw UI — the Phase-3 design language

Status: **draft / design**. The interim Phase-1 UI (`views.rs` + `style.css`)
is deliberately plain; this document is the from-scratch look that replaces it.
Nothing here is built until the homepage direction (below) is chosen.

arkw is not a kiwix clone and should not look like one. It is an offline
reading room: a small, calm, fast front door to a shelf of ZIM archives that
may be anything from a 2 MB wiki dump to a 127 GB Wikipedia. The feeling to aim
for is **a good public-library catalogue terminal**: quiet, legible, instant,
trustworthy — not a web app, not a dashboard.

## Principles

1. **Works with zero JavaScript.** Every page — library, book, search, catalog
   — is complete server-rendered HTML. JS is progressive enhancement only
   (type-ahead suggestions, keyboard focus), never a requirement. This is an
   offline tool; it must survive a browser with scripting off and a flaky
   localhost.
2. **One request, one screen.** No client-side routing, no spinners. A click is
   a navigation. Caching (ETags, immutable content) does the speed work.
3. **Content owns the page.** arkw's chrome (header, footer) is thin and gets
   out of the way; the book's own HTML, once you are inside `/content/…`, is
   never reframed, reflowed or restyled. The one exception is a single,
   style-isolated floating bar (the "in-book bar", below) injected before
   `</body>` — a Library link and a book-scoped search — so a reader is never
   stranded with no way back. It touches nothing else on the page.
4. **Legible before pretty.** Reading-length line measure, generous leading,
   real type scale. Colour is used sparingly and always has a non-colour cue
   (never colour alone for state).
5. **Light and dark are equals**, both designed, not one dimmed. `color-scheme`
   + `prefers-color-scheme`, with a manual toggle later (needs a cookie; defer).
6. **Accessible by default.** Semantic landmarks, focus-visible rings, 4.5:1
   text contrast, 44px touch targets, `aria-label`s on icon-only controls,
   `prefers-reduced-motion` respected.

## Visual system

### Type
- **UI / body:** system UI sans stack (no web fonts — offline, no external
  assets).
- **Brand & headings:** a system **serif** stack (`--serif`: Iowan Old Style /
  Palatino / Georgia / serif) for the wordmark, `h1`/hero and shelf headings —
  a quiet reading-room character against the sans body. Still zero web fonts.
- **Reading measure:** `main` capped near 72rem for the shelf grid, but prose
  (descriptions, article listings) capped near 38rem.
- **Scale (rem):** 0.8 / 0.9 / 1.0 / 1.25 / 1.6 / 2.0. One step between levels;
  no jumps.
- **Mark:** a small 45°-rotated teal square (a "keystone") precedes the
  wordmark — arkw's only logo, drawn in CSS, no image.

### Colour — "warm paper & teal ink"
Paper-warm background, near-black warm ink, a single **archival teal** accent
(not a generic blue — it is what gives arkw its own identity). One semantic red
for errors. Everything else is greys derived from the ink.

| token      | light     | dark      | use                                  |
|------------|-----------|-----------|--------------------------------------|
| `--bg`     | `#faf7f1` | `#141513` | page                                 |
| `--fg`     | `#1c1b19` | `#ebe8e2` | ink                                  |
| `--muted`  | `#6a655c` | `#9a958c` | secondary text, facts                |
| `--card`   | `#fffdf9` | `#1f201d` | raised surfaces (book cards, inputs) |
| `--line`   | `#e7e1d6` | `#2e2f2a` | hairlines, borders                   |
| `--accent` | `#1f6f6b` | `#5cc2bb` | links, focus, selected, the mark     |
| `--mark`   | `#ffe08a` | `#6b5a12` | search-hit highlight                 |
| `--error`  | `#b5402e` | `#e58071` | failures                             |

Accent is used for interaction (links/focus) and the mark, never as a large
fill. Category
accents (per `_category:` — wikipedia, stackexchange, …) are **deferred**: a
single accent reads as one coherent product; per-category colour is a later
opt-in, and must still pass contrast in both schemes.

### Space & shape
- Spacing scale: 0.25 / 0.5 / 0.75 / 1 / 1.5 / 2 / 3 rem.
- Radius: 0.4rem (small: inputs, icons), 0.75rem (cards). Nothing fully round
  except avatars/letter-badges.
- Borders are 1px hairlines in `--line`; elevation is border + background, not
  shadows (shadows read as "app"; we want "page"). One optional soft shadow on
  hover for the book card, reduced-motion-safe.

### Motion
- Transitions ≤ 120ms, only on `border-color` / `background` / `transform` for
  hover and focus. Disabled wholesale under `prefers-reduced-motion`.

## Components

- **Header (every page):** brand wordmark → the search field (grows) → nothing
  else. On the library page the field says "Search all books…"; inside a book
  it scopes to that book (`books.name=` prefilled) and says "Search in <title>".
- **Book card:** 48×48 illustration (or a letter badge from the title),
  title, 2-line description clamp, a facts line (creator · language · date ·
  size). The whole card is one link to the book's main page. This is the atom
  of the shelf and the search "which book" chooser.
- **Search results:** full-text hits as an ordered list — title link, snippet
  with `<mark>` highlights, a meta line (book when multi · words · relevance%);
  a "titles" aside for jump-to-article matches; a prev/next pager. (Already
  built in the interim UI; Phase 3 restyles, keeps the markup.)
- **In-book bar:** inside `/content/…`, a collapsed "arkw" pill (bottom-right,
  `<details>`, no JS) that opens to a Library link, the book title, and a search
  field scoped to that book (`books.name=` prefilled). Injected into served
  HTML before `</body>`, scoped under `#__arkw` with `!important` and
  `all: initial` so neither its styles nor the book's leak across. The served
  HTML's ETag carries a bar version so a bar change re-validates caches.
- **Footer:** version · source link (AGPL-3.0 §13 obligation — keep).
- **Empty / error states:** a single calm line, never a stack trace; errors in
  `--error` with a text label, plus a route home.

## The open decision — what the homepage leads with

Left open in session 002 (the user was unsure). Three concrete directions; the
markup stays semantic in all three so the choice is mostly CSS + the home
handler's ordering.

### A — Shelf-first (what the interim UI does)
The book grid is the hero; search lives in the header.
```
┌────────────────────────────────────────────┐
│ arkw        [ Search all books…          ]  │
├────────────────────────────────────────────┤
│ Library · 12 books                           │
│ ┌──────────┐ ┌──────────┐ ┌──────────┐      │
│ │▣ Wikipe… │ │▣ fmhy    │ │▣ Stack…  │  …   │
│ │  desc…   │ │  desc…   │ │  desc…   │      │
│ └──────────┘ └──────────┘ └──────────┘      │
└────────────────────────────────────────────┘
```
Best when the library is small-to-medium and browsing is the point. Fewest
moving parts; the shelf is immediately useful.

### B — Search-first
A large centred search field is the hero; the shelf is a quieter strip below.
```
┌────────────────────────────────────────────┐
│ arkw                                         │
│                                              │
│            ARKW · offline library            │
│      [  Search 12 books…               ]     │
│                                              │
│   ── your books ───────────────────────      │
│   ▣ Wikipedia   ▣ fmhy   ▣ Stack…   …        │
└────────────────────────────────────────────┘
```
Best when the library is large (dozens of big archives) and people arrive
knowing what they want. Feels like a private search engine.

### C — Reading-room (mixed)
A slim search header, then the shelf grouped/filterable by category and
language (using the `_category:` tag and the OPDS facets we now expose), with
counts.
```
┌────────────────────────────────────────────┐
│ arkw  [ Search… ]           light/dark ◑     │
├────────────────────────────────────────────┤
│ Wikipedia (3)   StackExchange (2)   Other(7) │
│ ┌──────────┐ ┌──────────┐ ┌──────────┐      │
│ │▣ …       │ │▣ …       │ │▣ …       │      │
│ └──────────┘ └──────────┘ └──────────┘      │
└────────────────────────────────────────────┘
```
Best when the library spans many topics; leans on the catalog facets already
built. Most work; risks feeling like a dashboard if overdone.

**Recommendation:** start from **A** (it already works and matches the "simple
front door" feeling), and borrow C's category grouping only once a library is
big enough to need it — a shape-based heuristic (group when > N books or > 1
category), not a hardcoded mode. B is a good option if real libraries turn out
to be search-led rather than browse-led.

## Build order (once chosen)

1. Rewrite `style.css` to the system above (tokens, type scale, spacing) — no
   markup change, so the interim pages improve immediately.
2. Adjust the `home` handler for the chosen layout (A needs almost nothing).
3. Book-scoped header search inside `/content/…` is not possible without
   wrapping article pages — instead surface it on a per-book landing that the
   card links to (decision for a later session).
4. Optional JS: type-ahead against `/suggest`, progressive only.

_Updated in [session-003](memory/sessions/session-003.md) — 2026-12-05._
