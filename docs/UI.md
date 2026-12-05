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

### The look (session 004, third pass)

History, so nobody repeats it:
1. Phase 3 first shipped a "warm paper & teal ink" archival identity (serif
   headings, CSS diamond "keystone" mark — `1d6b4c3`, `178fecb`). Rejected
   whole ("palette, serif, mark, the whole direction").
2. Reverted to a plain neutral look (`0f9006b`) — "you did not do a redesign".
3. A modern SaaS look (`48c293a`): indigo→violet gradients, gradient text,
   blurred glow, pills, shadows, "Your offline library" hero. Verdict: **"this
   looks too AIy"**. Avoid all of those tells.
4. **Current:** a *tool*, not a landing page — like a library catalogue or
   Wikipedia. Ink on white (true greys in dark), thin rules, 3px radii, one
   ordinary link blue (`#1a55c4` / `#7ea6ff`), visited-purple on results, no
   gradients / shadows / blur / glow, no marketing headline. Books are a dense
   catalogue list (row: icon · title + description · right-aligned facts with
   exact numbers, `3,804`). Filters are plain text links with "(n)" counts.
   The theme switch is words: "Light Auto Dark", current one bold+underlined.
   Wordmark "arkw" in heavy sans; favicon = white "a" on a near-black square.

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

| token      | light     | dark      | use                         |
|------------|-----------|-----------|-----------------------------|
| `--bg`     | `#ffffff` | `#161616` | page                        |
| `--fg`     | `#1b1b1b` | `#e6e6e6` | ink, section rules          |
| `--muted`  | `#6b6b6b` | `#9a9a9a` | secondary text              |
| `--line`   | `#e2e2e2` | `#2c2c2c` | row hairlines               |
| `--line-2` | `#c4c4c4` | `#444444` | input borders               |
| `--hover`  | `#f5f5f5` | `#1f1f1f` | row hover                   |
| `--accent` | `#1a55c4` | `#7ea6ff` | links, focus                |
| `--visited`| `#5b3f9e` | `#b49cf0` | visited result titles       |
| `--mark`   | `#fff1a8` | `#5a4b10` | search-hit highlight        |
| `--error`  | `#b3261e` | `#ff8a80` | failures                    |

Books without an illustration get their initial on a plain grey tile.

### Theme (light · auto · dark)
- `theme.rs`: `enum Theme { Auto, Light, Dark }`, cookie `arkw_theme`, a
  middleware that puts `{theme, here}` in a task-local so every view
  (error pages included) renders `data-theme` and the switch's return links.
- The switch is three plain links → `/_arkw/theme?set=…&back=<this page>` →
  `Set-Cookie` + 303 back. `back` must be a local path (not `//`, `/\`, no
  control chars) so it can't be an open redirect. No JavaScript.
- **Books:** dark mode inverts the book page (`filter: invert(.9)
  hue-rotate(180deg)` on `html`) and counter-inverts media (`img`, `video`,
  `canvas`, `iframe`, inline `url(…)` backgrounds). This style is the ONLY
  thing injected into a book's HTML. Known artefact: dark translucent overlays
  on images (caption bands) turn light. `auto` wraps it in
  `prefers-color-scheme:dark`.
- Caching: book HTML ETags carry `BOOK_UI_VERSION` + the theme, responses say
  `Cache-Control: no-cache` + `Vary: Cookie, Sec-Fetch-Dest`, so a theme switch shows at once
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

- **Header (every page):** "arkw" wordmark → compact search field (every page
  but home, which has its own big one) → "Light Auto Dark" (right). A 1px ink
  rule underneath. Not sticky, no blur.
- **Home** — the user's choice *"all of them, with search-first leading"*:
  1. **search**: a full-width search box with a plain "Search" button, and
     under it one muted line: books · articles (exact) · total size;
  2. **filters** (reading-room): category and language chips with counts,
     plain links `/?category=&lang=` (combinable; `category=other` = untagged
     books). Shown only when there is more than one value to choose from;
  3. **shelves**: grouped by category (heading links to that filter), or one
     flat grid when a category is selected.
- **Book row:** 40px illustration (or initial on a grey tile) · title (link
  blue) + description · facts stacked right-aligned (articles · language ·
  date · size; wrap under the title on phones). Whole row is one link to
  `/viewer/{book}`; hover = light grey row, underlined title.
- **Search results:** query as the heading, "Results a–b of about N · in
  <scope>"; hits with a "from <book>" label (icon + title, multi-book only),
  title, highlighted snippet, words · % match; prev/next pill buttons.
  "Matching titles" sit in a sticky side panel on wide screens (≥60rem),
  stacked below on narrow ones.
- **Book viewer** (`/viewer/{book}[/{path}]`, kiwix-serve's approach): an
  arkw page with the bar — "arkw" (→ library) / book icon + title (→ its main
  page, in the frame) · "Search <book>…" (`books.name=`) · Random (in the
  frame) · theme switch — above a full-height `<iframe>` on `/content/…`.
  Replaced an injected fixed top bar (`48c293a`), which **covered sites with
  their own fixed header** (user: "the bar on the books is drawn on top and the
  page is drawn below" — VitePress/fmhy); padding can't move fixed elements.
  - A browser's top-level load of a `/content/` HTML page (`Sec-Fetch-Dest:
    document`) 303s to the viewer; the frame's load (`iframe`) and clients
    without the header (curl, kiwix tools) get the raw page — kiwix URLs keep
    working. Home cards link to `/viewer/` directly.
  - **Loop guard:** a top-level load whose Referer is a `/content/` page is
    NOT redirected — a page that navigates the whole window (fmhy does) would
    otherwise reload the viewer forever. Such a page shows without the bar.
  - The frame is `sandbox`ed **only to withhold scripted top navigation**:
    fmhy.net ships a frame-buster (`window.self!==window.top&&(window.top.
    location=window.location.href)`) that ejected the page from the viewer
    (the user: "the bar disappears only on fmhy"). Everything else stays
    allowed (same-origin scripts, forms, popups, downloads, modals), and
    `allow-top-navigation-by-user-activation` keeps real `target=_top` clicks
    working. The Referer loop guard remains as a second line of defence.
  - A tiny progressive script mirrors the frame's URL into the address bar as
    `/viewer/…` (reload/bookmark work), takes the page title, and updates the
    theme switch's return link.
- **Footer:** version · source link (AGPL-3.0 §13 obligation — keep).
- **Error page:** status code in mono, reason, message, "Back to the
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

_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05 (plain look + viewer)._
