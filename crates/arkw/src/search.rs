//! `/search`: every chosen book asked at the same time, one ranked list back.
//! The why, and measurements: docs/SEARCH.md.
//!
//! 1. **Ask** ([`ask_book`]): each book's best full-text hits and title
//!    matches, from its indexes only. Books run in parallel; one that isn't
//!    done by [`ASK_TIME`] is named on the page and left out, so a cold disk or
//!    a broken archive never holds up or breaks the rest.
//! 2. **Rank** ([`rank_parts`]): title closeness (`rank.rs`) plus Xapian's
//!    percent, for the head of each book's list; the tails follow by percent.
//! 3. **Show** ([`show`]): titles and excerpts, for this page only.
//!
//! Nothing found: look for a misspelt word ([`correct`]), then for pages with
//! only some of the words.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use xapian_sys::Mode;
use zim::Entry;

use crate::library::Book;
use crate::{parallel, rank, titles};

/// How long the books have to answer, all together.
const ASK_TIME: Duration = Duration::from_secs(6);
/// How long excerpts may take; results without one are still results.
const SHOW_TIME: Duration = Duration::from_millis(1500);
/// Books asked at once. More than the CPUs: a cold archive waits for the disk.
const BOOKS_AT_ONCE: usize = 16;

/// Default / maximum results per page (kiwix-serve caps `pageLength` at 140).
pub const PAGE_LEN_DEFAULT: u32 = 25;
pub const PAGE_LEN_MAX: u32 = 140;
/// Deepest page offset honoured. Every book is asked for `start + page_len`
/// hits, so an unbounded `start` is both pointless and a lever for a huge fetch.
pub const PAGE_START_MAX: u32 = 10_000;

/// Title matches taken from a book: with a full-text index they only put the
/// right page first; without one they are all there is.
const TITLES_INDEXED: usize = 10;
const TITLES_ONLY: usize = 50;
/// With a smaller head, i.e. more than 10 books, title indexes aren't searched.
const HEAD_WITH_TITLE_INDEX: u32 = 10;
/// Relevance given to a page known by its title alone.
const TITLE_PERCENT: u32 = 50;

/// A result as shown.
pub struct Hit {
    pub book: Arc<Book>,
    pub path: String,
    pub title: String,
    pub word_count: Option<u32>,
    /// Plain text with `xapian_sys::MATCH_START/END` around the matches. NOT
    /// HTML-safe: escape, then swap the markers.
    pub snippet: Option<String>,
}

/// Everything the search page and the RSS feed render.
#[derive(Default)]
pub struct SearchResults {
    /// As typed.
    pub pattern: String,
    /// What the search was narrowed to (book titles or a filter), `None` = all.
    pub label: Option<String>,
    /// The book-selection query pairs, carried into pager links.
    pub select_params: Vec<(String, String)>,
    /// More than one book searched: label each hit with its book.
    pub multi: bool,
    pub start: u32,
    pub page_len: u32,
    pub total: u64,
    /// Is `total` counted, or partly Xapian's estimate?
    pub exact: bool,
    /// Is there a page after this one?
    pub more: bool,
    /// This page, best first.
    pub hits: Vec<Hit>,
    /// Books whose own title answers the query (first page only).
    pub books: Vec<Arc<Book>>,
    /// Matches per book, most first; when several books had some.
    pub per_book: Vec<(Arc<Book>, u64)>,
    /// Nothing matched as typed; these are the results for this instead.
    pub corrected: Option<String>,
    /// No page has all the words; these have some of them.
    pub any_word: bool,
    /// Books that did not answer in time.
    pub slow: Vec<String>,
    /// Books that could not be searched, and why.
    pub errors: Vec<String>,
}

/// A result before it is looked up in its archive.
struct Cand {
    path: String,
    title: String,
    /// Known already when it came from the title search.
    entry: Option<Entry>,
    /// Its number in the full-text index, unless found by title only.
    docid: Option<u32>,
    /// Place in the book's own full-text order; `None` = found by title only.
    place: Option<u32>,
    percent: u32,
    closeness: u32,
}

/// One book's answer.
struct Part {
    book: Arc<Book>,
    cands: Vec<Cand>,
    total: u64,
    exact: bool,
    /// The index has more matches than were fetched.
    more: bool,
    error: Option<String>,
}

/// How many of each book's full-text hits are ranked against titles. Fixed for
/// a given number of books, whatever page is asked for: otherwise results would
/// change places between pages. Small for many books: each hit is a read from
/// the disk, and the page named is found by the title search anyway.
fn head_len(books: usize) -> u32 {
    (100 / books.max(1) as u32).clamp(4, 30)
}

/// Fill in the results for `res.pattern` in `books`.
pub async fn run(mut res: SearchResults, books: Vec<Arc<Book>>) -> SearchResults {
    if res.pattern.trim().is_empty() {
        return res;
    }
    if res.start == 0 && res.multi {
        let q = rank::words(&res.pattern);
        res.books = books
            .iter()
            .filter(|b| rank::closeness(&q, b.title(), false) >= rank::ALL_WORDS)
            .take(5)
            .cloned()
            .collect();
    }
    let mut query = res.pattern.clone();
    let mut mode = Mode::Syntax;
    // The first page of several books hardly ever needs more than their heads.
    let mut heads_only = res.start == 0 && res.multi;
    let mut parts = ask(&mut res, &books, &query, mode, heads_only).await;
    // With books missing from the answer, "no such word" isn't known, and asking
    // the same slow books again would double the wait.
    let all_answered = res.slow.is_empty();
    if empty(&parts) && all_answered {
        if let Some(better) = correct(&books, &query).await {
            parts = ask(&mut res, &books, &better, mode, heads_only).await;
            if !empty(&parts) {
                query = better;
                res.corrected = Some(query.clone());
            }
        }
    }
    if empty(&parts) && all_answered && plain_words(&query) {
        mode = Mode::AnyWord;
        parts = ask(&mut res, &books, &query, mode, heads_only).await;
        res.any_word = !empty(&parts);
    }
    let found: usize = parts.iter().map(|p| p.cands.len()).sum();
    if heads_only && found <= res.page_len as usize && parts.iter().any(|p| p.more) {
        heads_only = false;
        parts = ask(&mut res, &books, &query, mode, heads_only).await;
    }

    res.total = parts.iter().map(|p| p.total).sum();
    res.exact = parts.iter().all(|p| p.exact) && res.slow.is_empty();
    res.errors.extend(
        parts
            .iter()
            .filter_map(|p| Some(format!("{}: {}", p.book.title(), p.error.as_ref()?))),
    );
    if parts.iter().filter(|p| p.total > 0).count() > 1 {
        res.per_book = parts
            .iter()
            .filter(|p| p.total > 0)
            .map(|p| (p.book.clone(), p.total))
            .collect();
        res.per_book.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    }

    let unfetched = parts.iter().any(|p| p.more);
    let ranked = rank_parts(parts, head_len(books.len()));
    let end = res.start as usize + res.page_len as usize;
    res.more = (ranked.len() > end || unfetched) && end <= PAGE_START_MAX as usize;
    let page: Vec<_> = ranked
        .into_iter()
        .skip(res.start as usize)
        .take(res.page_len as usize)
        .collect();
    res.hits = show(page, &query).await;
    res
}

fn empty(parts: &[Part]) -> bool {
    parts.iter().all(|p| p.cands.is_empty())
}

/// More than one word and no query syntax, whose meaning "any of them" ignores.
fn plain_words(q: &str) -> bool {
    rank::words(q).len() > 1
        && !q.contains(['"', '(', ')'])
        && !q.split_whitespace().any(|w| {
            w.starts_with(['-', '+']) || matches!(w, "AND" | "OR" | "NOT" | "XOR" | "NEAR")
        })
}

/// The words to look for and those to leave out (`-word`, `NOT word`).
fn without_excluded(q: &str) -> (String, Vec<String>) {
    let mut kept: Vec<&str> = Vec::new();
    let mut excluded = Vec::new();
    let mut tokens = q.split_whitespace();
    while let Some(t) = tokens.next() {
        match t.strip_prefix('-') {
            Some(w) if !w.is_empty() => excluded.extend(rank::words(w)),
            None if t == "NOT" => {
                excluded.extend(tokens.next().map(rank::words).unwrap_or_default())
            }
            _ => kept.push(t),
        }
    }
    (kept.join(" "), excluded)
}

/// Ask every book, at most [`BOOKS_AT_ONCE`] at a time, until [`ASK_TIME`].
/// `heads_only`: only as much from each as is ranked by title.
async fn ask(
    res: &mut SearchResults,
    books: &[Arc<Book>],
    query: &str,
    mode: Mode,
    heads_only: bool,
) -> Vec<Part> {
    let head = head_len(books.len());
    let want = if heads_only {
        head
    } else {
        // One more than the page needs says whether there is a next one.
        head.max(res.start + res.page_len + 1)
    };
    let query: Arc<str> = query.into();
    let (parts, failed) = each_book(books, ASK_TIME, move |b| {
        ask_book(b, &query, mode, head, want)
    })
    .await;
    res.slow = failed.slow;
    res.errors = failed.broken;
    parts
}

/// Books that gave no answer, by title.
#[derive(Default)]
struct Failed {
    slow: Vec<String>,
    broken: Vec<String>,
}

/// Run `f` for every book in parallel on blocking threads and collect what is
/// done in `time`, in library order. A panic is that book's failure alone.
///
/// Late work can't be interrupted, so it finishes in the background (and warms
/// the disk cache). A book works for one search at a time, and waiting for it is
/// asynchronous: slow books can't pile up threads.
async fn each_book<T: Send + 'static>(
    books: &[Arc<Book>],
    time: Duration,
    f: impl Fn(&Arc<Book>) -> T + Send + Sync + 'static,
) -> (Vec<T>, Failed) {
    let f = Arc::new(f);
    let gate = Arc::new(tokio::sync::Semaphore::new(BOOKS_AT_ONCE));
    let mut tasks = JoinSet::new();
    for (i, b) in books.iter().cloned().enumerate() {
        let (f, gate) = (f.clone(), gate.clone());
        tasks.spawn(async move {
            let turn = b.searching.clone().lock_owned().await;
            let slot = gate.acquire_owned().await;
            let done = tokio::task::spawn_blocking(move || {
                let _held = (turn, slot);
                f(&b)
            })
            .await;
            (i, done)
        });
    }
    let mut done: BTreeMap<usize, T> = BTreeMap::new();
    let mut failed = Failed::default();
    let mut broken: Vec<usize> = Vec::new();
    let _ = tokio::time::timeout(time, async {
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((i, Ok(t))) => {
                    done.insert(i, t);
                }
                Ok((i, Err(e))) => {
                    tracing::error!(book = %books[i].name, "search failed: {e}");
                    broken.push(i);
                }
                Err(e) => tracing::error!("search task failed: {e}"),
            }
        }
    })
    .await;
    for (i, b) in books.iter().enumerate() {
        if broken.contains(&i) {
            failed
                .broken
                .push(format!("{}: could not be read", b.title()));
        } else if !done.contains_key(&i) {
            tracing::warn!(book = %b.name, "no answer within {time:?}");
            failed.slow.push(b.title().to_owned());
        }
    }
    (done.into_values().collect(), failed)
}

/// One book's candidates, from its indexes.
fn ask_book(book: &Arc<Book>, query: &str, mode: Mode, head: u32, want: u32) -> Part {
    let mut part = Part {
        book: book.clone(),
        cands: Vec::new(),
        total: 0,
        exact: true,
        more: false,
        error: None,
    };
    let (query_kept, excluded) = without_excluded(query);
    let words = rank::words(&query_kept);
    let fts = book.fts();
    if let Some(fts) = fts {
        match fts.search(query, mode, want) {
            Ok(page) => {
                part.total = u64::from(page.total);
                part.exact = page.exact;
                part.more = page.hits.len() as u32 >= want;
                let ranked = page.hits.into_iter().enumerate().map(|(i, h)| Cand {
                    closeness: rank::closeness(&words, &h.title, false),
                    path: h.path,
                    title: h.title,
                    entry: None,
                    docid: Some(h.docid),
                    place: Some(i as u32),
                    percent: h.percent,
                });
                part.cands.extend(ranked);
            }
            Err(e) => part.error = Some(e.to_string()),
        }
    }
    // `bread -oven`: only the index knows which pages mention an oven.
    if fts.is_some() && (mode == Mode::AnyWord || !excluded.is_empty()) {
        return part;
    }
    let pool = (head as usize * 2).clamp(8, 40);
    let term = if fts.is_some() && head < HEAD_WITH_TITLE_INDEX {
        titles::Term::ManyBooks { pool }
    } else {
        titles::Term::Finished { pool }
    };
    let limit = if fts.is_some() {
        TITLES_INDEXED.min(head as usize)
    } else {
        TITLES_ONLY
    };
    let at: HashMap<String, usize> = part
        .cands
        .iter()
        .enumerate()
        .map(|(i, c)| (c.path.clone(), i))
        .collect();
    let fetched_all = !part.more;
    for t in titles::find(book, &query_kept, limit, term) {
        if rank::words(&t.matched).iter().any(|w| excluded.contains(w)) {
            continue;
        }
        if let Some(&i) = at.get(&t.entry.path) {
            let c = &mut part.cands[i];
            c.closeness = c.closeness.max(t.closeness);
            // Below the head it is ranked as on page 1, where it wasn't fetched.
            if i as u32 >= head {
                (c.place, c.percent) = (None, TITLE_PERCENT);
            }
            c.entry = Some(t.entry);
            continue;
        }
        // Certainly not among the full-text matches: one more result.
        part.total += u64::from(fetched_all);
        part.cands.push(Cand {
            path: t.entry.path.clone(),
            title: t.matched,
            entry: Some(t.entry),
            docid: None,
            place: None,
            percent: TITLE_PERCENT,
            closeness: t.closeness,
        });
    }
    part
}

/// One list from every book's. No book drowns another: each one's best hit
/// competes on its title and relevance, never on how much its book holds.
fn rank_parts(parts: Vec<Part>, head: u32) -> Vec<(Arc<Book>, Cand)> {
    let all = parts
        .into_iter()
        .flat_map(|p| p.cands.into_iter().map(move |c| (p.book.clone(), c)));
    let (mut top, mut tail): (Vec<_>, Vec<_>) =
        all.partition(|(_, c)| c.place.map_or(true, |p| p < head));
    // Equal scores are common (Xapian gives many 100s): then the better place in
    // its own book, so that books alternate. Both sorts are stable.
    top.sort_by_key(|(_, c)| {
        (
            std::cmp::Reverse(c.closeness + c.percent),
            c.place.unwrap_or(0),
        )
    });
    tail.sort_by_key(|(_, c)| (std::cmp::Reverse(c.percent), c.place));
    top.append(&mut tail);
    top
}

/// Look up this page's results and make their excerpts, book by book.
async fn show(page: Vec<(Arc<Book>, Cand)>, query: &str) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::with_capacity(page.len());
    let mut books: Vec<Arc<Book>> = Vec::new();
    let mut wanted: HashMap<String, Vec<Wanted>> = HashMap::new();
    for (i, (book, c)) in page.into_iter().enumerate() {
        if !wanted.contains_key(&book.name) {
            books.push(book.clone());
        }
        wanted.entry(book.name.clone()).or_default().push(Wanted {
            place: i,
            path: c.path.clone(),
            entry: c.entry,
            docid: c.docid,
        });
        hits.push(Hit {
            book,
            path: c.path,
            title: c.title,
            word_count: None,
            snippet: None,
        });
    }
    // Filled in piece by piece: when time is up, what is there is shown.
    let shown: Arc<Mutex<Vec<Shown>>> = Arc::new(Mutex::new(
        std::iter::repeat_with(Shown::default)
            .take(hits.len())
            .collect(),
    ));
    let query = query.to_owned();
    let until = Instant::now() + SHOW_TIME;
    let fill = shown.clone();
    each_book(&books, SHOW_TIME, move |b| {
        show_book(b, &query, &wanted[&b.name], until, &fill)
    })
    .await;
    let mut shown = shown.lock().unwrap_or_else(|p| p.into_inner());
    for (hit, s) in hits.iter_mut().zip(shown.iter_mut()) {
        if let Some(title) = s.title.take() {
            hit.title = title;
        }
        hit.word_count = s.word_count;
        hit.snippet = s.snippet.take();
    }
    hits
}

/// A result of the page, for [`show_book`].
struct Wanted {
    place: usize,
    path: String,
    entry: Option<Entry>,
    docid: Option<u32>,
}

/// What [`show_book`] found out about a result.
#[derive(Default)]
struct Shown {
    title: Option<String>,
    word_count: Option<u32>,
    snippet: Option<String>,
}

fn show_book(
    book: &Book,
    query: &str,
    wanted: &[Wanted],
    until: Instant,
    shown: &Mutex<Vec<Shown>>,
) {
    let a = &book.archive;
    let shown = || shown.lock().unwrap_or_else(|p| p.into_inner());
    // All titles first: they are quick, and matter more.
    let found = parallel::each(wanted.len(), |n| {
        let w = &wanted[n];
        let e = w.entry.clone().or_else(|| titles::entry_at(a, &w.path))?;
        shown()[w.place].title = Some(e.title.clone());
        Some((w.place, e))
    });
    let found: Vec<(usize, Entry)> = found.into_iter().flatten().collect();
    if let Some(fts) = book.fts() {
        let (places, ids): (Vec<usize>, Vec<u32>) = wanted
            .iter()
            .filter_map(|w| Some((w.place, w.docid?)))
            .unzip();
        for (place, n) in places.into_iter().zip(fts.word_counts(&ids)) {
            shown()[place].word_count = n;
        }
    }
    let entries: Vec<&Entry> = found.iter().map(|(_, e)| e).collect();
    match book.fts() {
        Some(fts) => fts.snippets(a, query, &entries, until, |n, s| {
            shown()[found[n].0].snippet = Some(s);
        }),
        // No index to mark words with: how the page begins.
        None => {
            for (i, e) in &found {
                if Instant::now() >= until {
                    break;
                }
                let lead = crate::fts::lead(a, e);
                shown()[*i].snippet = lead;
            }
        }
    }
}

/// `query` with its unknown words replaced by the closest known ones. A word any
/// of the books knows stays.
async fn correct(books: &[Arc<Book>], query: &str) -> Option<String> {
    if query.contains('"') {
        return None; // asked for exactly this
    }
    let words = rank::words(query);
    let asked = words.clone();
    let (parts, _) = each_book(books, ASK_TIME, move |b| {
        asked.iter().map(|w| look_up(b, w)).collect::<Vec<_>>()
    })
    .await;
    replace_unknown(&words, &parts)
}

/// [`correct`] for one book, on the calling (blocking) thread.
pub fn correct_in(book: &Book, query: &str) -> Option<String> {
    let words = rank::words(query);
    let found = words.iter().map(|w| look_up(book, w)).collect();
    replace_unknown(&words, &[found])
}

/// `parts`: per book, what it knows about each of `words`.
fn replace_unknown(words: &[String], parts: &[Vec<LookUp>]) -> Option<String> {
    let mut changed = false;
    let fixed: Vec<String> = words
        .iter()
        .enumerate()
        .map(|(i, w)| match closest(parts.iter().map(|p| &p[i])) {
            Some(better) => {
                changed = true;
                better
            }
            None => w.clone(),
        })
        .collect();
    changed.then(|| fixed.join(" "))
}

/// The word most books' answers point to; `None` if any book knows the original.
fn closest<'a>(found: impl Iterator<Item = &'a LookUp>) -> Option<String> {
    let mut best: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for f in found {
        match f {
            LookUp::Known => return None,
            LookUp::Like(near) => {
                for (word, wrong, n) in near {
                    best.entry(word).or_insert((*wrong, 0)).1 += u64::from(*n);
                }
            }
        }
    }
    // Fewest mistakes, then the most used word.
    best.into_iter()
        .min_by_key(|(_, (wrong, n))| (*wrong, std::cmp::Reverse(*n)))
        .map(|(word, _)| word.to_owned())
}

enum LookUp {
    Known,
    /// Similar words: the word, its number of mistakes, how often it occurs.
    Like(Vec<(String, usize, u32)>),
}

/// Vocabulary terms read per word and book: a bound for huge title indexes.
const VOCABULARY_MAX: u32 = 200_000;

fn look_up(book: &Book, word: &str) -> LookUp {
    let letters = word.chars().count();
    let allowed = rank::mistakes_allowed(letters);
    if book.fts().is_some_and(|f| f.knows(word)) {
        return LookUp::Known;
    }
    let near = |vocabulary: Vec<(String, u32)>| -> Vec<(String, usize, u32)> {
        vocabulary
            .into_iter()
            .filter_map(|(w, n)| {
                let wrong = rank::mistakes(word, &w);
                (wrong <= allowed).then_some((w, wrong, n))
            })
            .collect()
    };
    if let Some(index) = book.title_index() {
        if index.knows(word) {
            return LookUp::Known;
        }
        // Real words, unlike the full-text index's stems. The first two letters
        // are nearly always right; if not, try with one.
        let bytes = word.len().saturating_sub(4).max(1)..=word.len() + 4;
        for keep in [2, 1] {
            let prefix: String = word.chars().take(keep).collect();
            let found = near(index.words(&prefix, bytes.clone(), VOCABULARY_MAX));
            if allowed == 0 || !found.is_empty() {
                return LookUp::Like(found);
            }
        }
        return LookUp::Like(Vec::new());
    }
    let mut count: HashMap<&String, u32> = HashMap::new();
    for w in book.title_scan().vocabulary() {
        if w == word {
            return LookUp::Known;
        }
        if w.chars().count().abs_diff(letters) <= allowed {
            *count.entry(w).or_default() += 1;
        }
    }
    LookUp::Like(near(
        count.into_iter().map(|(w, n)| (w.clone(), n)).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_is_not_loosened() {
        assert!(plain_words("bread oven"));
        for q in ["bread", "\"bread oven\"", "bread -oven", "bread AND oven"] {
            assert!(!plain_words(q), "{q}");
        }
    }

    #[test]
    fn excluded_words_are_told_apart() {
        let (kept, out) = without_excluded("bread -Oven NOT rye well-done -");
        assert_eq!(kept, "bread well-done -");
        assert_eq!(out, ["oven", "rye"]);
    }

    #[test]
    fn unknown_words_are_replaced() {
        let words = ["greta".to_string(), "thunburg".to_string()];
        let like = |w: &str, wrong, n| LookUp::Like(vec![(w.into(), wrong, n)]);
        let a = vec![LookUp::Known, like("thunberg", 1, 3)];
        let b = vec![LookUp::Like(vec![]), like("hamburg", 2, 90)];
        assert_eq!(
            replace_unknown(&words, &[a, b]).as_deref(),
            Some("greta thunberg")
        );
        let known = vec![LookUp::Known, LookUp::Known];
        assert_eq!(replace_unknown(&words, &[known]), None);
    }

    /// A slow book and one that panics are named; the others still answer.
    #[tokio::test]
    async fn one_bad_book_does_not_spoil_the_rest() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let lib = crate::library::scan(&dir, &Default::default());
        let Some(book) = lib.get("climate") else {
            eprintln!("skipping: climate.zim absent");
            return;
        };
        let others: Vec<_> = lib.books().filter(|b| b.name != book.name).collect();
        let Some(other) = others.first() else {
            eprintln!("skipping: only one fixture");
            return;
        };
        let books = [book.clone(), (*other).clone()];
        let slow_name = other.name.clone();
        let time = Duration::from_millis(300);
        let (done, failed) = each_book(&books, time, move |b| {
            if b.name == slow_name {
                std::thread::sleep(Duration::from_millis(900));
            }
            b.name.clone()
        })
        .await;
        assert_eq!(done, ["climate"]);
        assert_eq!(failed.slow, [other.title()]);
        assert!(failed.broken.is_empty());

        // The slow book is still busy, so ask the other one only.
        let (done, failed) =
            each_book(&books[..1], time, |_| -> u8 { panic!("broken archive") }).await;
        assert!(done.is_empty() && failed.slow.is_empty());
        assert_eq!(failed.broken.len(), 1);
    }

    #[test]
    fn head_is_bounded() {
        assert_eq!((head_len(0), head_len(1), head_len(50)), (30, 30, 4));
    }
}
