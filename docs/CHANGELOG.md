# Changelog

## 1.4.1 — 2026-12-26

- Searches keep much less in memory: articles read for excerpts are not cached,
  and the additional index handles of 1.4.0 are opened only when needed.

## 1.4.0 — 2026-12-26

- Faster searches in libraries on hard disks, without needing an SSD. A word not
  searched before, in 50 books on one disk: a full Wikipedia 1.6–4 s instead of
  4–6 s; all books 3–7 s with nearly all answering, instead of 7.5 s with about
  ten giving up; suggestions 0.6 s instead of 1.6–5 s.
  - Fewer candidates are looked up in each book, and for more than 10 books only
    the full-text index and the list of titles are searched.
  - Reads are made several at a time, so that the disk can choose the shortest way.
  - Every 4096th name of the entry list is kept in memory; the stretch between two
    is read in one go. Before, each miss fetched up to 2 MB around it.
  - Indexes are opened at the start, not by the first search.
- Searching many books puts the page named first more often: slow books, which
  are the large ones, no longer drop out.
- `--index-dir`, new in 1.3.0, is gone again. Its folder can be deleted.
- The list of books looks as it did in 1.2.0. Only the corrections of 1.3.0 stay:
  books with a dark mode of their own are left alone, and the lines.

## 1.3.2 — 2026-12-26

- Excerpts take almost no time besides reading the articles: Xapian looked up
  every word of each article in the index, to prefer sentences with rare words.
  The articles are read eight at a time.
- With `--index-dir`, indexes are opened at the start, not by the first search.

## 1.3.1 — 2026-12-26

- When the disk is slow, titles and the excerpts that are ready are shown. They
  used to be lost if the last one was late.

## 1.3.0 — 2026-12-26

**Fast search in libraries on hard disks**
- New option `--index-dir` (`ARKW_INDEX_DIR`): arkw keeps copies of the search
  indexes in that folder, meant for an SSD, while the books stay where they are.
  Copies are made in the background, used as soon as they are ready, and deleted
  with their book. 20 GB always stay free.
- "Search all books" asks one edition of each book, the largest: the same
  Wikipedia with and without pictures gave every page twice, in twice the time.
- Excerpts are read from the disk in one sweep, and never hold up the results
  for more than 1.5 s.
- When books don't answer in time, arkw says so at once. It used to ask the same
  books again with another spelling, which doubled the wait.

**Look**
- **Books with a dark mode of their own stay dark.** arkw inverted them back to
  light grey: Wikipedia, whenever the system was dark. A book arkw darkens
  itself now has exactly the same background as arkw.
- Lines: the one under the header goes from edge to edge instead of ending a bit
  outside the text; all are thin and grey; gallery tiles no longer touch the line
  above them; the search box has one border when focused, not two.
- Book rows are half as high (facts in two lines), and an edition without
  pictures says so.

## 1.2.0 — 2026-12-23

**Search** (docs/SEARCH.md has the queries and the before/after)
- **The page you name comes first.** `climate change` listed the article
  "Climate change" 18th. Titles now count, whatever the case, accents, word order
  or plural, and so do the names that redirect (`IPCC`, `global warming`).
- **Typing mistakes**: `permafost` finds Permafrost, and the page says which
  spelling it used. If no page has all the words, pages with some are shown.
- **Books without a full-text index** are searched by any word of a title, not
  only its beginning, in any case, and are in the same list as the rest.
- **Several books at once**: searched in parallel and ranked fairly, so a book
  that hardly mentions the subject no longer comes first. A slow or broken book
  is named and left out instead of holding up the page.
- Results by book, with counts; each narrows the search to that book.
- Counts are counted, up to 1,000 per book, instead of estimated ("about 1000").
- Excerpts mark every word searched for; words like `climate` never were in most
  books. They come from sentences, not from infoboxes and link lists. Titles are
  written as in the book, not in lower case.
- Suggestions in a book: the exact title first, any word of a title, synonyms,
  typing mistakes; an answer to older letters never replaces a newer one.
- `AND`, a lone `-` and the like search for those words instead of failing.

**Library**
- When the library folder can't be read for a moment, arkw keeps the last known
  list instead of showing an empty library.

**Phones**
- **The book bar fits.** It needed 478px, so on every phone the theme switch
  was cut off, the book's title vanished and its icon was half covered. On
  narrow screens it is now one line: arkw / title · search · Menu. The search
  icon opens a field over the whole bar; Menu holds Random and the theme. Both
  work without JavaScript.
- **Gallery** covers sit inside their tiles again.
- Touch targets are about 44px, and search fields are 16px, so an iPhone no
  longer zooms into them.
- Suggestions use the full width, stay above the on-screen keyboard, and picking
  one puts the keyboard away.
- The home page no longer takes focus (and raises the keyboard) on touch screens.
- Long words and addresses wrap instead of making the page scroll sideways.
- The browser's own toolbar takes the page's colour, forced themes included.

**Everywhere**
- `/viewer/{book}/{page}#section` goes to the section. It used to open the top of
  the page and drop the `#section` from the address.
- A page missing from a book no longer shows a second arkw bar under the first,
  and its "Back to the library" no longer opens the library inside the book.
- The search field on the results page keeps the query and the book searched;
  "Search all books" widens it.

**Fixed after a review**
- A search failed with "Something went wrong" when a result's article had a bare
  `&` shortly before non-Latin text.
- arkw re-read the library folder every 2 seconds for as long as it ran. While a
  long download was writing to that folder, no other new or removed book showed.
- Books whose file name holds `#`, `%`, `?` or the like open, and so do pages with
  a `\` in their name.
- The RSS search results escape article text, so a page about `<script>` can't put
  a script into a feed reader.
- Resuming a download after its archive was replaced sends the whole new file
  instead of joining two versions. `If-None-Match` lists and weak tags give a 304.
- Snippets no longer go missing on pages with a `<` in an inline script.
- "Show all" keeps the gallery view.

## 1.1.0 — 2026-12-05

Home-page refinements.

- **Gallery view** on the library front page, alongside the list: a
  List / Gallery toggle in the filters lays the same book cards out as tiles
  in a responsive grid. The choice rides along with the category and language
  filters; `?view=gallery` (list stays the default).
- **One "Other" shelf.** Books carrying an explicit `_category:other` tag no
  longer form a second shelf separate from the untagged books — both collapse
  into a single "Other" bucket that the `?category=other` filter matches.
- **Shelf order puts the wiki family first**, Wikipedia leading (Wikipedia,
  Wikisource, Wikibooks, Wikiquote, Wikivoyage, Wikinews, Wikispecies,
  Wiktionary), then the other collections alphabetically, then "Other" last.
  The category chips follow the same order.

## 1.0.0 — 2026-12-05

The first stable release: a drop-in replacement for `kiwix-serve`, with its
URL surface (minus `--urlRootLocation`, by choice) and a reader designed from
scratch.

**Reading**
- **Book viewer.** arkw's slim bar sits above the book in a sandboxed frame:
  library · book · search in this book (search-as-you-type) · random · theme.
  It never covers a site's own layout. The address bar follows single-page
  sites (VitePress and other zimit captures), so reload and bookmarks work.
  The frame withholds scripted top-level navigation, so frame-busters
  (fmhy.net) can't eject the page.
- **Light / auto / dark theme**, cookie-backed, no JavaScript needed, and
  applied *inside books*: dark mode darkens any book and keeps photos natural.
- **Library**: search first, then category/language filters, then the books
  as a catalogue list with exact counts.
- **zimit / warc2zim archives**: links to sites that weren't captured go to
  the live site from a click inside arkw, or show an "open ↗" page. Never a
  dead end, never an open redirect.

**kiwix parity**
- `/raw/{book}/content/…`, `/raw/{book}/meta/{name}`, `/viewer#book/path`,
  `/catch/external`, `/nojs`, alongside the existing `/content`, `/search`
  (incl. `format=xml`), `/suggest`, `/random` and OPDS `/catalog/v2`.

**Security** (docs/SECURITY.md)
- Fuzzed ZIM reader: two crashes found and fixed. Every offset read from a
  file now uses checked arithmetic, and the crash inputs are regression tests.
- Hostile-ZIM limits: decompressed clusters ≤ 512 MiB; cluster cache ≤ 256 MiB;
  metadata capped at load.
- DoS limits:
  - queries ≤ 256 characters;
  - concurrent searches capped (503 + `Retry-After` when busy);
  - large media streamed in 256 KB chunks instead of loaded whole.
- Strict CSP and `frame-ancestors` on arkw's own pages, `Referrer-Policy:
  same-origin` everywhere (no Referer sent to other sites), `nosniff`.
- Kani proofs: byte ranges stay in bounds for every input; the theme switch
  can't redirect off-site; light mode leaves books byte-identical.
- Xapian query fuzzing (millions of queries, no crash).

**Also**
- A locked-down `docker run` recipe in the README.

## 0.1.0 — 2026-12-04

First public release: ZIM reader, embedded-Xapian full-text search, hot
reload, kiwix-compatible URLs, OPDS catalog, static binaries and a
`FROM scratch` image.
