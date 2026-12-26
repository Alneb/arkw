//! Full-text search over the Xapian index embedded in each ZIM
//! (`X/fulltext/xapian`), the way libzim/kiwix query it.
//!
//! * The index is opened **in place** (fd + offset, nothing extracted) the
//!   first time a book is searched, then kept for the book's lifetime.
//! * A Xapian database must not be used from two threads at once, so each
//!   book's [`Fts`] keeps it behind a `Mutex`; searches of *different* books
//!   run in parallel.
//! * Stemming must match how the index was built. Real ZIMs hold either
//!   bare stems (`climat` — modern libzim, zimit) or words plus `Z`-prefixed
//!   stems, and a mismatched query finds nothing. The style is detected once
//!   per index (`xapian_sys::Database::stemming`).
//! * Queries are accent-folded like libzim does (`café` → `cafe`), because
//!   libzim indexes unaccented text.
//! * Snippets: Xapian highlights the query terms inside the article's plain
//!   text, which we extract from the stored HTML ([`html_to_text`]).

use std::fs::File;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use xapian_sys::{Database, Mode, Stemming};
use zim::Archive;

use crate::parallel::{self, AT_ONCE};
use crate::rank::words;
use crate::titles::is_page;

/// Article text fed to the snippet generator is capped: a snippet only needs
/// the neighbourhood of the first matches, and some articles are megabytes.
const SNIPPET_TEXT_CAP: usize = 256 * 1024;
/// Target snippet length in bytes (kiwix shows ~a paragraph).
const SNIPPET_LEN: usize = 300;

/// Books with fewer documents need no `Fts::readers`.
const READERS_FROM: u32 = 20_000;

/// An opened full-text index of one book.
pub struct Fts {
    db: Mutex<Database>,
    /// The same index again, to read several documents at once. Empty for a
    /// small book, whose index is in memory after a few reads.
    /// Opened when first needed: together they take tens of MB.
    readers: Vec<Mutex<Option<Database>>>,
    /// Where the index is, to open them.
    file: File,
    offset: u64,
    /// How queries are stemmed; detected once at open time.
    stemming: Stemming<'static>,
    /// Value slot holding the article title (libzim `valuesmap`: `title:0`).
    /// None also if the paths say the same (`paths_are_titles`).
    title_slot: Option<u32>,
    paths_are_titles: bool,
    /// Value slot holding the article word count (`wordcount:1`).
    wordcount_slot: Option<u32>,
    pub doc_count: u32,
}

/// One search hit, as the index gives it: nothing read from the archive yet.
#[derive(Debug, Clone)]
pub struct Hit {
    /// Entry path *without* namespace (`torrenting`), ready for `content_url`.
    pub path: String,
    /// For ranking, not for display: libzim indexes titles without accents
    /// and in lower case, and an index without titles gets one from the path.
    pub title: String,
    /// Xapian relevance 0–100.
    pub percent: u32,
    /// Its number in the index, for [`Fts::word_counts`].
    pub docid: u32,
}

/// One book's best results.
pub struct Page {
    /// Matches in this book.
    pub total: u32,
    /// Is `total` counted, or Xapian's estimate?
    pub exact: bool,
    pub hits: Vec<Hit>,
}

/// Matches Xapian counts before it starts to estimate the total. Estimates
/// are round and often far off ("about 1000" for 640), so count what is cheap.
const COUNT_EXACTLY: u32 = 1000;

/// Why a book cannot be full-text searched. A missing index is normal (many
/// small ZIMs ship without one); the others are worth a log line.
#[derive(Debug)]
pub enum Unavailable {
    NoIndex,
    /// The index exists but is stored compressed: cannot be opened in place.
    Compressed,
    Open(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NoIndex => write!(f, "no full-text index"),
            Unavailable::Compressed => write!(f, "full-text index is compressed (unsupported)"),
            Unavailable::Open(e) => write!(f, "cannot open full-text index: {e}"),
        }
    }
}

impl Fts {
    /// Open the embedded index of the articles' text.
    pub fn open(archive: &Archive, path: &Path) -> Result<Fts, Unavailable> {
        Self::open_index(archive, path, "fulltext/xapian")
    }

    /// Open the embedded index of the titles alone (libzim's suggestions).
    pub fn open_titles(archive: &Archive, path: &Path) -> Result<Fts, Unavailable> {
        Self::open_index(archive, path, "title/xapian")
    }

    fn open_index(archive: &Archive, path: &Path, name: &str) -> Result<Fts, Unavailable> {
        let entry = archive
            .entry_by_path(b'X', name)
            .ok_or(Unavailable::NoIndex)?;
        let entry = archive
            .resolve(entry)
            .map_err(|e| Unavailable::Open(e.to_string()))?;
        let at = archive
            .direct_access(&entry)
            .map_err(|e| Unavailable::Open(e.to_string()))?
            .ok_or(Unavailable::Compressed)?;
        let file = File::open(path).map_err(|e| Unavailable::Open(e.to_string()))?;
        let db = Database::open_embedded(&file, at.offset)
            .map_err(|e| Unavailable::Open(e.to_string()))?;

        let err = |e: xapian_sys::Error| Unavailable::Open(e.to_string());
        let lang = stemmer_for(&db.metadata("language").map_err(err)?).unwrap_or("");
        let stemming = db.stemming(lang).map_err(err)?;
        let valuesmap = db.metadata("valuesmap").map_err(err)?;
        let doc_count = db.doc_count().map_err(err)?;
        let readers = if doc_count < READERS_FROM { 0 } else { AT_ONCE };
        let paths_are_titles = doc_count >= READERS_FROM && paths_are_titles(archive);
        Ok(Fts {
            doc_count,
            title_slot: value_slot(&valuesmap, "title").filter(|_| !paths_are_titles),
            paths_are_titles,
            wordcount_slot: value_slot(&valuesmap, "wordcount"),
            stemming,
            db: Mutex::new(db),
            readers: (0..readers).map(|_| Mutex::new(None)).collect(),
            file,
            offset: at.offset,
        })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Database> {
        // A poisoned lock only means another search panicked mid-way; the
        // read-only database itself is still consistent.
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `read` for each of these documents, in the same order.
    fn read_docs<T: Send>(&self, ids: &[u32], read: impl Fn(&Database, u32) -> T + Sync) -> Vec<T> {
        if self.readers.is_empty() {
            let db = self.db();
            return ids.iter().map(|id| read(&db, *id)).collect();
        }
        parallel::each(ids.len(), |i| {
            let mut reader = self.readers[i % self.readers.len()]
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if reader.is_none() {
                *reader = Database::open_embedded(&self.file, self.offset).ok();
            }
            match &*reader {
                Some(db) => read(db, ids[i]),
                None => read(&self.db(), ids[i]),
            }
        })
    }

    /// The best `max` matches of `query`. Reads the index only.
    pub fn search(&self, query: &str, mode: Mode, max: u32) -> Result<Page, xapian_sys::Error> {
        let count = if matches!(mode, Mode::Typing | Mode::AllWords) {
            0
        } else {
            COUNT_EXACTLY
        };
        let (total, exact, found) = {
            let mut db = self.db();
            let mset = db.query(&fold_accents(query), self.stemming, mode, 0, max, count)?;
            let found: Vec<_> = (0..mset.len()).map(|i| mset.hit(i)).collect();
            (mset.estimated(), mset.exact(), found)
        };
        let ids: Vec<u32> = found.iter().map(|h| h.docid).collect();
        let docs = self.read_docs(&ids, |db, id| {
            let title = self.title_slot.and_then(|s| db.value(id, s).ok());
            Ok::<_, xapian_sys::Error>((db.data(id)?, title))
        });
        let mut hits = Vec::with_capacity(found.len());
        for (hit, doc) in found.into_iter().zip(docs) {
            let (data, title) = doc?;
            // Document data is the namespaced path (`C/torrenting`); older
            // ZIMs (pre-v6 namespaces) used `A/…`. Strip a one-letter ns.
            let path = strip_namespace(&data).to_owned();
            hits.push(Hit {
                title: title.filter(|t| !t.is_empty()).unwrap_or_else(|| {
                    match self.paths_are_titles {
                        true => path.replace('_', " "),
                        false => title_from_path(&path),
                    }
                }),
                percent: hit.percent.clamp(0, 100) as u32,
                docid: hit.docid,
                path,
            });
        }
        Ok(Page { total, exact, hits })
    }

    /// How many words these documents have. Not part of a [`Hit`]: it is one
    /// more read for each, and few of them are shown.
    pub fn word_counts(&self, docids: &[u32]) -> Vec<Option<u32>> {
        let Some(slot) = self.wordcount_slot else {
            return vec![None; docids.len()];
        };
        self.read_docs(docids, |db, id| {
            db.value(id, slot).ok()?.trim().parse().ok()
        })
    }

    /// Titles with all the words of `query`. The last one may be `unfinished`:
    /// that reads the lists of all words beginning like it, many on a large book.
    pub fn titles(
        &self,
        query: &str,
        unfinished: bool,
        max: u32,
    ) -> Result<Page, xapian_sys::Error> {
        let mode = match unfinished {
            true => Mode::Typing,
            false => Mode::AllWords,
        };
        self.search(query, mode, max)
    }

    /// Highlighted excerpts of `entries` for `query`, each given to `ready` with
    /// its number as soon as it is made: one article read each, so only for what
    /// is shown, and none after `until` (a slow disk).
    pub fn snippets(
        &self,
        archive: &Archive,
        query: &str,
        entries: &[&zim::Entry],
        until: Instant,
        mut ready: impl FnMut(usize, String),
    ) {
        let mut db = self.db();
        // No results asked for (0): only the words matter here.
        let Ok(mset) = db.query(&fold_accents(query), self.stemming, Mode::Mark, 0, 0, 0) else {
            return;
        };
        // Several articles at once: a hard disk is much faster when it can choose
        // the order. Xapian then marks them here, one by one, as they come.
        let next = AtomicUsize::new(0);
        std::thread::scope(|threads| {
            let (tx, texts) = std::sync::mpsc::channel();
            for _ in 0..AT_ONCE.min(entries.len()) {
                let (tx, next) = (tx.clone(), &next);
                threads.spawn(move || {
                    while Instant::now() < until {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(e) = entries.get(i) else { return };
                        archive.prefetch(e);
                        let _ = tx.send((i, article_text(archive, e)));
                    }
                });
            }
            drop(tx);
            for (i, text) in texts {
                let marked = text.and_then(|t| mset.snippet(&t, SNIPPET_LEN).ok());
                if let Some(s) = marked.map(|s| tidy_snippet(&s)).filter(|s| !s.is_empty()) {
                    ready(i, s);
                }
            }
        });
    }

    /// Does any document have this word, in any form the stemmer equates?
    pub fn knows(&self, word: &str) -> bool {
        self.db()
            .query(&fold_accents(word), self.stemming, Mode::AnyWord, 0, 1, 0)
            .is_ok_and(|m| !m.is_empty())
    }

    /// Indexed words that start with `prefix` (see `Database::words`).
    pub fn words(
        &self,
        prefix: &str,
        bytes: RangeInclusive<usize>,
        max: u32,
    ) -> Vec<(String, u32)> {
        self.db().words(prefix, bytes, max).unwrap_or_default()
    }

    /// The stemming in use, for logs.
    pub fn stemming(&self) -> Stemming<'static> {
        self.stemming
    }
}

/// Collapse whitespace runs and drop invisible format characters (zero-width
/// spaces, variation selectors) that article text is full of; Xapian keeps
/// them, and in a one-line excerpt they show up as gaps.
fn tidy_snippet(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{FE00}'..='\u{FE0F}')
        {
            continue;
        }
        if c.is_whitespace() {
            push_space(&mut out);
        } else {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

/// Strip diacritics (`Café Ñandú` → `Cafe Nandu`), as libzim does to both the
/// indexed text and the query: decompose, drop combining marks, recompose.
pub(crate) fn fold_accents(s: &str) -> String {
    s.nfd().filter(|c| !is_combining_mark(*c)).nfc().collect()
}

/// `C/foo/bar` → `foo/bar`; a path without a one-letter namespace is kept.
fn strip_namespace(data: &str) -> &str {
    match data.as_bytes() {
        [ns, b'/', ..] if ns.is_ascii_alphabetic() => &data[2..],
        _ => data,
    }
}

/// `questions/12/Climate_change.html` → `Climate change`.
/// Is every page's path its title, as in a wiki (`Climate_change`)? Then titles
/// need not be read from the index: on a hard disk, half the time of a search.
/// Looks at some pages all over the archive.
fn paths_are_titles(a: &Archive) -> bool {
    const PLACES: u32 = 24;
    let n = a.entry_count();
    let pages: Vec<_> = (1..PLACES)
        .filter_map(|i| {
            let at = (u64::from(n) * u64::from(i) / u64::from(PLACES)) as u32;
            (at..n.min(at + 16))
                .filter_map(|i| a.entry_by_url_index(i).ok())
                .find(|e| is_page(a, e))
        })
        .collect();
    let same = |e: &&zim::Entry| words(&e.title) == words(&e.path);
    // One may differ: a few pages of a wiki set another title.
    pages.len() >= 8 && pages.iter().filter(same).count() + 1 >= pages.len()
}

fn title_from_path(path: &str) -> String {
    let last = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    last.trim_end_matches(".html").replace(['_', '-'], " ")
}

/// Slot number of `name` in a libzim `valuesmap` (`title:0;wordcount:1`).
fn value_slot(valuesmap: &str, name: &str) -> Option<u32> {
    valuesmap
        .split(';')
        .filter_map(|kv| kv.split_once(':'))
        .find(|(k, _)| k.trim() == name)
        .and_then(|(_, v)| v.trim().parse().ok())
}

/// Map the index's `language` (libzim writes ISO 639-3, e.g. `eng`; some
/// tools write 639-1 or 639-2/B) to a Xapian 1.4 stemmer name. `None` for a
/// language Xapian has no stemmer for — then the query is not stemmed, which
/// is still correct, just less forgiving of inflections.
pub fn stemmer_for(lang: &str) -> Option<&'static str> {
    // Xapian 1.4 stemmers, with every code spelling seen in ZIM metadata.
    const TABLE: &[(&str, &[&str])] = &[
        ("arabic", &["ar", "ara"]),
        ("armenian", &["hy", "hye", "arm"]),
        ("basque", &["eu", "eus", "baq"]),
        ("catalan", &["ca", "cat"]),
        ("danish", &["da", "dan"]),
        ("dutch", &["nl", "nld", "dut"]),
        ("english", &["en", "eng"]),
        ("finnish", &["fi", "fin"]),
        ("french", &["fr", "fra", "fre"]),
        ("german", &["de", "deu", "ger"]),
        ("hungarian", &["hu", "hun"]),
        ("indonesian", &["id", "ind"]),
        ("irish", &["ga", "gle"]),
        ("italian", &["it", "ita"]),
        ("lithuanian", &["lt", "lit"]),
        ("nepali", &["ne", "nep"]),
        ("norwegian", &["no", "nb", "nn", "nor", "nob", "nno"]),
        ("portuguese", &["pt", "por"]),
        ("romanian", &["ro", "ron", "rum"]),
        ("russian", &["ru", "rus"]),
        ("spanish", &["es", "spa"]),
        ("swedish", &["sv", "swe"]),
        ("tamil", &["ta", "tam"]),
        ("turkish", &["tr", "tur"]),
    ];
    // Shape-based normalisation: `en_US`, `eng-GB`, `English` all reduce to
    // a lowercase primary subtag, then match by code or by stemmer name.
    let primary = lang
        .split([',', '_', '-'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if primary.is_empty() {
        return None;
    }
    TABLE
        .iter()
        .find(|(name, codes)| *name == primary || codes.contains(&primary.as_str()))
        .map(|(name, _)| *name)
}

/// Plain text of an article, for snippet generation. `None` if unreadable or
/// not HTML/text.
pub fn article_text(archive: &Archive, entry: &zim::Entry) -> Option<String> {
    let entry = archive.resolve(entry.clone()).ok()?;
    let mime = archive.entry_mime(&entry).unwrap_or("");
    if !mime.starts_with("text/") {
        return None;
    }
    let blob = archive.read_blob_once(&entry).ok()?;
    let html = String::from_utf8_lossy(&blob);
    // Infoboxes and link lists repeat the query's words more densely than any
    // sentence does, so excerpts came from there; the title is above the
    // excerpt already. Only if hardly anything is
    // left without them (a page that IS a table) are they used.
    let mut text = html_to_text(&html, &["table", "nav", "footer", "h1"]);
    if text.len() < SNIPPET_LEN {
        text = html_to_text(&html, &[]);
    }
    if text.len() > SNIPPET_TEXT_CAP {
        let mut cut = SNIPPET_TEXT_CAP;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    Some(text)
}

/// The first words of an article: its excerpt when there is no index.
pub fn lead(archive: &Archive, entry: &zim::Entry) -> Option<String> {
    let text = tidy_snippet(&article_text(archive, entry)?);
    let cut = text.char_indices().nth(200).map(|(at, _)| at);
    match cut {
        // At a word, unless the script has no spaces.
        Some(at) => {
            let head = &text[..at];
            Some(format!(
                "{}…",
                head.rsplit_once(' ').map_or(head, |(h, _)| h)
            ))
        }
        None => (!text.is_empty()).then_some(text),
    }
}

/// Visible text of an HTML document: tags dropped, `<head>`, `<script>`,
/// `<style>` and `<noscript>` bodies skipped, common entities decoded,
/// whitespace collapsed. Not a full HTML parser — it only has to give Xapian
/// the same words the indexer saw, well enough to place a snippet. `also` names
/// further elements to leave out.
pub fn html_to_text(html: &str, also: &[&str]) -> String {
    /// Elements whose *content* is not visible text.
    const SKIP: &[&str] = &["head", "script", "style", "noscript", "template"];
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        push_text(&mut out, &rest[..lt]);
        let tag_and_after = &rest[lt + 1..];
        // Comments may contain '>' — skip to "-->".
        if let Some(c) = tag_and_after.strip_prefix("!--") {
            rest = c.find("-->").map_or("", |e| &c[e + 3..]);
            continue;
        }
        let Some(gt) = tag_and_after.find('>') else {
            rest = "";
            break;
        };
        let tag = &tag_and_after[..gt];
        rest = &tag_and_after[gt + 1..];
        let closing = tag.starts_with('/');
        let name_part = tag.trim_start_matches('/');
        let name_end = name_part
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(name_part.len());
        let name = name_part[..name_end].to_ascii_lowercase();
        if !closing && !tag.ends_with('/') && SKIP.contains(&name.as_str()) {
            // Straight to the end tag: a script is not markup, and a `<` in it
            // (`if (a<b)`) would swallow everything up to some later `>`.
            rest = find_end_tag(rest, &name).map_or("", |at| &rest[at..]);
        } else if !closing && also.contains(&name.as_str()) {
            push_space(&mut out);
            rest = after_element(rest, &name);
        } else if is_block(&name) {
            push_space(&mut out);
        }
    }
    push_text(&mut out, rest);
    out.trim().to_owned()
}

/// Byte offset of `</name` in `html`, in any letter case.
fn find_end_tag(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</")
        .map(|(at, _)| at)
        .find(|at| starts_with_tag(&html.as_bytes()[at + 2..], name))
}

/// What follows the element `name`, whose start tag was just read. Elements of
/// that name inside it are part of it (tables in tables).
fn after_element<'a>(html: &'a str, name: &str) -> &'a str {
    let mut depth = 1;
    let mut at = 0;
    while let Some(lt) = html[at..].find('<') {
        at += lt + 1;
        let tag = &html[at..];
        let closing = tag.starts_with('/');
        if starts_with_tag(&tag.as_bytes()[usize::from(closing)..], name) {
            depth = if closing { depth - 1 } else { depth + 1 };
            if depth == 0 {
                return tag.find('>').map_or("", |gt| &tag[gt + 1..]);
            }
        }
    }
    ""
}

/// Does `tag` (after `<` or `</`) open with `name`, in any letter case?
fn starts_with_tag(tag: &[u8], name: &str) -> bool {
    tag.get(..name.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()))
        // `head` is not `header`.
        && !tag.get(name.len()).is_some_and(u8::is_ascii_alphanumeric)
}

/// Block-level tags separate words (`<p>a</p><p>b</p>` is "a b", not "ab").
fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "br"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "td"
            | "th"
            | "table"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "blockquote"
            | "pre"
            | "dd"
            | "dt"
            | "figcaption"
    )
}

/// Append a text run: decode entities, collapse whitespace into single spaces.
fn push_text(out: &mut String, raw: &str) {
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let c = if c == '&' {
            match decode_entity(&raw[i..]) {
                Some((ch, len)) => {
                    // Skip the rest of the entity.
                    while chars.peek().is_some_and(|(j, _)| *j < i + len) {
                        chars.next();
                    }
                    ch
                }
                None => '&',
            }
        } else {
            c
        };
        if c.is_whitespace() {
            push_space(out);
        } else {
            out.push(c);
        }
    }
}

/// Separate words with one space, never leading or doubled.
fn push_space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
}

/// Decode the entity at the start of `s` (`&amp;`, `&#233;`, `&#xE9;`).
/// Returns the character and the entity's byte length.
fn decode_entity(s: &str) -> Option<(char, usize)> {
    // Bytes, not `s[..12]`: that can cut a multi-byte character, and panics.
    let end = s.bytes().take(12).position(|b| b == b';')?;
    let body = &s[1..end];
    let ch = if let Some(num) = body.strip_prefix('#') {
        let n = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        char::from_u32(n)?
    } else {
        match body {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => ' ',
            "ndash" => '–',
            "mdash" => '—',
            "hellip" => '…',
            _ => return None,
        }
    };
    Some((ch, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stemmer_codes() {
        assert_eq!(stemmer_for("eng"), Some("english"));
        assert_eq!(stemmer_for("en"), Some("english"));
        assert_eq!(stemmer_for("fra,eng"), Some("french"));
        assert_eq!(stemmer_for("pt_BR"), Some("portuguese"));
        assert_eq!(stemmer_for("Spanish"), Some("spanish"));
        assert_eq!(stemmer_for("zho"), None);
        assert_eq!(stemmer_for(""), None);
    }

    #[test]
    fn accents_folded() {
        assert_eq!(fold_accents("Café Ñandú über"), "Cafe Nandu uber");
        assert_eq!(fold_accents("日本語"), "日本語");
    }

    #[test]
    fn valuesmap_slots() {
        let m = "title:0;wordcount:1;geo.position:2";
        assert_eq!(value_slot(m, "title"), Some(0));
        assert_eq!(value_slot(m, "wordcount"), Some(1));
        assert_eq!(value_slot(m, "nope"), None);
        assert_eq!(value_slot("", "title"), None);
    }

    #[test]
    fn snippets_tidied() {
        assert_eq!(tidy_snippet("a  /\u{200B}   b\u{FE0F}\n c "), "a / b c");
    }

    #[test]
    fn namespaces_stripped() {
        assert_eq!(strip_namespace("C/torrenting"), "torrenting");
        assert_eq!(strip_namespace("A/Foo/Bar"), "Foo/Bar");
        assert_eq!(strip_namespace("plain"), "plain");
        assert_eq!(strip_namespace("ab/c"), "ab/c");
    }

    #[test]
    fn html_text_extraction() {
        let html = "<html><head><title>T</title><style>p{}</style></head>\
                    <body><p>Caf&eacute; &amp; b&#233;b&#xE9;</p><p>two</p>\
                    <!-- a > comment --><script>var x = '<p>';</script>\
                    <b>bold</b>&nbsp;end</body></html>";
        // Unknown entities are left as-is (`&eacute;`), known ones decoded.
        assert_eq!(html_to_text(html, &[]), "Caf&eacute; & bébé two bold end");
        // A bare `&` before multi-byte text (byte 12 is inside a character).
        assert_eq!(html_to_text("Кирилл & абвгдеж", &[]), "Кирилл & абвгдеж");
        assert_eq!(html_to_text("&абвгдеж", &[]), "&абвгдеж");
        // `<` inside a script, and an upper-case end tag.
        assert_eq!(
            html_to_text("a<script>if(x<y){z()}</SCRIPT> b<style>p{}", &[]),
            "a b"
        );
    }

    #[test]
    fn snippets_skip_tables() {
        let html = "<p>a</p><table><tr><td>x<TABLE><td>y</TABLE>z</table >b<nav>n</nav> c";
        assert_eq!(html_to_text(html, &["table", "nav"]), "a b c");
        assert_eq!(html_to_text("a<table>never closed", &["table"]), "a");
        assert_eq!(
            title_from_path("questions/1/how-to_boil.html"),
            "how to boil"
        );
    }
}
