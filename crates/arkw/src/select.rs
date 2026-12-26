//! Query strings with repeated keys, and choosing which books a request is
//! about. Shared by `/search` and the OPDS catalog, which use the same filter
//! vocabulary as kiwix:
//!
//! | catalog (`/catalog/v2/entries`) | search (`/search`)            | meaning                      |
//! |---------------------------------|-------------------------------|------------------------------|
//! | —                               | `books.id=<uuid>` (repeat)    | exactly these books          |
//! | —                               | `books.name=<name>` (repeat), `content=` | exactly these books |
//! | `q=`                            | `books.filter.q=`             | words in title/description   |
//! | `lang=eng,fra`                  | `books.filter.lang=`          | any of these languages       |
//! | `category=`                     | `books.filter.category=`      | `_category:` tag             |
//! | `tag=a;b`                       | `books.filter.tag=`           | has all these tags           |
//! | `notag=a;b`                     | `books.filter.notag=`         | has none of these tags       |
//! | `name=`                         | `books.filter.name=`          | `M/Name` equals              |
//! | `maxsize=`                      | `books.filter.maxsize=`       | file size ≤ bytes            |

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use crate::fts::fold_accents;
use crate::library::{Book, Library};
use crate::routes::AppError;

/// A parsed query string that keeps every `key=value` pair in order, so
/// repeated keys survive (axum's `Query` would keep only one).
#[derive(Debug, Default)]
pub struct Params(Vec<(String, String)>);

impl Params {
    pub fn parse(raw: Option<&str>) -> Params {
        Params(
            form_urlencoded::parse(raw.unwrap_or("").as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        )
    }

    /// First value of `key` with surrounding whitespace removed; empty
    /// values count as absent (`?lang=` means "no language filter").
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .find(|v| !v.is_empty())
    }

    /// Every non-empty value of `key`, in order.
    pub fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    }

    /// A numeric parameter; a malformed number is a 400, not silently ignored.
    pub fn num<T: FromStr>(&self, key: &str) -> Result<Option<T>, AppError> {
        self.get(key)
            .map(|v| {
                v.parse().map_err(|_| {
                    AppError::BadRequest(format!("“{key}” must be a number, got “{v}”."))
                })
            })
            .transpose()
    }

    /// The pairs whose key starts with `prefix` (to carry a book selection
    /// into pager links).
    pub fn with_prefix<'a>(
        &'a self,
        prefixes: &'a [&str],
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0
            .iter()
            .filter(move |(k, _)| prefixes.iter().any(|p| k.starts_with(p)))
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

/// Split a list value on any of `seps`, dropping empty items.
fn list(v: Option<&str>, seps: &[char]) -> Vec<String> {
    v.unwrap_or("")
        .split(seps)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Lowercase + accent-fold, for forgiving `q=` matching.
fn fold(s: &str) -> String {
    fold_accents(&s.to_lowercase())
}

/// A filter over the library's books. All set criteria must hold.
#[derive(Debug, Default)]
pub struct BookFilter {
    /// Folded words; every one must occur in the title, description or name.
    words: Vec<String>,
    langs: Vec<String>,
    categories: Vec<String>,
    tags: Vec<String>,
    notags: Vec<String>,
    name: Option<String>,
    maxsize: Option<u64>,
    /// `key=value` pairs as given, for feed titles ("Filtered Entries (lang=eng)").
    given: Vec<(String, String)>,
}

impl BookFilter {
    /// Read the filter keys, each prefixed by `prefix` (`""` for the catalog,
    /// `"books.filter."` for `/search`).
    pub fn from_params(p: &Params, prefix: &str) -> Result<BookFilter, AppError> {
        let key = |k: &str| format!("{prefix}{k}");
        let mut f = BookFilter {
            words: p
                .get(&key("q"))
                .map(|q| fold(q).split_whitespace().map(String::from).collect())
                .unwrap_or_default(),
            langs: list(p.get(&key("lang")), &[',', ';']),
            categories: list(p.get(&key("category")), &[',', ';']),
            tags: list(p.get(&key("tag")), &[';']),
            notags: list(p.get(&key("notag")), &[';']),
            name: p.get(&key("name")).map(String::from),
            maxsize: p.num(&key("maxsize"))?,
            given: Vec::new(),
        };
        for k in ["q", "lang", "category", "tag", "notag", "name", "maxsize"] {
            if let Some(v) = p.get(&key(k)) {
                f.given.push((k.to_owned(), v.to_owned()));
            }
        }
        Ok(f)
    }

    pub fn is_empty(&self) -> bool {
        self.given.is_empty()
    }

    /// `lang=eng, tag=wikipedia` — what the filter was, for display.
    pub fn describe(&self) -> String {
        self.given
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn matches(&self, b: &Book) -> bool {
        let m = &b.meta;
        if !self.words.is_empty() {
            let hay = fold(&format!(
                "{} {} {}",
                m.title,
                m.description.as_deref().unwrap_or(""),
                m.name.as_deref().unwrap_or(&b.name)
            ));
            if !self.words.iter().all(|w| hay.contains(w.as_str())) {
                return false;
            }
        }
        if !self.langs.is_empty() && !b.languages().any(|l| self.langs.iter().any(|x| x == l)) {
            return false;
        }
        if !self.categories.is_empty()
            && !b
                .category()
                .is_some_and(|c| self.categories.iter().any(|x| x == c))
        {
            return false;
        }
        let has = |t: &String| m.tags.iter().any(|x| x == t);
        if !self.tags.iter().all(has) || self.notags.iter().any(has) {
            return false;
        }
        if let Some(n) = &self.name {
            if m.name.as_deref() != Some(n.as_str()) {
                return false;
            }
        }
        !self.maxsize.is_some_and(|max| b.archive.file_len() > max)
    }

    /// The matching books, in library order.
    pub fn apply(&self, lib: &Library) -> Vec<Arc<Book>> {
        lib.books().filter(|b| self.matches(b)).cloned().collect()
    }
}

/// The books a `/search` request covers.
pub struct Selection {
    pub books: Vec<Arc<Book>>,
    /// What the user narrowed to, for the page heading: a book title or a
    /// filter description. `None` = the whole library.
    pub label: Option<String>,
    /// The selection's own query pairs, re-appended to pager links.
    pub params: Vec<(String, String)>,
}

/// Every book, but only one edition of each: the same Wikipedia with and without
/// pictures has the same `M/Name` and another `M/Flavour`. Searching both takes
/// twice as long to list every page twice. The larger one has everything that
/// the other has.
fn one_edition_each(lib: &Library) -> Vec<Arc<Book>> {
    let key = |b: &Book| b.meta.flavour.as_ref().and(b.meta.name.clone());
    let mut largest: HashMap<String, (u64, &str)> = HashMap::new();
    for b in lib.books() {
        if let Some(k) = key(b) {
            let this = (b.archive.file_len(), b.name.as_str());
            let best = largest.entry(k).or_insert(this);
            *best = this.max(*best);
        }
    }
    lib.books()
        .filter(|b| key(b).map_or(true, |k| largest[&k].1 == b.name))
        .cloned()
        .collect()
}

/// Keys that make up a `/search` book selection.
const SEARCH_SELECT_KEYS: &[&str] = &["books.id", "books.name", "content", "books.filter."];

/// Pick the books for `/search`: explicit `books.id` / `books.name` /
/// `content` (any number, unknown ones are a 404, like kiwix), else the
/// `books.filter.*` filter, else everything (one edition of each book).
pub fn for_search(lib: &Library, p: &Params) -> Result<Selection, AppError> {
    let params: Vec<(String, String)> = p
        .with_prefix(SEARCH_SELECT_KEYS)
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

    let mut books: Vec<Arc<Book>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for id in p.all("books.id") {
        let b = lib
            .by_uuid(id)
            .ok_or_else(|| AppError::NotFound(format!("No book with id “{id}” in the library.")))?;
        names.push(b.title().to_owned());
        books.push(b);
    }
    for name in p.all("books.name").chain(p.all("content")) {
        let b = lib
            .get(name)
            .ok_or_else(|| AppError::NotFound(format!("No book named “{name}” in the library.")))?;
        names.push(b.title().to_owned());
        books.push(b);
    }
    if !books.is_empty() {
        // The same book named twice (by id and by name) is searched once.
        let mut seen = std::collections::HashSet::new();
        books.retain(|b| seen.insert(b.name.clone()));
        names.dedup();
        return Ok(Selection {
            books,
            label: Some(names.join(", ")),
            params,
        });
    }

    let filter = BookFilter::from_params(p, "books.filter.")?;
    if filter.is_empty() {
        return Ok(Selection {
            books: one_edition_each(lib),
            label: None,
            params,
        });
    }
    let books = filter.apply(lib);
    if books.is_empty() {
        return Err(AppError::NotFound(format!(
            "No book matches the filter ({}).",
            filter.describe()
        )));
    }
    Ok(Selection {
        books,
        label: Some(filter.describe()),
        params,
    })
}
