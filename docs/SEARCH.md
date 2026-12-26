# Search

What people type is usually a title. Up to 1.1.0 arkw ranked by Xapian's text
relevance alone, which prefers short pages that repeat the words: `climate
change` listed the article "Climate change" 18th, under "Climate change in the
Americas". With several books it was worse: every book's best hit counts as
100 %, so `black hole` in a library of physics, cooking and climate books began
with "Polar bear".

## What was wrong in 1.1.0

| Problem | Example |
|---------|---------|
| The page with that very title was not first | `hydrogen` → Hydrogen infrastructure (Hydrogen was 7th) |
| Names that redirect did not count | `global warming` → Global warming hiatus (Climate change was 12th) |
| Exact titles stood in a side panel, below 25 results on a phone, and only if the case matched | `CLIMATE CHANGE` had none |
| One wrong letter found nothing | `permafost` |
| Books without a full-text index: only the *start* of a title, in a few spellings of its case | `кухня`, `мова урок 3`, `c++` found nothing |
| Several books: merged by a percentage that means something else in each book, and asked one after another | `black hole` → Polar bear |
| Counts were Xapian's estimates | "about 1000" |
| Titles were shown as indexed: lower case, no accents | "climate change in the americas" |
| Excerpts came from infoboxes and link lists, which repeat words most | |
| Excerpts marked only words that are their own stem (`ice`, not `climate`), so many had nothing marked and showed any part of the page | `climate change` |
| Suggestions in a book: beginning of a title only | `boil eggs`, `CLIMATE CHANGE` offered nothing |

## How it works now

Code: `search.rs` (the steps), `rank.rs` (scores, pure functions), `titles.rs`
(finding titles), `fts.rs` (the index).

1. **Ask every book, in parallel** (16 at once; of several editions of a book,
   the largest: `select.rs`). Each gives its best full-text
   hits and its best title matches, from the indexes only. A book that has not
   answered after 6 s is named on the page and left out; one that fails is
   named with the reason. The others are shown either way.
2. **Rank.** Score = *title closeness* (0–400) + *Xapian percent* (0–100).
   Closeness: the title is the query (400) > the same words with other endings
   (`glaciers` / Glacier, 320) > in another order (300) > all words among
   others, more for shorter titles and for titles that begin with them (60–230)
   > some of the words. Case, accents and punctuation don't count; a site name
   or a qualifier in brackets after the title doesn't either. A redirect's title
   counts for the page it leads to. This is done for the head of each book's
   list (4–30 hits, depending on the number of books); the rest follows by
   percent. The head's size never depends on the page asked for, or results
   would move between pages.
3. **Show** the page asked for: titles as the book writes them, and excerpts
   (at most 1.5 s; a result without an excerpt is still a result).

**Nothing found**, and every book answered? Each word no book knows is replaced by the closest word in
the books' titles: one mistake allowed in 4–5 letters, two in longer words (a
letter added, missing, wrong, or two swapped). The page says which spelling it
used. If there is still nothing, pages with *some* of the words are shown, and
the page says so. Neither happens for a quoted phrase, and query syntax (`AND`,
`-word`) is never loosened.

**Finding titles** uses three sources, because none has everything:

- the archive's own title list: the only one with redirects; finds beginnings;
- the title index (`X/title/xapian`): any word in any order, no redirects;
- for older archives without that index and with up to 300,000 entries, a scan
  kept in memory after its first use.

**Suggestions** (`/suggest`) use the same title search and the same scores, with
the last word possibly unfinished, and the same spelling correction. The JSON
keeps kiwix's shape. The script drops the answer to older letters when a new one
is typed; Enter without a selection searches the text of the book.

`format=xml` gives the same results in the same order.

## Test queries

`crates/arkw/testdata/search_queries.tsv`, written before anything was changed;
the test `search_queries` runs it on the fixtures. "Place" is where the expected
page was.

| Query | In | Expected first | 1.1.0 | Now |
|---|---|---|---|---|
| `climate change` | climate | Climate change | 18 | 1 |
| `CLIMATE CHANGE` | climate | Climate change | 18 | 1 |
| `greta thunberg` | climate | Greta Thunberg | 1 | 1 |
| `thunberg` | climate | Greta Thunberg | 1 | 1 |
| `carbon tax` | climate | Carbon tax | 1 | 1 |
| `deforestation` | climate | Deforestation | 2 | 1 |
| `hydrogen` | climate | Hydrogen | 7 | 1 |
| `al gore` | climate | Al Gore | 1 | 1 |
| `paris agreement` | climate | Paris Agreement | 1 | 1 |
| `global warming` | climate | Climate change | 12 | 1 |
| `ipcc` | climate | Intergovernmental Panel on Climate Change | 1 | 1 |
| `co2` | climate | Carbon dioxide | 11 | 1 |
| `hurricane` | climate | Tropical cyclone | 10 | 1 |
| `glaciers` | climate | Glacier | 3 | 1 |
| `fossil fuels` | climate | Fossil fuel | 2 | 1 |
| `electric vehicles` | climate | Electric vehicle | 2 | 1 |
| `climate model` | climate | Climate model | 1 | 1 |
| `corinne le quere` | climate | Corinne Le Quéré | 1 | 1 |
| `el nino` | climate | El Niño–Southern Oscillation | 1 | 1 |
| `revenge of gaia` | climate | The Revenge of Gaia | 1 | 1 |
| `gore al` | climate | Al Gore | 1 | 1 |
| `permafost` | climate | Permafrost | not found | 1 |
| `greta thunburg` | climate | Greta Thunberg | not found | 1 |
| `deforestaton` | climate | Deforestation | not found | 1 |
| `"sea level rise"` | climate | Sea level rise | 1 | 1 |
| `effects of climate change on aviation` | climate | Environmental effects of aviation | 1 | 1 |
| `zzqqxx` | climate | nothing | nothing | nothing |
| `climate change` | all books | Climate change | 19 | 1 |
| `greenhouse effect` | all books | Greenhouse effect | 2 | 1 |
| `torrenting` | all books | torrenting | 1 | 1 |
| `adblocking` | all books | privacy | 1 | 1 |
| `beginners guide` | all books | beginners-guide | 1 | 1 |
| `украінская кухня` | all books | Украінская кухня | side panel | 1 |
| `кухня` | all books | …кухня | not found | 1 |
| `ліманад` | all books | Рэцэпт:Ліманад | not found | 1 |
| `мова урок 3` | wikibooks_be_old | Італьянская мова Урок 3 | not found | 1 |
| `c++` | wikibooks_be_old | Дапаможнік па C++ | not found | 1 |

First place (or rightly nothing): **18 of 37 before, 37 of 37 now.**

A second list, written before looking at its results, on books the ranking was not tuned on: physics (Wikipedia, 21,783 articles), alone and together with cooking (Stack Exchange, 63,803 pages) and climate. Not in the tests: 280 MB of archives.

| Query | 1.1.0, one book | Now | 1.1.0, three books | Now |
|---|---|---|---|---|
| `black hole` | 1 | 1 | 3 | 1 |
| `black holes` | 1 | 1 | 3 | 1 |
| `einstein` | 20 | 1 | 23 | 1 |
| `schrodinger equation` | 2 | 1 | 3 | 1 |
| `heisenberg uncertainty` | 3 | 1 | 4 | 1 |
| `speed of light` | 1 | 1 | 3 | 1 |
| `quantum entanglment` | 1 | 1 | 2 | 1 |
| `higgs boson` | 1 | 1 | 2 | 1 |
| `newtons laws` | 2 | 1 | 3 | 1 |
| `superconductors` | not in 25 | 1 | not in 25 | 1 |
| `relativity` | 3 | 1 | 5 | 1 |
| `light` | 10 | 1 | 19 | 1 |
| `energy` | 8 | 1 | not in 25 | 1 |
| `quantum mechanics` | 1 | 1 | 4 | 1 |
| `thermodinamics` | not in 25 | 1 | not in 25 | not in 25 |
| `marie curie` | 1 | 1 | 3 | 1 |
| `emc2` | not in 25 | not in 25 | not in 25 | not in 25 |

First place: **7 of 34 before, 31 of 34 now.** Still missed: `emc2` (no title or redirect is spelled like that) and `thermodinamics` with the cooking book, in which someone wrote it that way.

## Timings

Whole page, release builds, on a laptop busy with other builds; median of six
requests in ms. "Cold": the first request after restarting arkw with the archives
dropped from the disk cache (one measurement each, in the order listed, so later
rows find parts of the files already read).

| Search | 1.1.0 cold | Now cold | 1.1.0 | Now |
|---|---|---|---|---|
| `climate change`, climate | 660 | 229 | 16 | 14 |
| `permafrost`, climate | 31 | 23 | 14 | 13 |
| `permafost` (corrected), climate | 1 (nothing found) | 11 | 1 | 13 |
| `light`, physics | 724 | 184 | 17 | 16 |
| `boil eggs`, cooking | 526 | 338 | 47 | 38 |
| `energy`, three books | 110 | 53 | 34 | 11 |
| `a`, three books | 272 | 44 | 55 | 22 |
| `the`, three books | 101 | 71 | 36 | 24 |
| `zzqqxx` (nothing found), three books | 1 | 2 | 1 | 1 |

Suggestions: 1–6 ms in most cases, 24 ms for a single letter in the cooking book.

### Large libraries on hard disks

A search is thousands of small reads all over the index, ~10 ms each on a hard
disk. Measured with full Wikipedias on one: 9.5 s for a word in all books, most of
them giving up; 12 s in the English Wikipedia alone.

What helps is fewer reads, and several at once, so that the disk can sort them:

- `parallel.rs`: documents, entries and articles are read on eight threads.
  Xapian handles are not thread-safe, so large books have eight more of them.
- Few candidates: up to 100 of each book were looked up to rank them, two reads
  each. The page named is found by the title search anyway. Where paths are
  titles (wikis), the title isn't read from the index at all.
- Only suggestions treat the last word as unfinished in the title index. For a
  submitted search that read the lists of every word beginning like it.
- With more than 10 books, title indexes are not searched: half of the reads, and
  the ranking queries above have the same places without them.
- Of several books, only the head of each list is asked for; the rest only if
  that doesn't fill the page.
- `Archive::read_signposts`: every 4096th path and title in memory, read in the
  background after the start. A binary search then begins at the right stretch.
- That stretch (~400 KB) is read in one go, and the entry list is marked for random
  reads: the system fetched up to 2 MB around each miss, 80 MB for one search.
- Excerpts don't use Xapian's background model, which looks up every word of the
  article in the index.

## Prior art

- **libzim / kiwix** (GPL-2-or-later): `SuggestionSearcher` queries the title
  index with the last word open and an anchor term that favours titles that
  begin with the query; full-text results are plain Xapian order. Taken: the
  title index and the open last word. Not taken: the anchor, since closeness
  ranks beginnings already. kiwix has no spelling correction for full text and
  refuses to search books of different languages together; arkw does both.
- **MediaWiki** ("Go" goes to the exact title, then full text): the reason
  redirects count as titles here.
- **Xapian** spelling correction needs a spelling table that ZIM indexes don't
  have; the index's word list is compared instead, with the usual edit distance
  (optimal string alignment).
- **Reciprocal rank fusion** for merging books was considered: it ignores how
  good a book's best hit is, which is the very problem here.

## Limits

- Titles and relevance decide, not popularity: a ZIM holds no such figure.
- For the same reason `clim` offers "Climate club" before "Climate change": of
  titles that begin alike, the shorter one comes first.
- Correction looks only at words nobody has. A misspelling that is itself a word
  somewhere is searched as typed.
- Archives with no title index and more than 300,000 entries only match the
  beginning of a title, as before.
- An index without positions (most are) treats a quoted phrase as "all words".
- Results past the 10,000th are not reachable, as in 1.1.0.
- Counts above 1,000 per book are estimates and say "about".

_Updated in [session-005](memory/sessions/session-005-2026-12-23.md) — 2026-12-23._
