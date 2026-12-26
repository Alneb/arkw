//! Finding pages by title, for suggestions and for ranking search results.
//!
//! Three sources, because no archive has all of them right:
//! 1. **The archive's title list** (byte order): the only one that knows
//!    redirects (`IPCC`, `Global warming`). Finds titles that *start* with the
//!    query, in a few spellings of its case.
//! 2. **The title index** (`X/title/xapian`): any word, any order, no accents.
//!    Real pages only.
//! 3. **A scan in memory**, for older archives without 2, if small enough.

use std::collections::HashSet;

use zim::{Archive, Entry};

use crate::library::Book;
use crate::rank::{closeness, words, ALL_WORDS};

/// Titles looked at per spelling before ranking them, for suggestions.
const POOL: usize = 40;
/// Archives above this are not scanned: 300,000 titles take ~10 MB and, from a
/// disk that is not warmed up, seconds.
const SCAN_MAX: u32 = 300_000;

/// A page whose title answers the query.
pub struct TitleHit {
    /// The page (never a redirect).
    pub entry: Entry,
    /// The page's title, or the redirect's if only that one answers the query.
    pub matched: String,
    /// `rank::closeness` of the title that matched, one less for a redirect.
    pub closeness: u32,
}

/// Every title in memory, for books without a title index.
pub struct TitleScan(Vec<(Vec<String>, u32)>);

impl TitleScan {
    pub fn build(a: &Archive) -> TitleScan {
        if a.entry_count() > SCAN_MAX {
            return TitleScan(Vec::new());
        }
        let ns = a.content_namespace();
        a.prefetch_entries(0, a.entry_count());
        TitleScan(
            (0..a.entry_count())
                .filter_map(|i| a.entry_by_url_index(i).ok())
                .filter(|e| e.namespace == ns && (e.is_redirect() || is_page(a, e)))
                .map(|e| (words(&e.title), e.index))
                .collect(),
        )
    }

    /// Every word in the titles (with repeats), as typo-correction vocabulary.
    pub fn vocabulary(&self) -> impl Iterator<Item = &String> {
        self.0.iter().flat_map(|(w, _)| w)
    }
}

/// Is this entry a page to read, by its MIME type? Some archives store a
/// charset with it; warc2zim 1 stores a second, raw copy of each page.
pub fn is_page(a: &Archive, e: &Entry) -> bool {
    a.entry_mime(e)
        .is_some_and(|m| m == "text/html" || (m.starts_with("text/html;") && !m.contains("raw=")))
}

/// How a term is looked for.
#[derive(Clone, Copy)]
pub enum Term {
    /// Still being typed: the last word may be unfinished.
    Unfinished,
    /// Submitted. Only this many titles of each source are looked at.
    Finished { pool: usize },
    /// Submitted to many books: as `Finished`, without the title index. The page
    /// named is in the archive's own list, the others in the full-text index.
    ManyBooks { pool: usize },
}

/// Pages whose title has all the words of `term`, best first.
pub fn find(book: &Book, term: &str, limit: usize, kind: Term) -> Vec<TitleHit> {
    let query = words(term);
    let (unfinished, pool_size) = match kind {
        Term::Unfinished => (true, POOL),
        Term::Finished { pool } | Term::ManyBooks { pool } => (false, pool),
    };
    if term.trim().is_empty() {
        return Vec::new();
    }
    let a = &book.archive;
    let ns = a.content_namespace();
    // (closeness, title length, title, where it is); looked up only once
    // ranked, since each lookup can be a disk read.
    enum At {
        Entry(Entry),
        Path(String),
        Index(u32),
    }
    let mut pool: Vec<(u32, String, At)> = Vec::new();
    // Symbols only (`+`, `…`): nothing to compare word by word.
    let score = |t: &str| {
        if query.is_empty() {
            ALL_WORDS
        } else {
            closeness(&query, t, true)
        }
    };
    for v in spellings(term.trim()) {
        for e in a.titles_with_prefix(ns, &v, pool_size) {
            // A prefix match is a match, even inside a word the score rejects.
            let c = score(&e.title).max(ALL_WORDS) - u32::from(e.is_redirect());
            pool.push((c, e.title.clone(), At::Entry(e)));
        }
    }
    if matches!(kind, Term::ManyBooks { .. }) {
        // Nothing more to read.
    } else if let Some(index) = book.title_index() {
        if let Ok(page) = index.titles(term, unfinished, pool_size as u32) {
            for h in page.hits {
                pool.push((score(&h.title), h.title, At::Path(h.path)));
            }
        }
    } else {
        for (title, index) in &book.title_scan().0 {
            let title = title.join(" ");
            let c = score(&title);
            if !query.is_empty() && c >= ALL_WORDS {
                pool.push((c, title, At::Index(*index)));
            }
        }
    }
    pool.retain(|(c, ..)| *c + 1 >= ALL_WORDS);
    pool.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.chars().count().cmp(&b.1.chars().count()))
            .then_with(|| a.1.cmp(&b.1))
    });
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (closeness, _, at) in pool {
        if out.len() >= limit {
            break;
        }
        let found = match at {
            At::Entry(e) => Some(e),
            At::Path(p) => entry_at(a, &p),
            At::Index(i) => a.entry_by_url_index(i).ok(),
        };
        let Some(found) = found else { continue };
        let alias = found.title.clone();
        let Ok(entry) = a.resolve(found) else {
            continue;
        };
        if is_page(a, &entry) && seen.insert(entry.index) {
            // `Thunberg, Greta` explains nothing that `Greta Thunberg` doesn't;
            // `IPCC` does.
            let own_will_do = !query.is_empty() && score(&entry.title) >= ALL_WORDS;
            let matched = if own_will_do {
                entry.title.clone()
            } else {
                alias
            };
            out.push(TitleHit {
                entry,
                matched,
                closeness,
            });
        }
    }
    out
}

/// The entry an index means by `path` (new archives, then the old layout).
pub fn entry_at(a: &Archive, path: &str) -> Option<Entry> {
    a.entry_by_path(b'C', path)
        .or_else(|| a.entry_by_path(b'A', path))
}

/// The title list is sorted by bytes, so `faq` never meets `FAQ`: try the ways
/// titles are usually written.
fn spellings(term: &str) -> Vec<String> {
    let lower = term.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for v in [
        term.to_string(),
        capitalize(&lower),
        capitalize(term),
        lower
            .split(' ')
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(" "),
        term.to_uppercase(),
        lower,
    ] {
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_spellings() {
        let s = spellings("gReta thunberg");
        for want in [
            "gReta thunberg",
            "Greta thunberg",
            "Greta Thunberg",
            "GRETA THUNBERG",
        ] {
            assert!(s.iter().any(|x| x == want), "{want}: {s:?}");
        }
        assert_eq!(spellings("1").len(), 1);
    }
}
