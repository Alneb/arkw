//! The OPDS catalog: the library as Atom feeds, in kiwix-serve's shape, so
//! OPDS readers and kiwix clients (Kiwix desktop/Android "remote library",
//! scripts that poll `/catalog/v2/entries`) can browse arkw.
//!
//! | route                                   | feed                                         |
//! |-----------------------------------------|----------------------------------------------|
//! | `/catalog/v2/root.xml`                  | navigation root                              |
//! | `/catalog/v2/entries?…`                 | acquisition feed, full entries (filterable)  |
//! | `/catalog/v2/partial_entries?…`         | same, entries reduced to id/title/link       |
//! | `/catalog/v2/entry/{uuid}`              | one full entry                               |
//! | `/catalog/v2/categories`, `/languages`  | navigation feeds, one entry per value        |
//! | `/catalog/v2/illustration/{uuid}/?size=48` | the book's 48×48 PNG                      |
//! | `/catalog/v2/searchdescription.xml`     | OpenSearch description of `entries`          |
//! | `/catalog/root.xml`, `/catalog/search`, `/catalog/searchdescription.xml` | OPDS v1 (legacy kiwix) |
//!
//! Filters (`q`, `lang`, `category`, `tag`, `notag`, `name`, `maxsize`) are
//! `select::BookFilter`; paging is `start` (0-based) + `count` (default 10,
//! `0` = all), as kiwix.
//!
//! Not emitted: the `acquisition/open-access` download link. kiwix-serve only
//! has one when a `library.xml` names a download URL; serving a plain
//! directory (what arkw does) it has none either.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::library::Book;
use crate::routes::{book_url, AppError, AppResult, AppState};
use crate::select::{BookFilter, Params};
use crate::xml::{self, Xml};

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const ACQUISITION: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";
const NAVIGATION: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const ENTRY: &str = "application/atom+xml;type=entry;profile=opds-catalog";
const ROOT: &str = "/catalog/v2/root.xml";

/// kiwix's default page size for catalog feeds.
const COUNT_DEFAULT: usize = 10;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/catalog/v2/root.xml", get(root))
        .route("/catalog/v2/entries", get(entries))
        .route("/catalog/v2/partial_entries", get(partial_entries))
        .route("/catalog/v2/entry/{uuid}", get(entry))
        .route("/catalog/v2/categories", get(categories))
        .route("/catalog/v2/languages", get(languages))
        .route("/catalog/v2/illustration/{uuid}", get(illustration))
        .route("/catalog/v2/illustration/{uuid}/", get(illustration))
        .route(
            "/catalog/v2/searchdescription.xml",
            get(search_description_v2),
        )
        .route("/catalog/root.xml", get(v1_root))
        .route("/catalog/search", get(v1_search))
        .route("/catalog/searchdescription.xml", get(search_description_v1))
}

/// Which way a feed lists its books.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    /// Everything kiwix puts in an entry.
    Full,
    /// id, title, updated and a link to the full entry.
    Partial,
}

fn atom(content_type: &'static str, body: String) -> Response {
    (
        [(
            header::CONTENT_TYPE,
            format!("{content_type};charset=utf-8"),
        )],
        body,
    )
        .into_response()
}

/// `2024-06-18` → `2024-06-18T00:00:00Z` (Atom wants a full timestamp).
fn book_updated(b: &Book) -> String {
    match b.meta.date.as_deref() {
        Some(d) if d.len() == 10 => format!("{d}T00:00:00Z"),
        _ => xml::now(),
    }
}

/// Open a `<feed>` with the namespaces every kiwix feed declares, plus its
/// id, self/start links and title.
fn feed_head(x: &mut Xml, id: &str, self_href: &str, self_type: &str, title: &str) {
    x.open(
        "feed",
        &[
            ("xmlns", ATOM_NS),
            ("xmlns:dc", "http://purl.org/dc/terms/"),
            ("xmlns:opds", "https://specs.opds.io/opds-1.2"),
            ("xmlns:opensearch", "http://a9.com/-/spec/opensearch/1.1/"),
            ("xmlns:thr", "http://purl.org/syndication/thread/1.0"),
        ],
    )
    .text("id", &[], id)
    .empty(
        "link",
        &[("rel", "self"), ("href", self_href), ("type", self_type)],
    )
    .empty(
        "link",
        &[("rel", "start"), ("href", ROOT), ("type", NAVIGATION)],
    )
    .text("title", &[], title)
    .text("updated", &[], &xml::now());
}

fn write_entry(x: &mut Xml, b: &Book, kind: EntryKind) {
    let m = &b.meta;
    x.open("entry", &[])
        .text("id", &[], &format!("urn:uuid:{}", b.uuid))
        .text("title", &[], &m.title)
        .text("updated", &[], &book_updated(b));
    if kind == EntryKind::Partial {
        x.empty(
            "link",
            &[
                ("rel", "alternate"),
                ("href", &format!("/catalog/v2/entry/{}", b.uuid)),
                ("type", ENTRY),
            ],
        )
        .close();
        return;
    }
    x.text("summary", &[], m.description.as_deref().unwrap_or(""))
        .text("language", &[], m.language.as_deref().unwrap_or(""))
        .text("name", &[], m.name.as_deref().unwrap_or(&b.name))
        .text("flavour", &[], m.flavour.as_deref().unwrap_or(""))
        .text("category", &[], b.category().unwrap_or(""))
        .text("tags", &[], &m.tags.join(";"))
        .text("articleCount", &[], &m.article_count.to_string())
        .text("mediaCount", &[], &m.media_count.to_string());
    if m.illustration.is_some() {
        x.empty(
            "link",
            &[
                ("rel", "http://opds-spec.org/image/thumbnail"),
                (
                    "href",
                    &format!("/catalog/v2/illustration/{}/?size=48", b.uuid),
                ),
                ("type", "image/png;width=48;height=48;scale=1"),
            ],
        );
    }
    x.empty(
        "link",
        &[
            ("type", "text/html"),
            ("href", &book_url("content", &b.name)),
        ],
    )
    .open("author", &[])
    .text("name", &[], m.creator.as_deref().unwrap_or(""))
    .close()
    .open("publisher", &[])
    .text("name", &[], m.publisher.as_deref().unwrap_or(""))
    .close()
    .text("dc:issued", &[], &book_updated(b))
    .close();
}

/// A filtered, paged acquisition feed. Shared by v2 `entries` /
/// `partial_entries` and v1 `search` / `root.xml`.
fn acquisition_feed(
    state: &AppState,
    p: &Params,
    self_path: &str,
    kind: EntryKind,
    paged: bool,
) -> AppResult<Response> {
    let lib = state.lib.load();
    let filter = BookFilter::from_params(p, "")?;
    let books = filter.apply(&lib);
    let total = books.len();
    let start = p.num::<usize>("start")?.unwrap_or(0);
    let count = match p.num::<usize>("count")? {
        _ if !paged => total,
        Some(0) => total,
        Some(n) => n,
        None => COUNT_DEFAULT,
    };
    let page: Vec<&Arc<Book>> = books.iter().skip(start).take(count).collect();

    let title = if filter.is_empty() {
        "All Entries".to_owned()
    } else {
        format!("Filtered Entries ({})", filter.describe())
    };
    let mut x = Xml::new();
    // The feed id must be stable for the same query, and differ between
    // queries: derive it from the path and the filter.
    let id = format!("urn:arkw:catalog:{self_path}?{}", filter.describe());
    feed_head(&mut x, &id, self_path, ACQUISITION, &title);
    x.text("totalResults", &[], &total.to_string())
        .text("startIndex", &[], &start.to_string())
        .text("itemsPerPage", &[], &page.len().to_string());
    for b in page {
        write_entry(&mut x, b, kind);
    }
    x.close();
    Ok(atom(ACQUISITION, x.finish()))
}

async fn entries(State(s): State<AppState>, RawQuery(q): RawQuery) -> AppResult<Response> {
    let p = Params::parse(q.as_deref());
    acquisition_feed(&s, &p, "/catalog/v2/entries", EntryKind::Full, true)
}

async fn partial_entries(State(s): State<AppState>, RawQuery(q): RawQuery) -> AppResult<Response> {
    let p = Params::parse(q.as_deref());
    acquisition_feed(
        &s,
        &p,
        "/catalog/v2/partial_entries",
        EntryKind::Partial,
        true,
    )
}

async fn v1_search(State(s): State<AppState>, RawQuery(q): RawQuery) -> AppResult<Response> {
    let p = Params::parse(q.as_deref());
    acquisition_feed(&s, &p, "/catalog/search", EntryKind::Full, true)
}

/// v1 root: every book, unpaged (what old kiwix clients expect).
async fn v1_root(State(s): State<AppState>) -> AppResult<Response> {
    acquisition_feed(
        &s,
        &Params::default(),
        "/catalog/root.xml",
        EntryKind::Full,
        false,
    )
}

fn book_by_uuid(state: &AppState, uuid: &str) -> AppResult<Arc<Book>> {
    state
        .lib
        .load()
        .by_uuid(uuid)
        .ok_or_else(|| AppError::NotFound(format!("No book with id “{uuid}” in the library.")))
}

async fn entry(State(s): State<AppState>, Path(uuid): Path<String>) -> AppResult<Response> {
    let b = book_by_uuid(&s, &uuid)?;
    let mut x = Xml::new();
    // A standalone entry document still needs the namespaces on its root.
    let mut doc = String::new();
    write_entry(&mut x, &b, EntryKind::Full);
    let body = x.finish();
    for line in body.lines() {
        if line.starts_with("<entry>") {
            doc.push_str(&format!(
                "<entry xmlns=\"{ATOM_NS}\" xmlns:dc=\"http://purl.org/dc/terms/\" xmlns:opds=\"https://specs.opds.io/opds-1.2\">\n"
            ));
        } else {
            doc.push_str(line);
            doc.push('\n');
        }
    }
    Ok(atom(ENTRY, doc))
}

async fn root() -> Response {
    let mut x = Xml::new();
    feed_head(
        &mut x,
        "urn:arkw:catalog:root",
        ROOT,
        NAVIGATION,
        "OPDS Catalog Root",
    );
    x.empty(
        "link",
        &[
            ("rel", "search"),
            ("type", "application/opensearchdescription+xml"),
            ("href", "/catalog/v2/searchdescription.xml"),
        ],
    );
    let now = xml::now();
    for (id, title, href, ty, what) in [
        (
            "entries",
            "All entries",
            "/catalog/v2/entries",
            ACQUISITION,
            "All entries from this catalog.",
        ),
        (
            "partial_entries",
            "All entries (partial)",
            "/catalog/v2/partial_entries",
            ACQUISITION,
            "All entries from this catalog in partial format.",
        ),
        (
            "categories",
            "List of categories",
            "/catalog/v2/categories",
            NAVIGATION,
            "List of all categories in this catalog.",
        ),
        (
            "languages",
            "List of languages",
            "/catalog/v2/languages",
            NAVIGATION,
            "List of all languages in this catalog.",
        ),
    ] {
        x.open("entry", &[])
            .text("title", &[], title)
            .empty(
                "link",
                &[("rel", "subsection"), ("href", href), ("type", ty)],
            )
            .text("updated", &[], &now)
            .text("id", &[], &format!("urn:arkw:catalog:{id}"))
            .text("content", &[("type", "text")], what)
            .close();
    }
    x.close();
    atom(NAVIGATION, x.finish())
}

/// One navigation entry per distinct value (category or language), each
/// linking to `entries?{key}={value}`, with the number of books.
fn facet_feed(state: &AppState, key: &str, self_path: &str, title: &str) -> Response {
    let lib = state.lib.load();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for b in lib.books() {
        let values: Vec<&str> = match key {
            "category" => b.category().into_iter().collect(),
            _ => b.languages().collect(),
        };
        for v in values {
            *counts.entry(v.to_owned()).or_default() += 1;
        }
    }
    let mut x = Xml::new();
    feed_head(
        &mut x,
        &format!("urn:arkw:catalog:{key}"),
        self_path,
        NAVIGATION,
        title,
    );
    let now = xml::now();
    for (v, n) in counts {
        let href = format!(
            "/catalog/v2/entries?{key}={}",
            form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
        );
        x.open("entry", &[]).text("title", &[], &v);
        if key == "lang" {
            x.text("dc:language", &[], &v);
        }
        x.text("thr:count", &[], &n.to_string())
            .empty(
                "link",
                &[
                    ("rel", "subsection"),
                    ("href", &href),
                    ("type", ACQUISITION),
                    ("thr:count", &n.to_string()),
                ],
            )
            .text("updated", &[], &now)
            .text("id", &[], &format!("urn:arkw:catalog:{key}:{v}"))
            .text(
                "content",
                &[("type", "text")],
                &format!("All entries with {key} “{v}”."),
            )
            .close();
    }
    x.close();
    atom(NAVIGATION, x.finish())
}

async fn categories(State(s): State<AppState>) -> Response {
    facet_feed(
        &s,
        "category",
        "/catalog/v2/categories",
        "List of categories",
    )
}

async fn languages(State(s): State<AppState>) -> Response {
    facet_feed(&s, "lang", "/catalog/v2/languages", "List of languages")
}

/// Only the 48×48 illustration is kept in memory (it is what every kiwix
/// client asks for); another `size` is a 404.
async fn illustration(
    State(s): State<AppState>,
    Path(uuid): Path<String>,
    RawQuery(q): RawQuery,
) -> AppResult<Response> {
    let p = Params::parse(q.as_deref());
    if p.num::<u32>("size")?.is_some_and(|n| n != 48) {
        return Err(AppError::NotFound(
            "Only the 48×48 illustration is available.".into(),
        ));
    }
    let b = book_by_uuid(&s, &uuid)?;
    let png = b
        .meta
        .illustration
        .clone()
        .ok_or_else(|| AppError::NotFound("No illustration.".into()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        png,
    )
        .into_response())
}

fn search_description(feed: &str) -> Response {
    let mut x = Xml::new();
    x.open(
        "OpenSearchDescription",
        &[("xmlns", "http://a9.com/-/spec/opensearch/1.1/")],
    )
    .text("ShortName", &[], "Zim catalog search")
    .text("Description", &[], "Search zim files in the catalog.")
    .empty(
        "Url",
        &[
            ("type", ACQUISITION),
            ("xmlns:atom", ATOM_NS),
            ("xmlns:k", "http://kiwix.org/opensearchextension/1.0"),
            ("indexOffset", "0"),
            (
                "template",
                &format!(
                    "{feed}?q={{searchTerms?}}&lang={{language?}}&name={{k:name?}}&tag={{k:tag?}}&notag={{k:notag?}}&maxsize={{k:maxsize?}}&count={{count?}}&start={{startIndex?}}"
                ),
            ),
        ],
    )
    .close();
    (
        [(
            header::CONTENT_TYPE,
            "application/opensearchdescription+xml; charset=utf-8",
        )],
        x.finish(),
    )
        .into_response()
}

async fn search_description_v2() -> Response {
    search_description("/catalog/v2/entries")
}

async fn search_description_v1() -> Response {
    search_description("/catalog/search")
}
