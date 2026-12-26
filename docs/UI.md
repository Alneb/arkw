# arkw UI — the design language

Status: **implemented** (session 004). `views.rs` + `style.css` build what
this document describes. The look's history (four passes, two of them
rejected) is in "The look" below, so nobody repeats it.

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
   "Theme" below). Nothing else on the page is touched. (The bar has since
   moved out of the book into the viewer page; see "Book viewer".) Phones get
   no further exception; "Phones" below says why.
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
| `--bg`     | `#ffffff` | `#121212` | page                        |
| `--fg`     | `#1b1b1b` | `#e6e6e6` | ink                         |
| `--muted`  | `#6b6b6b` | `#9a9a9a` | secondary text              |
| `--line`   | `#e2e2e2` | `#2c2c2c` | rows, header, footer        |
| `--line-2` | `#c4c4c4` | `#484848` | input borders, section rules |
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
- **Books:** dark mode inverts the book page (`filter: invert(.93)
  hue-rotate(180deg)` on `html`: white becomes `--bg`) and counter-inverts media (`img`, `video`,
  `canvas`, `iframe`, inline `url(…)` backgrounds). A page that
  is dark by itself is left alone: `/_arkw/book.js` looks at its real background
  and marks it. That style and script are the ONLY things injected into a book's
  HTML. The frame inherits `color-scheme`, so a book with both modes follows
  arkw's switch, not only the system. Known artefact: dark translucent overlays
  on images (caption bands) turn light. `auto` wraps it in
  `prefers-color-scheme:dark`.
- Caching: book HTML ETags carry `BOOK_UI_VERSION` + the theme, responses say
  `Cache-Control: no-cache` + `Vary: Cookie, Sec-Fetch-Dest`, so a theme switch shows at once
  (revalidation is a cheap 304).

### Space & shape
- Spacing scale: 0.25 / 0.5 / 0.75 / 1 / 1.5 / 2 / 3 rem.
- Radius: 0.4rem (small: inputs, icons), 0.75rem (cards). Nothing fully round
  except avatars/letter-badges.
- Lines are 1px, and either go from edge to edge (header, footer) or are exactly
  as wide as the text. Borders are hairlines in `--line`; elevation is border + background, not
  shadows (shadows read as "app"; we want "page"). One optional soft shadow on
  hover for the book card, reduced-motion-safe.

### Motion
- Transitions ≤ 120ms, only on `border-color` / `background` / `transform` for
  hover and focus. Disabled wholesale under `prefers-reduced-motion`.

## Components

- **Header (every page):** "arkw" wordmark → compact search field (every page
  but home, which has its own big one; on results it holds the query and the
  book selection) → "Light Auto Dark" (right). A hairline
  underneath, from edge to edge. Not sticky, no blur.
- **Home** — the user's choice *"all of them, with search-first leading"*:
  1. **search**: a full-width search box with a plain "Search" button, and
     under it one muted line: books · articles (exact) · total size;
  2. **filters** (reading-room): category and language chips with counts,
     plain links `/?category=&lang=` (combinable; `category=other` = untagged
     books *and* books tagged `_category:other`, merged into one bucket so the
     shelf never splits into two identical "Other" headings). The category /
     language rows show only when there is more than one value; a **View**
     row (List · Gallery, `/?view=gallery`) is always present;
  3. **shelves**: grouped by category (heading links to that filter), or one
     flat grid when a category is selected. Shelf / chip order is the wiki
     family first (Wikipedia leading: wikipedia, wikisource, wikibooks,
     wikiquote, wikivoyage, wikinews, wikispecies, wiktionary), then the rest
     alphabetically, then "Other" last — see `CatKey::rank`.
  - **View:** *List* (the default) is the catalogue rows below; *Gallery*
    (`view=gallery`) lays the same cards out as tiles in a responsive grid
    (larger icon, centred title, clamped description). The choice rides along
    with the category/language filters in every link.
- **Book row:** 40px illustration (or initial on a grey tile) · title (link
  blue) + description · facts right-aligned in two lines (articles, language /
  date, size; wrap under the title on phones). Whole row is one link to
  `/viewer/{book}`; hover = light grey row, underlined title.
- **Search results:** query as the heading, "N results" or "Results a–b of N ·
  in <scope>" ("about" only where N is an estimate); one list with the best match
  first; hits with a "from <book>" label (icon + title, multi-book only), title,
  highlighted snippet, words; prev/next bordered buttons. Above the list, when
  they apply: the spelling used instead, books whose own title matches, books
  that gave no answer. "Results by book" (counts, each a link to the same search
  in that book) is at the side on wide screens (≥56rem), below on narrow ones
  with a link to it at the top. No "% match": it compared nothing a reader
  could use.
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
  library" button. In the viewer's frame (`Sec-Fetch-Dest: iframe`) it has no
  header or footer, and the button leaves the frame. Rendered with the reader's theme (task-local context).

## Phones

Two blocks at the end of `style.css`, on purpose separate:
- **Fingers** (`pointer: coarse`, or narrow): 44px targets and 16px inputs. This
  also covers landscape phones and tablets, which are wide enough for the
  desktop layout.
- **Small screens** (≤ 40rem): the layout changes.

Desktop rules are not touched by either.

- **Book bar:** one 44px line, because each line of chrome is taken from the book
  for good. `arkw / icon Title… · search icon · Menu`.
  - *Search* is the icon until it has focus; then the field covers the bar. The
    real `<input>` lies transparent over the icon, so a tap focuses it and
    `:focus-within` does the rest: no script.
  - *Menu* is an HTML `popover` with Random and the theme switch. On wide screens
    the same element is laid out inline while closed (author CSS overrides the
    browser's `display: none`), so there is one copy of the markup.
    `<details>` can't do that: its content can't be shown while closed in all
    supported browsers.
- **Filters:** the label shares the line with its values. A row with more than 10
  values becomes one line that scrolls by itself, with the current choice first;
  otherwise the languages of a large library push the books off the screen.
- **Results:** title matches stay below the full-text results, with a jump link at
  the top.
- **Suggestions:** the list's height follows `visualViewport` (in `suggest.js`),
  because the on-screen keyboard is invisible to CSS.
- **Focus:** no `autofocus`; `home.js` focuses the search only with a mouse.
- **Safe areas:** no `viewport-fit=cover`, so the browser keeps the page clear of
  the notch. Adding it would mean handling `env(safe-area-inset-*)` everywhere.
- **`theme-color`** equals `--bg` (tested), one value when the theme is forced.

**Wide tables in books are left alone.** Measured at 360px on 96 random pages of
the fixtures: Wikipedia and fmhy pages fit; a few old Wikibooks pages have a table
or code up to 800px wide. There the book's page scrolls sideways inside its frame,
as it does in any browser, while its text still wraps to the screen and arkw's bar
stays put. The usual fix (`table{display:block;overflow-x:auto}`) breaks tables
used for layout, which old books are full of, so it isn't worth a third exception.

## The homepage decision (resolved)

Three directions were mocked up in session 003: shelf-first, search-first,
and a "reading room" (categories and language filters). The user's answer was
*"I want them all, with 2 [search-first] the first one."* So the home page is
the search box, then the category/language filters, then the shelves grouped
by category ("Components" above). The per-book landing page that was once
planned is covered by the viewer: the book's own main page, under arkw's bar.


_Updated in [session-004](memory/sessions/session-004-2026-12-05.md) — 2026-12-05 (gallery view, merged Other bucket, Wikipedia-first shelf order)._

_Updated in [session-005](memory/sessions/session-005-2026-12-23.md) — 2026-12-23 (phones, search results)._
