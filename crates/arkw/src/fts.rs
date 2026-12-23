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
use std::sync::Mutex;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use xapian_sys::{Database, Stemming};
use zim::Archive;

/// Article text fed to the snippet generator is capped: a snippet only needs
/// the neighbourhood of the first matches, and some articles are megabytes.
const SNIPPET_TEXT_CAP: usize = 256 * 1024;
/// Target snippet length in bytes (kiwix shows ~a paragraph).
const SNIPPET_LEN: usize = 300;

/// An opened full-text index of one book.
pub struct Fts {
    db: Mutex<Database>,
    /// How queries are stemmed; detected once at open time.
    stemming: Stemming<'static>,
    /// Value slot holding the article title (libzim `valuesmap`: `title:0`).
    title_slot: Option<u32>,
    /// Value slot holding the article word count (`wordcount:1`).
    wordcount_slot: Option<u32>,
    pub doc_count: u32,
}

/// One search hit, before or after snippet generation.
#[derive(Debug, Clone)]
pub struct Hit {
    /// Entry path *without* namespace (`torrenting`), ready for `content_url`.
    pub path: String,
    pub title: String,
    /// Xapian relevance 0–100.
    pub percent: i32,
    pub word_count: Option<u32>,
    /// Plain-text snippet with `xapian_sys::MATCH_START/END` markers around
    /// matched terms. NOT HTML-safe: escape, then swap the markers.
    pub snippet: Option<String>,
}

/// One page of a single book's results.
pub struct Page {
    /// Xapian's estimate of all matches in this book.
    pub estimated: u32,
    pub hits: Vec<Hit>,
}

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
    /// Locate and open the embedded index of `archive` (stored at `path`).
    pub fn open(archive: &Archive, path: &std::path::Path) -> Result<Fts, Unavailable> {
        let entry = archive
            .entry_by_path(b'X', "fulltext/xapian")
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
        Ok(Fts {
            doc_count: db.doc_count().map_err(err)?,
            title_slot: value_slot(&valuesmap, "title"),
            wordcount_slot: value_slot(&valuesmap, "wordcount"),
            stemming,
            db: Mutex::new(db),
        })
    }

    /// Run `query` and return ranks `[first, first + max)`. With
    /// `snippets`, each hit's article is read and a highlighted excerpt made
    /// (costs one cluster read per hit — only do it for the page shown).
    pub fn search(
        &self,
        archive: &Archive,
        query: &str,
        first: u32,
        max: u32,
        snippets: bool,
    ) -> Result<Page, xapian_sys::Error> {
        // A poisoned lock only means another search panicked mid-way; the
        // read-only database itself is still consistent.
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mset = db.search(&fold_accents(query), self.stemming, first, max)?;
        let mut hits = Vec::with_capacity(mset.len() as usize);
        for i in 0..mset.len() {
            let raw = mset.hit(i)?;
            // Document data is the namespaced path (`C/torrenting`); older
            // ZIMs (pre-v6 namespaces) used `A/…`. Strip a one-letter ns.
            let path = strip_namespace(&raw.data).to_owned();
            let entry = archive.entry_by_path(b'C', &path).or_else(|| {
                // Old-namespace archives.
                archive.entry_by_path(b'A', &path)
            });
            let stored_title = self
                .title_slot
                .and_then(|s| mset.value(i, s).ok())
                .filter(|t| !t.is_empty());
            let title = stored_title
                .or_else(|| entry.as_ref().map(|e| e.title.clone()))
                .unwrap_or_else(|| path.clone());
            let word_count = self
                .wordcount_slot
                .and_then(|s| mset.value(i, s).ok())
                .and_then(|v| v.trim().parse().ok());
            let snippet = match (&entry, snippets) {
                (Some(e), true) => article_text(archive, e)
                    .and_then(|text| mset.snippet(&text, SNIPPET_LEN).ok())
                    .map(|s| tidy_snippet(&s))
                    .filter(|s| !s.trim().is_empty()),
                _ => None,
            };
            hits.push(Hit {
                path,
                title,
                percent: raw.percent,
                word_count,
                snippet,
            });
        }
        Ok(Page {
            estimated: mset.estimated(),
            hits,
        })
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
fn article_text(archive: &Archive, entry: &zim::Entry) -> Option<String> {
    let entry = archive.resolve(entry.clone()).ok()?;
    let mime = archive.entry_mime(&entry).unwrap_or("");
    if !mime.starts_with("text/") {
        return None;
    }
    let blob = archive.read_blob(&entry).ok()?;
    let mut text = html_to_text(&String::from_utf8_lossy(&blob));
    if text.len() > SNIPPET_TEXT_CAP {
        let mut cut = SNIPPET_TEXT_CAP;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    Some(text)
}

/// Visible text of an HTML document: tags dropped, `<head>`, `<script>`,
/// `<style>` and `<noscript>` bodies skipped, common entities decoded,
/// whitespace collapsed. Not a full HTML parser — it only has to give Xapian
/// the same words the indexer saw, well enough to place a snippet.
pub fn html_to_text(html: &str) -> String {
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
        } else if is_block(&name) {
            push_space(&mut out);
        }
    }
    push_text(&mut out, rest);
    out.trim().to_owned()
}

/// Byte offset of `</name` in `html`, in any letter case.
fn find_end_tag(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</").map(|(at, _)| at).find(|at| {
        let after = &html.as_bytes()[at + 2..];
        after
            .get(..name.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()))
            // `</head` is not `</header`.
            && !after.get(name.len()).is_some_and(u8::is_ascii_alphanumeric)
    })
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
        assert_eq!(html_to_text(html), "Caf&eacute; & bébé two bold end");
        // A bare `&` before multi-byte text (byte 12 is inside a character).
        assert_eq!(html_to_text("Кирилл & абвгдеж"), "Кирилл & абвгдеж");
        assert_eq!(html_to_text("&абвгдеж"), "&абвгдеж");
        // `<` inside a script, and an upper-case end tag.
        assert_eq!(
            html_to_text("a<script>if(x<y){z()}</SCRIPT> b<style>p{}"),
            "a b"
        );
    }
}
