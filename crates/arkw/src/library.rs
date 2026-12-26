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
use crate::indexes;
use crate::titles::TitleScan;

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
    /// `M/Name`: the book's stable identity across releases
    /// (`wikipedia_en_climate_change`), unlike the file stem which carries a date.
    pub name: Option<String>,
    pub publisher: Option<String>,
    pub flavour: Option<String>,
    /// `M/Tags`, split on `;`. Tags starting with `_` are machine tags
    /// (`_category:wikipedia`, `_ftindex:yes`).
    pub tags: Vec<String>,
    /// From `M/Counter`: entries whose MIME type is `text/html` (articles) and
    /// `image/`/`video/`/`audio/` (media) — libzim's fallback definition.
    pub article_count: u64,
    pub media_count: u64,
    /// PNG bytes of `M/Illustration_48x48@1`, if present.
    pub illustration: Option<Vec<u8>>,
}

/// One served ZIM archive.
pub struct Book {
    /// URL id = file stem (`wikipedia_en_all_maxi_2026-10`), as kiwix uses.
    pub name: String,
    pub path: PathBuf,
    pub archive: Archive,
    /// Folder with copies of this archive's indexes (`indexes.rs`), if made.
    pub local: Option<PathBuf>,
    pub meta: BookMeta,
    /// The archive UUID, hyphenated lowercase hex: the book's id in the OPDS
    /// catalog and in `/search?books.id=`.
    pub uuid: String,
    /// Front-article URL indexes for `/random`, loaded on first use (can be
    /// tens of MB on Wikipedia, so never at scan time).
    front: OnceLock<Option<Vec<u32>>>,
    /// The embedded full-text index, opened on the first search (opening is
    /// cheap, but most books are never searched between rescans).
    fts: OnceLock<Option<Fts>>,
    /// The index of titles alone, opened likewise.
    title_index: OnceLock<Option<Fts>>,
    /// All titles, read on first use by books that have no title index.
    title_scan: OnceLock<TitleScan>,
    /// Held by the search working in this book (`search::each_book`).
    pub searching: Arc<tokio::sync::Mutex<()>>,
    fingerprint: Fingerprint,
}

impl Book {
    fn open(
        name: String,
        path: PathBuf,
        fingerprint: Fingerprint,
        index_dir: Option<&Path>,
    ) -> Result<Book, OpenError> {
        let mut archive = Archive::open(&path).map_err(OpenError::Zim)?;
        if !archive.looks_complete() {
            return Err(OpenError::Incomplete);
        }
        let local = index_dir.and_then(|root| indexes::existing(root, &archive));
        if let Some(tail) = local.as_ref().map(|d| d.join("tail")) {
            if tail.exists() {
                if let Err(e) = archive.use_tail(&tail) {
                    tracing::warn!(book = %name, "copy of the entry list not used: {e}");
                }
            }
        }
        let meta = BookMeta {
            title: archive
                .metadata_str("Title")
                .unwrap_or_else(|| name.clone()),
            description: archive.metadata_str("Description"),
            language: archive.metadata_str("Language"),
            creator: archive.metadata_str("Creator"),
            date: archive.metadata_str("Date"),
            name: archive.metadata_str("Name"),
            publisher: archive.metadata_str("Publisher"),
            flavour: archive.metadata_str("Flavour"),
            tags: archive
                .metadata_str("Tags")
                .map(|t| {
                    t.split(';')
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default(),
            article_count: 0,
            media_count: 0,
            illustration: archive.metadata("Illustration_48x48@1"),
        };
        let mut meta = meta;
        cap_metadata(&mut meta);
        let counts = parse_counter(&archive.metadata_str("Counter").unwrap_or_default());
        meta.article_count = counts.articles;
        meta.media_count = counts.media;
        let uuid = format_uuid(archive.uuid());
        Ok(Book {
            name,
            uuid,
            path,
            archive,
            local,
            meta,
            front: OnceLock::new(),
            fts: OnceLock::new(),
            title_index: OnceLock::new(),
            title_scan: OnceLock::new(),
            searching: Arc::default(),
            fingerprint,
        })
    }

    /// Display title (`M/Title`, falling back to the book name).
    pub fn title(&self) -> &str {
        &self.meta.title
    }

    /// The book's languages (`M/Language` is a comma-separated list of
    /// ISO 639-3 codes, e.g. `eng` or `eng,fra`).
    pub fn languages(&self) -> impl Iterator<Item = &str> {
        self.meta
            .language
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|l| !l.is_empty())
    }

    /// The `_category:` machine tag (`wikipedia`, `stack_exchange`, …), as
    /// kiwix reads it. `None` if the archive has none (older ZIMs).
    pub fn category(&self) -> Option<&str> {
        self.meta
            .tags
            .iter()
            .find_map(|t| t.strip_prefix("_category:"))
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
            .get_or_init(|| {
                self.opened(
                    Fts::open(&self.archive, &self.path, self.local.as_deref()),
                    "full-text",
                )
            })
            .as_ref()
    }

    /// The index of the book's titles, if it has one.
    pub fn title_index(&self) -> Option<&Fts> {
        self.title_index
            .get_or_init(|| {
                self.opened(
                    Fts::open_titles(&self.archive, &self.path, self.local.as_deref()),
                    "title",
                )
            })
            .as_ref()
    }

    /// The book's titles in memory (empty for a very large book).
    pub fn title_scan(&self) -> &TitleScan {
        self.title_scan
            .get_or_init(|| TitleScan::build(&self.archive))
    }

    /// Log how opening an index went; a book without one is normal.
    fn opened(&self, index: Result<Fts, Unavailable>, kind: &str) -> Option<Fts> {
        match index {
            Ok(f) => {
                tracing::info!(book = %self.name, docs = f.doc_count,
                    stemming = ?f.stemming(), "{kind} index opened");
                Some(f)
            }
            Err(Unavailable::NoIndex) => None,
            Err(e) => {
                tracing::warn!(book = %self.name, "{kind} index: {e}; searching without it");
                None
            }
        }
    }
}

/// Article / media totals from `M/Counter`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    articles: u64,
    media: u64,
}

/// Parse `M/Counter` (`text/html=36;image/png=4;…`). A MIME type may itself
/// contain `;` (`image/svg+xml; charset=utf-8; profile="…"=12`), so pieces are
/// joined until one ends in `=<number>`; only then is a (type, count) pair
/// complete. Unparseable text is ignored rather than failing the book.
fn parse_counter(s: &str) -> Counts {
    let mut c = Counts::default();
    let mut pending = String::new();
    for piece in s.split(';') {
        if !pending.is_empty() {
            pending.push(';');
        }
        pending.push_str(piece);
        let Some((mime, n)) = pending.rsplit_once('=') else {
            continue;
        };
        let Ok(n) = n.trim().parse::<u64>() else {
            continue;
        };
        let mime = mime.trim();
        if mime.starts_with("text/html") {
            c.articles = c.articles.saturating_add(n);
        } else if ["image/", "video/", "audio/"]
            .iter()
            .any(|p| mime.starts_with(p))
        {
            c.media = c.media.saturating_add(n);
        }
        pending.clear();
    }
    c
}

/// 16 raw bytes → `8-4-4-4-12` lowercase hex, the form kiwix uses.
pub fn format_uuid(b: [u8; 16]) -> String {
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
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
#[derive(Default, Clone)]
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

    /// Find a book by its archive UUID (case-insensitive, hyphenated).
    pub fn by_uuid(&self, uuid: &str) -> Option<Arc<Book>> {
        self.books
            .values()
            .find(|b| b.uuid.eq_ignore_ascii_case(uuid))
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

/// Metadata comes from the (untrusted) ZIM and is copied into every page
/// that lists the book: cap it, so a hostile file can't make each library
/// page render megabytes. Generous for real ZIMs (titles are ~30 chars,
/// descriptions ≤ 80 by the openZIM spec, long descriptions ≤ 4000).
fn cap_metadata(m: &mut BookMeta) {
    fn cap(s: &mut String, max: usize) {
        if s.len() > max {
            let mut end = max;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push('…');
        }
    }
    cap(&mut m.title, 256);
    for o in [
        &mut m.description,
        &mut m.language,
        &mut m.creator,
        &mut m.date,
        &mut m.name,
        &mut m.publisher,
        &mut m.flavour,
    ]
    .into_iter()
    .flatten()
    {
        cap(o, 4096);
    }
    m.tags.truncate(64);
    for t in &mut m.tags {
        cap(t, 256);
    }
    // A 48x48 PNG is a few KB; anything huge is not a real icon.
    if m.illustration
        .as_ref()
        .is_some_and(|i| i.len() > 512 * 1024)
    {
        m.illustration = None;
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
/// logged and skipped so one bad file cannot take the library down. If the
/// directory itself can't be read (a disk or network hiccup), `prev` stays; one
/// that reads fine and is empty gives an empty library.
///
/// `index_dir`: where copies of the indexes may be. A book whose copies have
/// been made since `prev` is opened again, to use them.
pub fn scan(dir: &Path, index_dir: Option<&Path>, prev: &Library) -> Library {
    let mut books = BTreeMap::new();
    // Collected first: an error half way through is a partial list, not a short one.
    let listed = std::fs::read_dir(dir).and_then(|rd| rd.collect::<Result<Vec<_>, _>>());
    let entries = match listed {
        Ok(entries) => entries,
        Err(e) => {
            tracing::error!(dir = %dir.display(), books = prev.len(),
                "cannot read ZIM directory, keeping the last known list: {e}");
            return prev.clone();
        }
    };
    for ent in entries {
        let file_name = ent.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue; // non-UTF-8 names cannot become URL ids
        };
        let Candidate::Zim(name) = classify(file_name) else {
            continue;
        };
        let path = ent.path();
        // metadata() follows symlinks, so a symlinked library works too.
        let md = match std::fs::metadata(&path) {
            Ok(md) => md,
            Err(e) => {
                // Gone since the listing (or a dangling link) is gone. Any other
                // error is the hiccup above, for one file.
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::error!(file = %path.display(), "cannot read: {e}");
                    if let Some(old) = prev.books.get(&name) {
                        books.insert(name, old.clone());
                    }
                }
                continue;
            }
        };
        if !md.is_file() {
            continue;
        }
        let fp = Fingerprint {
            len: md.len(),
            mtime: md.modified().ok(),
        };
        if let Some(old) = prev.books.get(&name) {
            let copied = || index_dir.is_some_and(|r| indexes::existing(r, &old.archive).is_some());
            if old.fingerprint == fp && old.path == path && (old.local.is_some() || !copied()) {
                books.insert(name, old.clone());
                continue;
            }
        }
        match Book::open(name.clone(), path.clone(), fp, index_dir) {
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
    fn counter_with_semicolons_in_mime() {
        let c = parse_counter(
            "application/javascript=29;image/png=1;image/svg+xml; charset=utf-8; \
             profile=\"https://x/SVG/1.0/\"=7;text/html; charset=utf-8=5;text/html=36;video/webm=2;",
        );
        assert_eq!(
            c,
            Counts {
                articles: 41,
                media: 10
            }
        );
        assert_eq!(parse_counter(""), Counts::default());
        assert_eq!(parse_counter("garbage"), Counts::default());
        // The numbers are the file's word: huge ones must not overflow the sum.
        let max = u64::MAX;
        assert_eq!(
            parse_counter(&format!("text/html={max};text/html=1")).articles,
            max
        );
    }

    #[test]
    fn uuid_format() {
        let b: [u8; 16] = std::array::from_fn(|i| i as u8 * 17);
        assert_eq!(format_uuid(b), "00112233-4455-6677-8899-aabbccddeeff");
    }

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

    /// An unreadable folder keeps the last list; an empty one is empty.
    #[test]
    fn unreadable_folder_keeps_the_library() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/climate.zim");
        if !fixture.exists() {
            eprintln!("skipping: {} absent", fixture.display());
            return;
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-libraries")
            .join(format!("scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zim = dir.join("w_en_2026-10.zim");
        if std::fs::hard_link(&fixture, &zim).is_err() {
            std::fs::copy(&fixture, &zim).unwrap();
        }
        let first = scan(&dir, None, &Library::default());
        assert_eq!(first.len(), 1);
        let kept = scan(&dir.join("not-there"), None, &first);
        assert!(kept.get("w_en").is_some(), "books and aliases stay");
        std::fs::remove_file(&zim).unwrap();
        assert_eq!(scan(&dir, None, &kept).len(), 0, "really empty");
        std::fs::remove_dir(&dir).unwrap();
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
