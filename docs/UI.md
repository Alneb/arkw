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
   never reframed or reflowed. Two deliberate exceptions (session 004): a
   style-isolated **top bar** (library · book · search in book · random ·
   theme) injected before `</body>`, with the page pushed down by its 44px
   height; and, in dark mode, a **darkening filter** over the book (see
   "Theme" below). Nothing else on the page is touched.
4. **Legible before pretty.** Reading-length line measure, generous leading,
   real type scale. Colour is used sparingly and always has a non-colour cue
   (never colour alone for state).
5. **Light and dark are equals**, both designed, not one dimmed. One token
   table of `light-dark()` pairs; a three-way switch (light · auto · dark) in
   every header, remembered in a cookie (session 004).
6. **Accessible by default.** Semantic landmarks, focus-visible rings, 4.5:1
   text contrast, 44px touch targets, `aria-label`s on icon-only controls,
   `prefers-reduced-motion` respected.

## Visual system

### The look (session 004 redesign)

History: Phase 3 first shipped a "warm paper & teal ink" archival identity
(serif headings, a CSS diamond "keystone" mark — `1d6b4c3`, `178fecb`). The
user rejected all of it (palette, serif, mark, "the whole direction"); it was
reverted to a plain neutral look, which the user then rightly called "not a
redesign". This is the actual redesign, built to what they asked for
originally: *"faster, more pretty … best looking"*, designed from scratch, the
homepage as **"all of them, with search-first leading"**, real UI inside books,
and a light/dark theme that also applies to books.

The direction is **crisp and modern** — product-like rather than archival:
- cool neutral greys, one **indigo → violet** accent (used as a gradient only on
  the hero title, the primary button, the logo tile and the error code),
- system sans everywhere (`Inter` if installed, else the platform UI font),
  heavy weights + tight tracking for headings,
- soft depth: hairline borders, low shadows, cards lift 2px on hover,
- one decorative flourish: a blurred accent glow behind the homepage hero,
- logo = an open-book glyph on the indigo tile (`views::FAVICON_SVG`), used as
  favicon, header mark and in-book mark.

### Type
- System sans stack (`--font`), no web fonts (offline, no external assets).
- Scale (rem): .78 / .875 / 1 / 1.2 / 1.6 / 2.4. Headings 650–800 weight with
  negative letter-spacing; small-caps-style uppercase labels for facets.
- Prose measure 42rem (results, snippets); shelf grid up to 76rem.

### Colour — one `light-dark()` table
Every colour token is a `light-dark(light, dark)` pair in `:root`; the theme
only flips `color-scheme` (`auto` → `light dark`, forced → one side), so the
two schemes can never drift apart. Requires `light-dark()` (Chrome 123,
Firefox 120, Safari 17.5 — all 2024); older browsers are not a target.

| token       | light     | dark      | use                                  |
|-------------|-----------|-----------|--------------------------------------|
| `--bg`      | `#f7f7f9` | `#0c0c10` | page                                 |
| `--surface` | `#ffffff` | `#15151b` | cards, inputs, panels                |
| `--surface-2`| `#f0f0f4`| `#1c1c24` | chips, fact pills, switch track      |
| `--fg`      | `#16161d` | `#ececf1` | ink                                  |
| `--muted`   | `#63636f` | `#9a9aa8` | secondary text                       |
| `--line`    | `#e4e4ea` | `#26262f` | hairlines                            |
| `--line-2`  | `#d3d3dc` | `#34343f` | input / chip borders                 |
| `--accent`  | `#4f46e5` | `#8b87ff` | links, focus, selected chip          |
| `--accent-2`| `#7c3aed` | `#b69cff` | gradient end                         |
| `--mark`    | `#fde68a` | `#5b4a0f` | search-hit highlight                 |
| `--error`   | `#d92d20` | `#ff7a6e` | failures                             |

Books without an illustration get an initial on a gradient tile whose hue is
hashed from the book name (`views::hue`, FNV-1a) — stable, and no two
placeholders look identical.

### Theme (light · auto · dark)
- `theme.rs`: `enum Theme { Auto, Light, Dark }`, cookie `arkw_theme`, a
  middleware that puts `{theme, here}` in a task-local so every view
  (error pages included) renders `data-theme` and the switch's return links.
- The switch is three plain links → `/_arkw/theme?set=…&back=<this page>` →
  `Set-Cookie` + 303 back. `back` must be a local path (not `//`, `/\`, no
  control chars) so it can't be an open redirect. No JavaScript.
- **Books:** dark mode inverts the book page (`filter: invert(.9)
  hue-rotate(180deg)` on `html`) and counter-inverts media (`img`, `video`,
  `canvas`, `iframe`, inline `url(…)` backgrounds) and the arkw bar. Filter on
  the *root* element is the one place it doesn't break `position:fixed`.
  Known artefact: dark translucent overlays on images (e.g. caption bands)
  turn light. `auto` wraps the filter in `prefers-color-scheme:dark`.
- Caching: book HTML ETags carry `BOOK_UI_VERSION` + the theme, responses say
  `Cache-Control: no-cache` + `Vary: Cookie`, so a theme switch shows at once
  (revalidation is a cheap 304).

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

- **Header (every page):** logo + "arkw" → compact search pill (every page but
  home, which has the hero) → theme switch (right). Sticky, translucent with
  backdrop blur.
- **Home** — the user's choice *"all of them, with search-first leading"*:
  1. **hero**: gradient title "Your offline library", a stats line (books ·
     articles · total size), a large pill search with a gradient button;
  2. **filters** (reading-room): category and language chips with counts,
     plain links `/?category=&lang=` (combinable; `category=other` = untagged
     books). Shown only when there is more than one value to choose from;
  3. **shelves**: grouped by category (heading links to that filter), or one
     flat grid when a category is selected.
- **Book card:** 56px illustration (white tile) or hashed-hue initial tile;
  title; 2-line description; fact pills (articles · language · date · size).
  Whole card is one link; lifts on hover.
- **Search results:** query as the heading, "Results a–b of about N · in
  <scope>"; hits with a "from <book>" label (icon + title, multi-book only),
  title, highlighted snippet, words · % match; prev/next pill buttons.
  "Matching titles" sit in a sticky side panel on wide screens (≥60rem),
  stacked below on narrow ones.
- **In-book top bar:** fixed, 44px, translucent: logo/"arkw" (→ library) ·
  the book's icon + title (→ its main page) · "Search <book>…" pill
  (`books.name=` prefilled) · random article · theme switch. Scoped under
  `#__arkw#__arkw` (doubled id beats book id selectors), every element reset
  with `all:unset` (SVG internals excluded), colours via `light-dark()` with
  the bar's own `color-scheme`. On ≤640px the titles collapse to icons.
  `BOOK_UI_VERSION` is in the ETag so a change re-validates caches.
- **Footer:** version · source link (AGPL-3.0 §13 obligation — keep).
- **Error page:** big gradient status code, reason, message, "Back to the
  library" button. Rendered with the reader's theme (task-local context).

## The homepage decision (resolved: all three, search-first leading)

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

_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05 (redesign)._
