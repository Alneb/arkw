//! The set of ZIM archives being served ("books"), and how it is (re)built.
//!
//! A [`Library`] is an immutable snapshot. The server holds it behind an
//! `ArcSwap` ([`LibraryHandle`]): requests `load()` the current snapshot
//! lock-free, and the watcher (`watch.rs`) builds a fresh one with [`scan`] and
//! swaps it in atomically. In-flight requests keep their old `Arc<Book>`, so a
//! removed archive stays readable until its last request finishes — this is
//! what makes hot-reload safe without a restart.
//!
//! Rescans are cheap: an unchanged file (same path, size and mtime) reuses the
//! already-open `Arc<Book>` from the previous snapshot instead of re-mmaping it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use arc_swap::ArcSwap;
use zim::Archive;

use crate::fts::{Fts, Unavailable};

/// Shared, atomically swappable pointer to the current library snapshot.
pub type LibraryHandle = Arc<ArcSwap<Library>>;

/// Identity of a file on disk at scan time. If any field differs on the next
/// scan, the archive is reopened (it was replaced or rewritten).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    len: u64,
    mtime: Option<SystemTime>,
}

/// Human-facing metadata read once from `M/*` when a book is opened.
#[derive(Debug, Clone)]
pub struct BookMeta {
    pub title: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub creator: Option<String>,
    pub date: Option<String>,
    /// PNG bytes of `M/Illustration_48x48@1`, if present.
    pub illustration: Option<Vec<u8>>,
}

/// One served ZIM archive.
pub struct Book {
    /// URL id = file stem (`wikipedia_en_all_maxi_2026-10`), as kiwix uses.
    pub name: String,
    pub path: PathBuf,
    pub archive: Archive,
    pub meta: BookMeta,
    /// Front-article URL indexes for `/random`, loaded on first use (can be
    /// tens of MB on Wikipedia, so never at scan time).
    front: OnceLock<Option<Vec<u32>>>,
    /// The embedded full-text index, opened on the first search (opening is
    /// cheap, but most books are never searched between rescans).
    fts: OnceLock<Option<Fts>>,
    fingerprint: Fingerprint,
}

impl Book {
    fn open(name: String, path: PathBuf, fingerprint: Fingerprint) -> Result<Book, OpenError> {
        let archive = Archive::open(&path).map_err(OpenError::Zim)?;
        if !archive.looks_complete() {
            return Err(OpenError::Incomplete);
        }
        let meta = BookMeta {
            title: archive
                .metadata_str("Title")
                .unwrap_or_else(|| name.clone()),
            description: archive.metadata_str("Description"),
            language: archive.metadata_str("Language"),
            creator: archive.metadata_str("Creator"),
            date: archive.metadata_str("Date"),
            illustration: archive.metadata("Illustration_48x48@1"),
        };
        Ok(Book {
            name,
            path,
            archive,
            meta,
            front: OnceLock::new(),
            fts: OnceLock::new(),
            fingerprint,
        })
    }

    /// Display title (`M/Title`, falling back to the book name).
    pub fn title(&self) -> &str {
        &self.meta.title
    }

    /// Front-article list (cached after the first call). `None` for archives
    /// without `X/listing/titleOrdered/v1`.
    pub fn front_articles(&self) -> Option<&[u32]> {
        self.front
            .get_or_init(|| self.archive.front_articles())
            .as_deref()
    }

    /// The book's full-text index, or `None` if it has none / it cannot be
    /// opened (logged once). Callers fall back to title search.
    pub fn fts(&self) -> Option<&Fts> {
        self.fts
            .get_or_init(|| match Fts::open(&self.archive, &self.path) {
                Ok(f) => {
                    tracing::info!(book = %self.name, docs = f.doc_count,
                        stemming = ?f.stemming(), "full-text index opened");
                    Some(f)
                }
                Err(Unavailable::NoIndex) => None,
                Err(e) => {
                    tracing::warn!(book = %self.name, "{e}; falling back to title search");
                    None
                }
            })
            .as_ref()
    }
}

#[derive(Debug)]
enum OpenError {
    Zim(zim::Error),
    /// Header OK but the file is shorter than the header says: still being
    /// written. Skipped quietly; the next scan picks it up once finished.
    Incomplete,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Zim(e) => write!(f, "{e}"),
            OpenError::Incomplete => write!(f, "incomplete (still being written?)"),
        }
    }
}

/// An immutable snapshot of the served books.
#[derive(Default)]
pub struct Library {
    /// Keyed by book name; BTreeMap so listings are stably sorted.
    books: BTreeMap<String, Arc<Book>>,
    /// Date-less alias → book name (`wikipedia_en_all_maxi` →
    /// `wikipedia_en_all_maxi_2026-10`), pointing at the newest dated file.
    /// Mirrors kiwix-serve's default date aliases so undated links survive a
    /// monthly ZIM update.
    aliases: HashMap<String, String>,
}

impl Library {
    /// Find a book by exact name or by its date-less alias.
    pub fn get(&self, id: &str) -> Option<Arc<Book>> {
        self.books
            .get(id)
            .or_else(|| self.aliases.get(id).and_then(|n| self.books.get(n)))
            .cloned()
    }

    pub fn books(&self) -> impl Iterator<Item = &Arc<Book>> {
        self.books.values()
    }

    pub fn len(&self) -> usize {
        self.books.len()
    }
}

/// What a file in the ZIM directory is, decided by its name alone.
#[derive(Debug, PartialEq, Eq)]
enum Candidate {
    /// A `.zim` file to serve, with its book name (the stem).
    Zim(String),
    /// Anything else: hidden files (the fetcher downloads to `.name.zim.part`),
    /// partial downloads, other extensions, and split archives (`.zimaa`).
    Ignore,
}

fn classify(file_name: &str) -> Candidate {
    if file_name.starts_with('.') {
        return Candidate::Ignore;
    }
    match file_name.strip_suffix(".zim") {
        Some(stem) if !stem.is_empty() => Candidate::Zim(stem.to_string()),
        _ => Candidate::Ignore,
    }
}

/// kiwix-style date alias: strip a trailing `_YYYY-MM` (or `_YYYY-MM-DD`).
/// Returns `None` when the name carries no such suffix.
pub fn date_alias(name: &str) -> Option<&str> {
    let (base, tail) = name.rsplit_once('_')?;
    let b = tail.as_bytes();
    let is_date = match b.len() {
        7 => is_ym(b),
        10 => is_ym(&b[..7]) && b[7] == b'-' && b[8..].iter().all(u8::is_ascii_digit),
        _ => false,
    };
    (is_date && !base.is_empty()).then_some(base)
}

fn is_ym(b: &[u8]) -> bool {
    b.len() == 7
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..].iter().all(u8::is_ascii_digit)
}

/// Scan `dir` (non-recursively) and build a new snapshot, reusing unchanged
/// books from `prev`. Never fails as a whole: unreadable or broken archives are
/// logged and skipped so one bad file cannot take the library down.
pub fn scan(dir: &Path, prev: &Library) -> Library {
    let mut books = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            tracing::error!(dir = %dir.display(), "cannot read ZIM directory: {e}");
            return Library::default();
        }
    };
    for ent in entries.flatten() {
        let file_name = ent.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue; // non-UTF-8 names cannot become URL ids
        };
        let Candidate::Zim(name) = classify(file_name) else {
            continue;
        };
        let path = ent.path();
        // metadata() follows symlinks, so a symlinked library works too.
        let Ok(md) = std::fs::metadata(&path) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        let fp = Fingerprint {
            len: md.len(),
            mtime: md.modified().ok(),
        };
        if let Some(old) = prev.books.get(&name) {
            if old.fingerprint == fp && old.path == path {
                books.insert(name, old.clone());
                continue;
            }
        }
        match Book::open(name.clone(), path.clone(), fp) {
            Ok(book) => {
                tracing::info!(book = %name, entries = book.archive.entry_count(), "opened");
                books.insert(name, Arc::new(book));
            }
            Err(OpenError::Incomplete) => {
                tracing::debug!(file = %path.display(), "skipping incomplete archive");
            }
            Err(e) => tracing::warn!(file = %path.display(), "skipping: {e}"),
        }
    }
    for gone in prev.books.keys().filter(|k| !books.contains_key(*k)) {
        tracing::info!(book = %gone, "removed");
    }
    let aliases = build_aliases(books.keys());
    Library { books, aliases }
}

/// Map each date-less alias to the lexicographically greatest (= newest, given
/// ISO dates) full name. An alias that equals a real book name is skipped: the
/// exact name always wins in [`Library::get`] anyway.
fn build_aliases<'a>(names: impl Iterator<Item = &'a String>) -> HashMap<String, String> {
    let mut aliases: HashMap<String, String> = HashMap::new();
    for name in names {
        if let Some(alias) = date_alias(name) {
            let slot = aliases.entry(alias.to_string()).or_default();
            if name.as_str() > slot.as_str() {
                *slot = name.clone();
            }
        }
    }
    aliases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_zim_names() {
        assert_eq!(
            classify("wiki_en_2026-10.zim"),
            Candidate::Zim("wiki_en_2026-10".into())
        );
        assert_eq!(
            classify(".wikipedia_es_all_maxi_2026-10.zim.part"),
            Candidate::Ignore
        );
        assert_eq!(classify("a.zim.part"), Candidate::Ignore);
        assert_eq!(classify(".hidden.zim"), Candidate::Ignore);
        assert_eq!(classify("big.zimaa"), Candidate::Ignore);
        assert_eq!(classify(".zim"), Candidate::Ignore);
    }

    #[test]
    fn date_aliases() {
        assert_eq!(
            date_alias("wikipedia_en_all_maxi_2026-10"),
            Some("wikipedia_en_all_maxi")
        );
        assert_eq!(date_alias("fmhy.net_2026-01-24"), Some("fmhy.net"));
        assert_eq!(date_alias("gutenberg_mul_all"), None);
        assert_eq!(date_alias("x_2026-1"), None);
        assert_eq!(date_alias("_2026-10"), None);
    }

    #[test]
    fn newest_dated_file_wins_alias() {
        let names = [
            "w_en_2026-09".to_string(),
            "w_en_2026-10".to_string(),
            "other".to_string(),
        ];
        let a = build_aliases(names.iter());
        assert_eq!(a.get("w_en").map(String::as_str), Some("w_en_2026-10"));
        assert_eq!(a.len(), 1);
    }
}
