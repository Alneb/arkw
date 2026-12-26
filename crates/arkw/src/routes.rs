//! HTTP surface. URL scheme is kiwix-compatible so existing links, bookmarks and
//! dashboards that link into kiwix keep working (see `docs/memory/parity-scope.md`):
//!
//! | route                                   | what                                     |
//! |-----------------------------------------|------------------------------------------|
//! | `/`                                     | library page                             |
//! | `/content/{book}`, `/content/{book}/`   | 302 → the book's main page               |
//! | `/content/{book}/{*path}`               | an entry, with its stored MIME type; a browser's top-level load of an HTML page 303s to the viewer |
//! | `/viewer/{book}[/{*path}]`              | arkw's bar + the book page in a frame    |
//! | `/viewer#book/path`                     | kiwix's viewer address → `/viewer/book/path` |
//! | `/raw/{book}/content/{*path}`, `/raw/{book}/meta/{name}` | stored bytes / one metadata value (kiwix) |
//! | `/catch/external?source=`               | "not in the archive — open ↗" (kiwix)    |
//! | `/nojs`                                 | → `/` (the library already needs no JS)  |
//! | `/random?content={book}`                | 302 → a random article                   |
//! | `/suggest?content={book}&term=&count=`  | JSON title suggestions (kiwix shape)     |
//! | `/search?pattern=&books.name=&start=&pageLength=&format=` | full-text search (Xapian), title fallback; `format=xml` = OpenSearch RSS |
//! | `/search/searchdescription.xml`         | OpenSearch description of `/search`      |
//! | `/catalog/…`                            | OPDS catalog (`catalog.rs`)              |
//! | `/healthz`                              | liveness + book count                    |
//! | `/_arkw/…`                              | arkw's own assets (CSS, illustrations)   |
//! | `/_arkw/theme?set=&back=`               | remember light/dark/auto (cookie), go back |
//!
//! `{book}` is the file stem or its date-less alias (`library::date_alias`).
//! Blocking work (mmap page faults, cluster decompression) runs on
//! `spawn_blocking` so a cold read of a 127 GB archive never stalls the runtime.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use zim::Entry;

use crate::library::{Book, LibraryHandle};
use crate::search::{self, SearchResults, PAGE_LEN_DEFAULT, PAGE_LEN_MAX, PAGE_START_MAX};
use crate::select::{self, Params};
use crate::theme::{self, Theme};
use crate::{catalog, opensearch, titles, views};

#[derive(Clone)]
pub struct AppState {
    pub lib: LibraryHandle,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/healthz", get(healthz))
        .route("/content/{book}", get(book_root))
        .route("/content/{book}/", get(book_root))
        .route("/content/{book}/{*path}", get(content))
        .route("/viewer", get(viewer_hash))
        .route("/viewer/{book}", get(viewer))
        .route("/viewer/{book}/", get(viewer))
        .route("/viewer/{book}/{*path}", get(viewer_path))
        .route("/raw/{book}/content/{*path}", get(raw_content))
        .route("/raw/{book}/meta/{name}", get(raw_meta))
        .route("/catch/external", get(catch_external))
        .route("/nojs", get(|| async { Redirect::to("/") }))
        .route("/random", get(random))
        .route("/suggest", get(suggest))
        .route("/search", get(search_page))
        .route(
            "/search/searchdescription.xml",
            get(opensearch::description),
        )
        .merge(catalog::router())
        .route("/_arkw/style.css", get(style_css))
        .route("/_arkw/viewer.js", get(|| async { js(views::VIEWER_JS) }))
        .route("/_arkw/book.js", get(|| async { js(views::BOOK_JS) }))
        .route("/_arkw/home.js", get(|| async { js(views::HOME_JS) }))
        .route("/_arkw/forward.js", get(|| async { js(views::FORWARD_JS) }))
        .route("/_arkw/suggest.js", get(|| async { js(views::SUGGEST_JS) }))
        .route("/_arkw/favicon.svg", get(favicon))
        .route("/favicon.ico", get(favicon))
        .route("/_arkw/illustration/{book}", get(illustration))
        .route("/_arkw/theme", get(theme::set))
        .fallback(|| async { AppError::NotFound("No such page.".into()) })
        .with_state(state)
        // Outermost: every page (errors included) renders with the reader's
        // theme and knows its own URL for the theme switch.
        .layer(axum::middleware::from_fn(theme::capture))
        .layer(axum::middleware::from_fn(security_headers))
}

/// arkw's own scripts, as files (the CSP allows no inline script).
fn js(body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        body,
    )
}

/// The policy for arkw's OWN pages: everything from arkw itself, no inline
/// script, images may be `data:`; the only frame is the viewer's book
/// (same origin); nobody else may frame arkw (clickjacking); forms only post
/// back to arkw. No inline script or style anywhere in arkw's pages (the
/// viewer's scripts are files under `/_arkw/`), so neither needs 'unsafe-inline'.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; frame-src 'self'; frame-ancestors 'self'; base-uri 'none'; \
form-action 'self'; object-src 'none'";

/// Security headers, set in one place. Every response: no Referer leaves for
/// other sites (a click from a book to the web doesn't reveal what you read;
/// arkw's own same-origin Referer checks keep working), and no MIME sniffing.
/// arkw's own pages also get the CSP and may only be framed by arkw. Book
/// content (`/content/`, `/raw/`) is arbitrary HTML that must run as its
/// authors wrote it, so it gets no CSP.
async fn security_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let book_content = {
        let p = req.uri().path();
        p.starts_with("/content/") || p.starts_with("/raw/")
    };
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if !book_content {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
        h.insert(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("SAMEORIGIN"),
        );
    }
    resp
}

// ── denial-of-service limits ───────────────────────────────────────────────

/// Longest search pattern / suggestion term accepted, in characters. Real
/// queries are short; this bounds the work handed to Xapian's C++ parser.
const MAX_QUERY_CHARS: usize = 256;

/// Reject an over-long query before it reaches Xapian.
fn check_query_len(q: &str) -> AppResult<()> {
    if q.chars().count() > MAX_QUERY_CHARS {
        return Err(AppError::BadRequest(format!(
            "The search is too long (over {MAX_QUERY_CHARS} characters)."
        )));
    }
    Ok(())
}

/// Searches running at once: one per CPU (they are CPU-bound in Xapian).
/// Extra ones wait up to `SEARCH_WAIT`, then get 503 — so a flood of searches
/// can't starve pages and media, which use the separate read limit.
static SEARCH_SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
const SEARCH_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

async fn search_permit() -> AppResult<tokio::sync::SemaphorePermit<'static>> {
    let slots = SEARCH_SLOTS.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(2, |n| n.get());
        tokio::sync::Semaphore::new(n.max(2))
    });
    match tokio::time::timeout(SEARCH_WAIT, slots.acquire()).await {
        Ok(Ok(p)) => Ok(p),
        _ => Err(AppError::Busy),
    }
}

// ── errors ─────────────────────────────────────────────────────────────────

/// Every handler failure maps to one of these; rendering lives in one place.
#[derive(Debug)]
pub enum AppError {
    NotFound(String),
    BadRequest(String),
    Internal(String),
    /// Too much work queued (searches): 503 + Retry-After, never a pile-up.
    Busy,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let AppError::Busy = self {
            let mut r = (
                StatusCode::SERVICE_UNAVAILABLE,
                views::error_page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The server is busy with other searches. Try again in a moment.",
                ),
            )
                .into_response();
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            return r;
        }
        let (status, msg) = match self {
            AppError::NotFound(m) => (StatusCode::NOT_FOUND, m),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            AppError::Busy => unreachable!("handled above"),
            AppError::Internal(m) => {
                tracing::error!("internal error: {m}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong reading the archive.".into(),
                )
            }
        };
        (status, views::error_page(status, &msg)).into_response()
    }
}

pub type AppResult<T> = Result<T, AppError>;

fn find_book(state: &AppState, id: &str) -> AppResult<Arc<Book>> {
    state
        .lib
        .load()
        .get(id)
        .ok_or_else(|| AppError::NotFound(format!("No book named “{id}” in the library.")))
}

/// Caps how many archive reads run at once. Each one reads a whole entry into
/// memory (a video can be large), so without a ceiling a flood of concurrent
/// large-entry requests could exhaust RAM well before the blocking pool's 512
/// threads do. A generous default; the operator tunes it for their archives
/// and memory (`--max-concurrent-reads`).
const DEFAULT_MAX_CONCURRENT_READS: usize = 128;
static READ_LIMIT: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();

/// Set the concurrent-read ceiling. Call once at startup, before serving; a
/// later call is ignored (the first wins).
pub fn set_read_limit(n: usize) {
    let _ = READ_LIMIT.set(tokio::sync::Semaphore::new(n.max(1)));
}

fn read_limit() -> &'static tokio::sync::Semaphore {
    READ_LIMIT.get_or_init(|| tokio::sync::Semaphore::new(DEFAULT_MAX_CONCURRENT_READS))
}

/// Run blocking archive work off the async runtime, under the concurrent-read
/// ceiling. The permit is held for the read's whole duration, so excess
/// requests wait their turn rather than all allocating at once.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    let _permit = read_limit()
        .acquire()
        .await
        .map_err(|e| AppError::Internal(format!("read limiter closed: {e}")))?;
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Internal(format!("task failed: {e}")))?
}

// ── URL helpers ────────────────────────────────────────────────────────────

/// Characters to escape in a path we put in a `Location` header or link.
/// `/` is kept (it separates ZIM path segments); `?`/`#`/`%` must go, or a
/// title like “What?” would be cut short by the browser.
const PATH_ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    // Browsers read a bare `\` in a URL as `/`.
    .add(b'\\')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// For a query string we pass through: it is already URL-encoded, so only
/// what can never appear in a header (controls, space) is escaped.
const QUERY_ESCAPE: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'<').add(b'>').add(b'`');

/// `/{prefix}/{book}`. A book is named after its file, which can hold any
/// character (`C# notes.zim`), so its name always goes through here.
pub fn book_url(prefix: &str, book: &str) -> String {
    format!("/{prefix}/{}", utf8_percent_encode(book, PATH_ESCAPE))
}

/// `/content/{book}/{path}` for a ZIM entry path, properly escaped.
pub fn content_url(book: &str, path: &str) -> String {
    format!(
        "{}/{}",
        book_url("content", book),
        utf8_percent_encode(path, PATH_ESCAPE)
    )
}

/// Locate a request path inside a book. New-format archives keep content in
/// namespace `C`; old-format ones (and old kiwix URLs like `A/Foo`) put the
/// namespace in the first path segment, so fall back to that.
fn lookup(book: &Book, path: &str) -> Option<Entry> {
    let a = &book.archive;
    if let Some(e) = a.entry_by_path(b'C', path) {
        return Some(e);
    }
    if let Some((ns, rest)) = path.split_once('/') {
        if let [ns] = ns.as_bytes() {
            // `A/Foo` on a new-format archive: the content lives at C/Foo.
            if let Some(e) = a.entry_by_path(b'C', rest) {
                return Some(e);
            }
            return a.entry_by_path(*ns, rest);
        }
    }
    a.entry_by_path(b'A', path)
}

/// Where a book's main page lives, as a URL.
fn main_page_url(book: &Book) -> AppResult<String> {
    let a = &book.archive;
    let mp = a
        .main_page()
        .or_else(|| a.entry_by_path(b'W', "mainPage"))
        .ok_or_else(|| AppError::NotFound(format!("“{}” has no main page.", book.name)))?;
    let mp = a
        .resolve(mp)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(content_url(&book.name, &mp.path))
}

// ── handlers ───────────────────────────────────────────────────────────────

/// `/?category=&lang=&view=` — the home page's shelf filters (both optional)
/// and the layout (`list`, the default, or `gallery`).
#[derive(Deserialize, Default)]
pub struct HomeQuery {
    pub category: Option<String>,
    pub lang: Option<String>,
    pub view: Option<String>,
}

async fn home(State(state): State<AppState>, Query(q): Query<HomeQuery>) -> impl IntoResponse {
    let lib = state.lib.load_full();
    views::home(&lib, &q)
}

async fn healthz(State(state): State<AppState>) -> impl IntoResponse {
    format!("ok books={}\n", state.lib.load().len())
}

async fn book_root(State(state): State<AppState>, Path(id): Path<String>) -> AppResult<Redirect> {
    let book = find_book(&state, &id)?;
    Ok(Redirect::to(&blocking(move || main_page_url(&book)).await?))
}

/// `/viewer/{book}` — the viewer on the book's main page (the frame follows
/// `/content/{book}`'s redirect).
async fn viewer(State(state): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let book = find_book(&state, &id)?;
    let src = book_url("content", &book.name);
    Ok(views::viewer(&book, &src).into_response())
}

/// `/viewer/{book}/{*path}` — the viewer on one page of the book.
async fn viewer_path(
    State(state): State<AppState>,
    Path((id, path)): Path<(String, String)>,
    RawQuery(q): RawQuery,
) -> AppResult<Response> {
    let book = find_book(&state, &id)?;
    let mut src = content_url(&book.name, &path);
    if let Some(q) = q {
        src.push('?');
        src.push_str(&q);
    }
    Ok(views::viewer(&book, &src).into_response())
}

/// Is this request a browser loading a whole page (address bar, link, new
/// tab) rather than a frame/asset/script? `Sec-Fetch-Dest` is sent by every
/// current browser; a client without it (curl, kiwix tools, old browsers) is
/// treated as "not a page load" and gets the raw content, as kiwix serves it.
fn is_top_level_page_load(h: &HeaderMap) -> bool {
    h.get("sec-fetch-dest").is_some_and(|v| v == "document")
}

/// Should this request be sent to the viewer? Only a top-level page load that
/// did NOT come from a book page itself. A book page navigating the whole
/// window (a frame-buster, a `target=_top` link, a site's own router) has a
/// `/content/…` referer; redirecting it would reload the viewer, whose frame
/// does the same again — an endless loop. Those get the raw page instead.
fn wants_viewer(h: &HeaderMap) -> bool {
    let from_book = h
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .and_then(|r| r.split_once("://").map(|(_, rest)| rest))
        .and_then(|rest| rest.find('/').map(|i| &rest[i..]))
        .is_some_and(|path| path.starts_with("/content/"));
    is_top_level_page_load(h) && !from_book
}

/// What a request for a missing entry wants, by `Sec-Fetch-Dest`: only page
/// navigations may be sent to an external site — never an image or a script,
/// or an offline archive would silently call out (trackers included).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dest {
    /// A whole page: address bar, link, new tab.
    Page,
    /// The viewer's frame.
    Frame,
    /// Anything else (assets, scripts, clients without the header).
    Other,
}

impl Dest {
    pub(crate) fn of(h: &HeaderMap) -> Dest {
        match h.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) {
            Some("document") => Dest::Page,
            Some("iframe") | Some("frame") => Dest::Frame,
            _ => Dest::Other,
        }
    }
}

/// The live URL a missing path stands for, in a warc2zim (zimit) book: such a
/// book stores every captured URL as `host/path`, and its replay layer
/// rewrites *external* links the same way (in some browsers — Firefox), so a
/// click on a link to a site that wasn't crawled lands on
/// `/content/<book>/github.com/gorhill/uBlock`. Shape-based: the first segment
/// must look like a host name (`a.b`, letters/digits/hyphens, optional port).
/// Callers only ask this for warc2zim books — in other ZIMs `Node.js` is an
/// article, not a website.
fn external_url(path: &str, query: Option<&str>) -> Option<String> {
    let (host, rest) = path.split_once('/').unwrap_or((path, ""));
    let (name, port) = host.split_once(':').unwrap_or((host, ""));
    let labels: Vec<&str> = name.split('.').collect();
    let host_like = labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_alphabetic()))
        && port.bytes().all(|b| b.is_ascii_digit());
    if !host_like {
        return None;
    }
    // `rest` arrives percent-DECODED (axum's Path), so it may hold controls,
    // CR/LF or spaces: re-encode, or the Location header is invalid (axum's
    // Redirect::to panics on it). Non-ASCII is always encoded. The output is
    // visible ASCII only — proven in `proofs::external_url_is_a_valid_header`.
    let mut url = format!("https://{host}/{}", utf8_percent_encode(rest, PATH_ESCAPE));
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        url.push('?');
        url.extend(utf8_percent_encode(q, QUERY_ESCAPE));
    }
    Some(url)
}

/// A warc2zim book carries its replay layer (shape, not a metadata string).
fn is_warc2zim(book: &Book) -> bool {
    lookup(book, "_zim_static/wombat.js").is_some()
}

/// How an entry is served.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// `/content/`: for reading — page loads go to the viewer, HTML gets the
    /// reader's theme, links to uncrawled sites go live.
    Reader,
    /// `/raw/{book}/content/` (kiwix parity): the bytes exactly as stored.
    Raw,
}

async fn content(
    State(state): State<AppState>,
    Path((id, path)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> AppResult<Response> {
    serve_entry(&state, &id, path, query, &headers, Mode::Reader).await
}

/// `/raw/{book}/content/{*path}` — kiwix's raw access: no viewer, no theme.
async fn raw_content(
    State(state): State<AppState>,
    Path((id, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> AppResult<Response> {
    serve_entry(&state, &id, path, None, &headers, Mode::Raw).await
}

/// `/raw/{book}/meta/{name}` — one metadata value (kiwix parity).
async fn raw_meta(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
) -> AppResult<Response> {
    let book = find_book(&state, &id)?;
    let bytes = blocking(move || {
        book.archive
            .metadata(&name)
            .ok_or_else(|| AppError::NotFound(format!("No metadata “{name}”.")))
            .map(|b| (name, b))
    })
    .await?;
    let (name, b) = bytes;
    let mime = if name.starts_with("Illustration_") {
        "image/png"
    } else {
        "text/plain; charset=utf-8"
    };
    Ok(([(header::CONTENT_TYPE, mime)], b).into_response())
}

/// Bare `/viewer` — kiwix's viewer address is `/viewer#book/path`, and the
/// part after `#` never reaches a server; forward it in the browser.
async fn viewer_hash() -> impl IntoResponse {
    views::viewer_hash_forward()
}

#[derive(Deserialize)]
struct CatchQuery {
    source: Option<String>,
}

/// `/catch/external?source=URL` — kiwix's "leaving the archive" page.
async fn catch_external(Query(q): Query<CatchQuery>) -> AppResult<Response> {
    let url = q
        .source
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .ok_or_else(|| AppError::BadRequest("Missing or non-http ?source=.".into()))?;
    Ok(views::external_link(&url).into_response())
}

async fn serve_entry(
    state: &AppState,
    id: &str,
    path: String,
    query: Option<String>,
    headers: &HeaderMap,
    mode: Mode,
) -> AppResult<Response> {
    let book = find_book(state, id)?;
    let reader = mode == Mode::Reader;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let if_none_match = headers.get(header::IF_NONE_MATCH).cloned();
    let if_range = headers.get(header::IF_RANGE).cloned();
    let top_level = reader && wants_viewer(headers);
    let dest = if reader {
        Dest::of(headers)
    } else {
        Dest::Other
    };
    // Who started this request: `same-origin` = a page of arkw itself. Sent
    // regardless of the link's referrer policy (fmhy uses rel=noreferrer).
    let same_origin = headers
        .get("sec-fetch-site")
        .is_some_and(|v| v == "same-origin");
    // Captured here: the task-local context isn't visible on the blocking
    // thread the read runs on.
    let ctx = theme::current();
    blocking(move || {
        let Some(entry) = lookup(&book, &path) else {
            // A link to a site that wasn't crawled (see `external_url`).
            if dest != Dest::Other && is_warc2zim(&book) {
                if let Some(url) = external_url(&path, query.as_deref()) {
                    return Ok(if dest == Dest::Page && same_origin {
                        // A click inside the archive: go straight to the site.
                        Redirect::to(&url).into_response()
                    } else {
                        // In the frame (most sites refuse framing), or a link
                        // from ANYWHERE ELSE: never an automatic redirect, or
                        // arkw would be an open redirect for phishing
                        // (`/content/<book>/evil.example/login`). The reader
                        // sees the destination and chooses.
                        views::external_link(&url).into_response()
                    });
                }
            }
            return Err(AppError::NotFound(format!(
                "“{path}” is not in “{}”.",
                book.title()
            )));
        };
        if entry.is_redirect() {
            // Redirect rather than serve the target's bytes, so relative links
            // inside the page resolve against the target's real path.
            let target = book
                .archive
                .resolve(entry)
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let to = if reader {
                content_url(&book.name, &target.path)
            } else {
                format!(
                    "{}/content/{}",
                    book_url("raw", &book.name),
                    utf8_percent_encode(&target.path, PATH_ESCAPE)
                )
            };
            return Ok(Redirect::to(&to).into_response());
        }
        let raw_mime = book
            .archive
            .entry_mime(&entry)
            .unwrap_or("application/octet-stream");
        // "HTML for reading": only these get the theme / viewer treatment.
        let is_html = reader && raw_mime.starts_with("text/html");
        if is_html && top_level {
            // Open book pages inside the viewer, so arkw's bar sits above the
            // page instead of on top of it. The frame's own request has
            // `Sec-Fetch-Dest: iframe` and is served below.
            let url = content_url(&book.name, &entry.path);
            let viewer = format!("/viewer{}", &url["/content".len()..]);
            return Ok(Redirect::to(&viewer).into_response());
        }
        // Salt the ETag for HTML so the injected in-book UI (its version and
        // the reader's theme) is part of the served representation's identity.
        let etag = etag(&book, &entry, is_html.then_some(ctx.theme));
        if if_none_match
            .as_ref()
            .is_some_and(|v| etag_listed(v, &etag))
        {
            return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
        }
        // `If-Range`: the client holds part of an older version (the archive was
        // updated mid-download). Joining the two would corrupt the file, so
        // send all of the new one.
        let range = range.filter(|_| if_range.map_or(true, |v| v.as_bytes() == etag.as_bytes()));
        let mime = content_type(raw_mime);
        if !is_html {
            // Large and stored uncompressed (media): stream it from the file.
            if let Ok(Some(da)) = book.archive.direct_access(&entry) {
                if da.len >= STREAM_MIN {
                    let range = range.as_deref();
                    return Ok(streamed_response(
                        book.clone(),
                        da.offset,
                        da.len,
                        range,
                        mime,
                        etag,
                    ));
                }
            }
        }
        let mut body = book
            .archive
            .read_blob(&entry)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        if is_html {
            // The reader's theme (dark: a darkening filter). The bar is not
            // injected — it lives in the viewer page around the frame.
            body = views::inject_book_theme(body, ctx.theme);
        }
        let mut resp = ranged_response(body, range.as_deref(), mime, etag);
        if is_html {
            // The page depends on the theme cookie. Always revalidate (a cheap
            // 304 via the ETag) so a theme switch shows at once instead of
            // after the hour-long cache below expires.
            let h = resp.headers_mut();
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            h.insert(
                header::VARY,
                HeaderValue::from_static("Cookie, Sec-Fetch-Dest"),
            );
        }
        Ok(resp)
    })
    .await
}

/// Does an `If-None-Match` value cover `etag`? It may be a list, `*`, or carry
/// the `W/` a compressing proxy adds; for a 304 all of those count as a match
/// (RFC 9110 §13.1.2). arkw's tags contain no comma.
fn etag_listed(header: &HeaderValue, etag: &str) -> bool {
    header.to_str().is_ok_and(|v| {
        v.split(',')
            .map(str::trim)
            .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == etag)
    })
}

/// Strong ETag: archive UUID + entry index. A ZIM's content never changes for
/// a given UUID, so this is exact; a monthly update gets a new UUID. HTML pages
/// (`html_theme` is `Some`) also carry the in-book UI version and the theme,
/// since both change the bytes served.
fn etag(book: &Book, entry: &Entry, html_theme: Option<Theme>) -> String {
    let uuid: String = book
        .archive
        .uuid()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if let Some(t) = html_theme {
        format!(
            "\"{uuid}-{}-b{}-{}\"",
            entry.index,
            views::BOOK_UI_VERSION,
            t.as_str()
        )
    } else {
        format!("\"{uuid}-{}\"", entry.index)
    }
}

/// Text types get an explicit charset (ZIM content is UTF-8 by spec) unless the
/// stored MIME already carries parameters.
fn content_type(mime: &str) -> String {
    if mime.starts_with("text/") && !mime.contains(';') {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    }
}

/// A parsed single-range `Range` header. Multi-range requests are answered
/// with the full body (allowed by RFC 9110), which no browser media player
/// minds.
#[derive(Debug, PartialEq, Eq)]
enum RangeSpec {
    Full,
    /// Inclusive byte range.
    Partial(usize, usize),
    Unsatisfiable,
}

fn parse_range(header: Option<&str>, len: usize) -> RangeSpec {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return RangeSpec::Full;
    };
    if spec.contains(',') {
        return RangeSpec::Full;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return RangeSpec::Full;
    };
    let (a, b) = (a.trim(), b.trim());
    range_bounds(
        a.parse().ok(),
        a.is_empty(),
        b.parse().ok(),
        b.is_empty(),
        len,
    )
}

/// The arithmetic of a single `bytes=a-b` range, given the parsed numbers
/// (`None` = not a number; `*_empty` = the side was blank). Split out so the
/// bounds property is proven for EVERY pair of numbers and every length
/// (`proofs::range_bounds_are_always_in_bounds`).
fn range_bounds(
    start: Option<usize>,
    a_empty: bool,
    end: Option<usize>,
    b_empty: bool,
    len: usize,
) -> RangeSpec {
    let range = match (start, end) {
        (Some(start), Some(end)) => (start, end.min(len.saturating_sub(1))),
        (Some(start), None) if b_empty => (start, len.saturating_sub(1)),
        // `bytes=-N`: the last N bytes.
        (None, Some(n)) if a_empty => {
            if n == 0 {
                return RangeSpec::Unsatisfiable;
            }
            (len.saturating_sub(n), len.saturating_sub(1))
        }
        _ => return RangeSpec::Full,
    };
    if len == 0 || range.0 > range.1 || range.0 >= len {
        RangeSpec::Unsatisfiable
    } else {
        RangeSpec::Partial(range.0, range.1)
    }
}

/// Entries at least this large, stored uncompressed (ZIMs store media that
/// way), are streamed from the file instead of copied into memory whole: a
/// few concurrent requests for a 2 GB video must not cost gigabytes of RAM.
const STREAM_MIN: u64 = 1024 * 1024;
/// Bytes per streamed chunk — the most one streaming request holds at a time.
const STREAM_CHUNK: u64 = 256 * 1024;

/// A streamed response for the file range `[offset, offset+len)`, honouring
/// a single `Range` like [`ranged_response`]. Each chunk is copied out of the
/// mmap on a blocking thread, so a cold read from a slow disk never stalls
/// the async runtime.
fn streamed_response(
    book: Arc<Book>,
    offset: u64,
    len: u64,
    range: Option<&str>,
    mime: String,
    etag: String,
) -> Response {
    let total = len as usize;
    let (status, start, end_incl) = match parse_range(range, total) {
        RangeSpec::Full => (StatusCode::OK, 0, len.saturating_sub(1)),
        RangeSpec::Partial(s, e) => (StatusCode::PARTIAL_CONTENT, s as u64, e as u64),
        RangeSpec::Unsatisfiable => {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            r.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{len}")).expect("ascii"),
            );
            return r;
        }
    };
    let (from, to) = (offset + start, offset + end_incl + 1); // absolute, exclusive end
    let chunks = futures_util::stream::unfold(from, move |pos| {
        let book = book.clone();
        async move {
            if pos >= to {
                return None;
            }
            let n = (to - pos).min(STREAM_CHUNK);
            let chunk = tokio::task::spawn_blocking(move || {
                book.archive
                    .raw_range(pos, n)
                    .map(axum::body::Bytes::copy_from_slice)
            })
            .await;
            Some(match chunk {
                Ok(Some(b)) => (Ok(b), pos + n),
                // Unreachable for a range direct_access returned; end the body
                // with an error rather than send wrong bytes.
                _ => (Err(std::io::Error::other("archive read failed")), to),
            })
        }
    });
    let mut resp = Response::new(Body::from_stream(chunks));
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from(end_incl + 1 - start),
    );
    if status == StatusCode::PARTIAL_CONTENT {
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end_incl}/{len}")).expect("ascii"),
        );
    }
    entry_headers(h, &mime, &etag);
    resp
}

/// Headers every served entry carries (buffered or streamed).
fn entry_headers(h: &mut HeaderMap, mime: &str, etag: &str) {
    if let Ok(v) = HeaderValue::from_str(mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::ETAG, HeaderValue::from_str(etag).expect("ascii"));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // Archive bytes are untrusted and served same-origin: honour the stored
    // MIME type exactly, never let the browser sniff an asset into something
    // executable.
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Revalidate hourly: the URL may point at a newer archive after an update,
    // but the ETag makes revalidation a cheap 304.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
}

fn ranged_response(body: Vec<u8>, range: Option<&str>, mime: String, etag: String) -> Response {
    let len = body.len();
    let mut resp = match parse_range(range, len) {
        RangeSpec::Full => Response::new(Body::from(body)),
        RangeSpec::Partial(s, e) => {
            let mut r = Response::new(Body::from(body[s..=e].to_vec()));
            *r.status_mut() = StatusCode::PARTIAL_CONTENT;
            r.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {s}-{e}/{len}")).expect("ascii"),
            );
            r
        }
        RangeSpec::Unsatisfiable => {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            r.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{len}")).expect("ascii"),
            );
            return r;
        }
    };
    entry_headers(resp.headers_mut(), &mime, &etag);
    resp
}

#[derive(Deserialize)]
struct RandomQuery {
    content: Option<String>,
}

async fn random(
    State(state): State<AppState>,
    Query(q): Query<RandomQuery>,
) -> AppResult<Redirect> {
    let id = q
        .content
        .ok_or_else(|| AppError::BadRequest("Missing ?content=<book>.".into()))?;
    let book = find_book(&state, &id)?;
    let url = blocking(move || {
        let e = random_article(&book)
            .ok_or_else(|| AppError::NotFound("This book has no articles.".into()))?;
        Ok(content_url(&book.name, &e.path))
    })
    .await?;
    Ok(Redirect::to(&url))
}

/// A random HTML article. Uses the front-article listing when the archive has
/// one; otherwise samples random entries until one is a `C` HTML page.
fn random_article(book: &Book) -> Option<Entry> {
    let a = &book.archive;
    if let Some(front) = book.front_articles().filter(|f| !f.is_empty()) {
        let i = front[fastrand::usize(..front.len())];
        return a.entry_by_url_index(i).ok().and_then(|e| a.resolve(e).ok());
    }
    let n = a.entry_count();
    (0..256).find_map(|_| {
        let e = a
            .resolve(a.entry_by_url_index(fastrand::u32(..n.max(1))).ok()?)
            .ok()?;
        (e.namespace == a.content_namespace() && titles::is_page(a, &e)).then_some(e)
    })
}

#[derive(Deserialize)]
struct SuggestQuery {
    content: Option<String>,
    term: Option<String>,
    count: Option<usize>,
}

/// One suggestion, in kiwix-serve's JSON shape so existing clients parse it.
#[derive(Serialize, Debug)]
pub struct Suggestion {
    pub value: String,
    pub label: String,
    /// `"path"` for a title hit, `"pattern"` for the trailing "search for…".
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

async fn suggest(
    State(state): State<AppState>,
    Query(q): Query<SuggestQuery>,
) -> AppResult<Json<Vec<Suggestion>>> {
    let id = q
        .content
        .ok_or_else(|| AppError::BadRequest("Missing ?content=<book>.".into()))?;
    let term = q.term.unwrap_or_default();
    let count = q.count.unwrap_or(10).clamp(1, 50);
    check_query_len(&term)?;
    let book = find_book(&state, &id)?;
    let _slot = search_permit().await?;
    blocking(move || {
        let mut found = titles::find(&book, &term, count, titles::Term::Unfinished);
        if found.is_empty() {
            if let Some(better) = search::correct_in(&book, &term) {
                found = titles::find(&book, &better, count, titles::Term::Unfinished);
            }
        }
        let mut out: Vec<Suggestion> = found
            .into_iter()
            .map(|t| Suggestion {
                value: t.matched.clone(),
                label: t.matched,
                kind: "path",
                path: Some(t.entry.path),
            })
            .collect();
        if !term.trim().is_empty() {
            out.push(Suggestion {
                value: format!("{term} "),
                label: format!("containing “{term}”…"),
                kind: "pattern",
                path: None,
            });
        }
        Ok(Json(out))
    })
    .await
}

/// Response format of `/search` (`format=xml` → OpenSearch RSS, as kiwix).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchFormat {
    Html,
    Xml,
}

/// Search one, several or all books (see `select::for_search` for how the
/// books are chosen, and `search.rs` for how they are searched).
async fn search_page(
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
) -> AppResult<Response> {
    let p = Params::parse(raw.as_deref());
    let format = match p.get("format") {
        None | Some("html") => SearchFormat::Html,
        Some("xml") => SearchFormat::Xml,
        Some(f) => return Err(AppError::BadRequest(format!("Unknown format “{f}”."))),
    };
    let pattern = p.get("pattern").unwrap_or_default().to_owned();
    let sel = select::for_search(&state.lib.load(), &p)?;
    let start = p.num::<u32>("start")?.unwrap_or(0).min(PAGE_START_MAX);
    let page_len = p
        .num::<u32>("pageLength")?
        .unwrap_or(PAGE_LEN_DEFAULT)
        .clamp(1, PAGE_LEN_MAX);
    let mut res = SearchResults {
        // A NUL can't be passed to Xapian, and is no part of any word.
        pattern: pattern.replace('\0', " "),
        label: sel.label,
        select_params: sel.params,
        multi: sel.books.len() > 1,
        start,
        page_len,
        ..Default::default()
    };
    check_query_len(&res.pattern)?;
    if !res.pattern.is_empty() {
        let _slot = search_permit().await?;
        res = search::run(res, sel.books).await;
    }
    Ok(match format {
        SearchFormat::Html => views::search(&res).into_response(),
        SearchFormat::Xml => (
            [(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8")],
            opensearch::results(&res),
        )
            .into_response(),
    })
}

/// The favicon (a neutral document tile), as SVG, for both `/_arkw/favicon.svg` and the
/// browser's default `/favicon.ico` probe.
async fn favicon() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        views::FAVICON_SVG,
    )
}

async fn style_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        views::STYLE_CSS,
    )
}

async fn illustration(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let book = find_book(&state, &id)?;
    let png = book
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

/// Machine-checked proofs (Kani, a bounded model checker): each harness
/// states a security property and Kani verifies it for EVERY input up to the
/// size bound, not for samples. Run: `cargo kani -p arkw`. What they cover and
/// what they cannot is in docs/SECURITY.md.
#[cfg(kani)]
mod proofs {
    use super::*;

    /// Any ASCII string of up to N bytes — every control character, space,
    /// quote and separator included. Non-ASCII needs no proof here: the
    /// encoder always percent-encodes it (percent-encoding's contract), and
    /// skipping UTF-8 validation keeps the proof within a few GB of RAM.
    fn any_str<const N: usize>(buf: &mut [u8; N]) -> Option<&str> {
        *buf = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= N);
        kani::assume(buf[..len].is_ascii());
        core::str::from_utf8(&buf[..len]).ok()
    }

    /// A byte range served from a body of ANY length is always inside it:
    /// `Partial(s, e)` implies `s <= e < len`, so the slice can't panic. For
    /// EVERY start/end/len (all of usize — no bound); the header text only
    /// decides which numbers arrive here.
    #[kani::proof]
    fn range_bounds_are_always_in_bounds() {
        let len: usize = kani::any();
        let r = range_bounds(kani::any(), kani::any(), kani::any(), kani::any(), len);
        if let RangeSpec::Partial(s, e) = r {
            assert!(s <= e && e < len);
        }
    }

    /// An external-link redirect target is always `https://…` and made of
    /// visible ASCII only — a valid `Location` header (no CR/LF injection, no
    /// panic in `Redirect::to`), whatever the decoded path and query were.
    #[kani::proof]
    #[kani::unwind(7)]
    fn external_url_is_a_valid_header() {
        let (mut p, mut q) = ([0u8; 3], [0u8; 1]);
        if let (Some(path), Some(query)) = (any_str(&mut p), any_str(&mut q)) {
            if let Some(u) = external_url(path, Some(query)) {
                assert!(u.starts_with("https://"));
                assert!(u.bytes().all(|b| (0x21..=0x7e).contains(&b)));
            }
        }
    }

    /// Every `/content/` URL arkw generates (links, redirects) stays under
    /// `/content/` and is visible ASCII: an entry path can't inject a header
    /// or break out of the link.
    #[kani::proof]
    #[kani::unwind(6)]
    fn content_url_is_a_valid_header() {
        let (mut b, mut p) = ([0u8; 1], [0u8; 2]);
        if let (Some(book), Some(path)) = (any_str(&mut b), any_str(&mut p)) {
            let u = content_url(book, path);
            assert!(u.starts_with("/content/"));
            assert!(u.bytes().all(|c| (0x21..=0x7e).contains(&c)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 10), RangeSpec::Full);
        assert_eq!(parse_range(Some("bytes=0-3"), 10), RangeSpec::Partial(0, 3));
        assert_eq!(parse_range(Some("bytes=5-"), 10), RangeSpec::Partial(5, 9));
        assert_eq!(parse_range(Some("bytes=-4"), 10), RangeSpec::Partial(6, 9));
        assert_eq!(
            parse_range(Some("bytes=8-100"), 10),
            RangeSpec::Partial(8, 9)
        );
        assert_eq!(parse_range(Some("bytes=10-"), 10), RangeSpec::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 10), RangeSpec::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-1,4-5"), 10), RangeSpec::Full);
        assert_eq!(parse_range(Some("items=0-1"), 10), RangeSpec::Full);
    }

    #[test]
    fn external_urls_from_warc2zim_paths() {
        assert_eq!(
            external_url("github.com/gorhill/uBlock", None).as_deref(),
            Some("https://github.com/gorhill/uBlock")
        );
        assert_eq!(
            external_url("example.org:8443/a", Some("q=1")).as_deref(),
            Some("https://example.org:8443/a?q=1")
        );
        assert_eq!(
            external_url("fmhy.net", None).as_deref(),
            Some("https://fmhy.net/")
        );
        // A decoded path with CR/LF, spaces or non-ASCII is re-encoded: the
        // result must be a valid Location header (axum's Redirect::to panics
        // otherwise).
        let u = external_url("evil.example/a\r\nSet-Cookie: x=1 ü", Some("q=a b")).unwrap();
        assert_eq!(
            u,
            "https://evil.example/a%0D%0ASet-Cookie:%20x=1%20%C3%BC?q=a%20b"
        );
        assert!(HeaderValue::from_str(&u).is_ok());
        // Not host-shaped: kept as a plain "not found".
        for p in [
            "assets/app.js",
            "A/Foo.html",
            "_zim_static/x.js",
            "1.2/x",
            "a..b/x",
            "über.de/x",
        ] {
            assert_eq!(external_url(p, None), None, "{p}");
        }
    }

    #[test]
    fn escapes_content_urls() {
        assert_eq!(
            content_url("b", "What?/x y#1"),
            "/content/b/What%3F/x%20y%231"
        );
        // Non-ASCII is always escaped: Location headers must be ASCII.
        assert_eq!(content_url("b", "Été"), "/content/b/%C3%89t%C3%A9");
        // A browser would turn a bare backslash into a slash.
        assert_eq!(content_url("b", "AC\\DC"), "/content/b/AC%5CDC");
        assert_eq!(book_url("viewer", "C# 100%"), "/viewer/C%23%20100%25");
    }

    #[test]
    fn if_none_match_forms() {
        let m = |v: &'static str| etag_listed(&HeaderValue::from_static(v), "\"a-1\"");
        assert!(m("\"a-1\"") && m("W/\"a-1\"") && m("\"x\", \"a-1\"") && m("*"));
        assert!(!m("\"a-10\"") && !m("") && !m("a-1"));
    }

    #[test]
    fn text_gets_charset() {
        assert_eq!(content_type("text/html"), "text/html; charset=utf-8");
        assert_eq!(content_type("image/png"), "image/png");
        assert_eq!(
            content_type("text/html; charset=latin1"),
            "text/html; charset=latin1"
        );
    }
}

/// End-to-end tests through the real router, against `fixtures/fmhy.zim`
/// served under a dated name (so the date alias is exercised too). Skips when
/// the fixture is absent, like the `zim` crate's fixture tests.
#[cfg(test)]
mod http_tests {
    use super::*;
    use crate::library::{self, Library};
    use arc_swap::ArcSwap;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const BOOK: &str = "fmhy.net_2026-01-24";

    fn app() -> Option<Router> {
        app_with("fmhy.zim", BOOK)
    }

    /// A router serving several fixtures as one library, for the multi-book
    /// search merge and catalog filters. `None` if any fixture is absent.
    fn app_many(books: &[(&str, &str)]) -> Option<Router> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        if books.iter().any(|(f, _)| !root.join(f).exists()) {
            eprintln!("skipping: a fixture is absent");
            return None;
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-libraries")
            .join(format!("{}-{}", std::process::id(), fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        for (fixture, book) in books {
            let dst = dir.join(format!("{book}.zim"));
            let src = root.join(fixture);
            if std::fs::hard_link(&src, &dst).is_err() {
                std::fs::copy(&src, &dst).unwrap();
            }
        }
        let lib = library::scan(&dir, &Library::default());
        assert_eq!(lib.len(), books.len());
        Some(router(AppState {
            lib: Arc::new(ArcSwap::from_pointee(lib)),
        }))
    }

    /// The first `urn:uuid:…` in an OPDS feed body (36 hex-and-dash chars).
    fn first_uuid(body: &[u8]) -> String {
        let s = String::from_utf8_lossy(body);
        let at = s.find("urn:uuid:").expect("a urn:uuid in the feed") + "urn:uuid:".len();
        s[at..at + 36].to_owned()
    }

    /// A router serving `fixtures/<fixture>` as book `<book>` (plus a `.part`
    /// decoy that must be ignored), or `None` if the fixture is absent.
    /// `docs/scripts/fetch-test-zims.sh` downloads the public ones.
    fn app_with(fixture: &str, book: &str) -> Option<Router> {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(fixture);
        if !fixture.exists() {
            eprintln!("skipping: {} absent", fixture.display());
            return None;
        }
        // Under target/ (same filesystem as fixtures/) so the archive can be
        // hard-linked, not copied: no space used, nothing piling up in /tmp.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-libraries")
            .join(format!("{}-{}", std::process::id(), fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join(format!("{book}.zim"));
        if std::fs::hard_link(&fixture, &dst).is_err() {
            std::fs::copy(&fixture, &dst).unwrap();
        }
        std::fs::write(dir.join(".partial.zim.part"), b"junk").unwrap();
        let lib = library::scan(&dir, &Library::default());
        assert_eq!(lib.len(), 1, "only the finished .zim is served");
        Some(router(AppState {
            lib: Arc::new(ArcSwap::from_pointee(lib)),
        }))
    }

    async fn get(
        app: &Router,
        uri: &str,
        hdr: Option<(&str, &str)>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::get(uri);
        if let Some((k, v)) = hdr {
            req = req.header(k, v);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = resp.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, bytes)
    }

    #[tokio::test]
    async fn serves_book_like_kiwix() {
        let Some(app) = app() else { return };

        // Alias and bare-book URLs redirect to the main page.
        let (st, h, _) = get(&app, "/content/fmhy.net", None).await;
        assert!(st.is_redirection());
        assert_eq!(
            h[header::LOCATION],
            format!("/content/{BOOK}/index.html").as_str()
        );

        // Content with MIME, ETag, and a working conditional GET.
        let (st, h, body) = get(&app, &format!("/content/{BOOK}/index.html"), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(body.len() > 1000);
        let etag = h[header::ETAG].to_str().unwrap().to_string();
        let (st, _, _) = get(
            &app,
            &format!("/content/{BOOK}/index.html"),
            Some(("if-none-match", &etag)),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);

        // Range request for the first 10 bytes.
        let (st, _, part) = get(
            &app,
            &format!("/content/{BOOK}/index.html"),
            Some(("range", "bytes=0-9")),
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(part, body[..10]);

        // Book HTML gets only the theme style injected (auto: the dark
        // filter behind a media query), before the closing body tag; the bar
        // lives in the viewer, never in the book page.
        let page = String::from_utf8_lossy(&body);
        assert!(
            page.contains("id=\"__arkw_theme\""),
            "theme style: {}",
            &page[..200]
        );
        if let Some(bodypos) = page.to_lowercase().rfind("</body>") {
            assert!(
                page[..bodypos].contains("id=\"__arkw_theme\""),
                "before </body>"
            );
        }

        // A browser's top-level page load goes to the viewer; the frame's own
        // load (and clients without Sec-Fetch-Dest) get the page itself; a
        // top-level load *from a book page* is not redirected (no loop).
        let url = format!("/content/{BOOK}/index.html");
        let (st, hv, _) = get(&app, &url, Some(("sec-fetch-dest", "document"))).await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        assert_eq!(
            hv[header::LOCATION],
            format!("/viewer/{BOOK}/index.html").as_str()
        );
        let (st, _, _) = get(&app, &url, Some(("sec-fetch-dest", "iframe"))).await;
        assert_eq!(st, StatusCode::OK);
        let req = Request::get(&url)
            .header("sec-fetch-dest", "document")
            .header("referer", format!("http://h/content/{BOOK}/video"));
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "framebuster gets the raw page"
        );

        // kiwix parity: raw bytes (no theme, no viewer redirect even for a
        // browser page load), raw metadata, the external-link catcher, /nojs.
        let (st, _, raw) = get(
            &app,
            &format!("/raw/{BOOK}/content/index.html"),
            Some(("sec-fetch-dest", "document")),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            !String::from_utf8_lossy(&raw).contains("__arkw_theme"),
            "raw = as stored"
        );
        let (st, hm, t) = get(&app, &format!("/raw/{BOOK}/meta/Title"), None).await;
        assert_eq!(
            (st, hm[header::CONTENT_TYPE].to_str().unwrap()),
            (StatusCode::OK, "text/plain; charset=utf-8")
        );
        assert_eq!(t, b"fmhy.net");
        assert_eq!(
            get(&app, &format!("/raw/{BOOK}/meta/Nope"), None).await.0,
            StatusCode::NOT_FOUND
        );
        let (st, _, c) = get(
            &app,
            "/catch/external?source=https%3A%2F%2Fexample.org%2F",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&c).contains("href=\"https://example.org/\""));
        assert_eq!(
            get(&app, "/catch/external?source=javascript%3Aalert(1)", None)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert!(get(&app, "/nojs", None).await.0.is_redirection());
        let (st, _, v) = get(&app, "/viewer", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&v).contains("/_arkw/forward.js"));

        // The viewer: arkw's bar (library link, book-scoped search) above a
        // frame on the requested page.
        let (st, _, v) = get(&app, &format!("/viewer/{BOOK}/index.html"), None).await;
        assert_eq!(st, StatusCode::OK);
        let v = String::from_utf8_lossy(&v);
        assert!(
            v.contains(&format!("src=\"/content/{BOOK}/index.html\"")),
            "{v}"
        );
        assert!(v.contains("href=\"/\""), "library link");
        assert!(
            v.contains(&format!("name=\"books.name\" value=\"{BOOK}\"")),
            "book search"
        );
        assert_eq!(
            get(&app, "/viewer/nope", None).await.0,
            StatusCode::NOT_FOUND
        );
        // The frame may not script a top-level navigation (frame-busters,
        // e.g. fmhy.net's), but user clicks on target=_top links still work.
        assert!(v.contains("sandbox=\"") && v.contains("allow-top-navigation-by-user-activation"));
        assert!(
            !v.contains("allow-top-navigation "),
            "no scripted top navigation"
        );

        let (st, _, js) = get(
            &app,
            &format!("/content/{BOOK}/assets/app.DOo0FcF1.js"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            !String::from_utf8_lossy(&js).contains("__arkw"),
            "nothing injected into non-HTML assets"
        );

        // The in-book UI follows the theme cookie: dark adds the darkening
        // filter, the ETag differs per theme (so caches never mix them), and
        // HTML is always revalidated so a switch shows immediately.
        assert_eq!(h[header::CACHE_CONTROL], "no-cache");
        assert!(
            page.contains("prefers-color-scheme:dark"),
            "auto = follow OS"
        );
        let (_, hd, dark) = get(
            &app,
            &format!("/content/{BOOK}/index.html"),
            Some(("cookie", "arkw_theme=dark")),
        )
        .await;
        let dark = String::from_utf8_lossy(&dark);
        // The script that spares books with a dark mode of their own, and it runs
        // before the style it would otherwise see.
        let at = |what: &str| dark.find(what).expect(what);
        assert!(at("src=\"/_arkw/book.js\"") < at("id=\"__arkw_theme\""));
        assert_eq!(get(&app, "/_arkw/book.js", None).await.0, StatusCode::OK);
        assert!(
            dark.contains("filter:invert(.914)") && !dark.contains("prefers-color-scheme:dark")
        );
        assert_ne!(hd[header::ETAG], h[header::ETAG]);
        let (_, _, light) = get(
            &app,
            &format!("/content/{BOOK}/index.html"),
            Some(("cookie", "arkw_theme=light")),
        )
        .await;
        assert!(!String::from_utf8_lossy(&light).contains("filter:invert"));

        // Old-namespace URL form still resolves.
        let (st, _, _) = get(&app, &format!("/content/{BOOK}/A/index.html"), None).await;
        assert_eq!(st, StatusCode::OK);

        // Unknown book / path → 404 page.
        assert_eq!(
            get(&app, "/content/nope/x", None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&app, &format!("/content/{BOOK}/nope"), None).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn random_suggest_search_home() {
        let Some(app) = app() else { return };

        let (st, h, _) = get(&app, "/random?content=fmhy.net", None).await;
        assert!(st.is_redirection());
        assert!(h[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with(&format!("/content/{BOOK}/")));

        // Lowercase term finds an upper-case acronym title ("FAQ • …").
        let (st, _, body) = get(&app, "/suggest?content=fmhy.net&term=faq&count=5", None).await;
        assert_eq!(st, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let arr = v.as_array().unwrap();
        assert!(arr.iter().any(|s| s["kind"] == "path"), "a title hit: {v}");
        assert_eq!(arr.last().unwrap()["kind"], "pattern");

        let (st, _, body) = get(&app, "/search?pattern=Welcome", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("freemediaheckyeah"));

        // Full-text (Xapian): hits link into the book, snippets are
        // highlighted, and a short page offers a next page.
        let (st, _, body) = get(
            &app,
            "/search?pattern=torrent&books.name=fmhy.net&pageLength=2",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains(&format!("href=\"/content/{BOOK}/")), "{html}");
        assert!(html.contains("<mark>"), "snippet highlight: {html}");
        assert!(html.contains("rel=\"next\""), "pager: {html}");
        assert!(!html.contains('\u{1}'), "raw markers leaked");
        // Page 2 starts at result 3, and a syntax error is reported, not a 500.
        let (_, _, body) = get(&app, "/search?pattern=torrent&start=2&pageLength=2", None).await;
        assert!(String::from_utf8_lossy(&body).contains("start=\"3\""));
        let (st, _, _) = get(&app, "/search?pattern=%22unbalanced", None).await;
        assert_eq!(st, StatusCode::OK);
        // A huge start is clamped, not overflowed into a panic/500.
        let (st, _, _) = get(&app, "/search?pattern=torrent&start=4000000000", None).await;
        assert_eq!(st, StatusCode::OK);

        let (st, _, body) = get(&app, "/", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains(&format!("/viewer/{BOOK}")));
        assert_eq!(get(&app, "/healthz", None).await.2, b"ok books=1\n");

        // Theme switch: sets the cookie and returns to a local page only.
        let (st, h, _) = get(
            &app,
            "/_arkw/theme?set=dark&back=%2Fsearch%3Fpattern%3Dx",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/search?pattern=x");
        assert!(h[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .starts_with("arkw_theme=dark;"));
        let (_, h, _) = get(&app, "/_arkw/theme?set=light&back=%2F%2Fevil.example", None).await;
        assert_eq!(h[header::LOCATION], "/");
        assert_eq!(
            get(&app, "/_arkw/theme?set=pink", None).await.0,
            StatusCode::BAD_REQUEST
        );
        // arkw's own pages (errors too) render with the chosen theme.
        let (_, _, body) = get(&app, "/", Some(("cookie", "arkw_theme=dark"))).await;
        assert!(String::from_utf8_lossy(&body).contains("data-theme=\"dark\""));
        let (st, _, body) = get(&app, "/nope", Some(("cookie", "arkw_theme=dark"))).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert!(String::from_utf8_lossy(&body).contains("data-theme=\"dark\""));

        // Security headers: arkw's own pages get the CSP and may only be framed
        // by arkw; book content gets no CSP (it is arbitrary HTML); nothing
        // sends a Referer to other sites.
        let (_, h, _) = get(&app, "/", None).await;
        assert!(h[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("script-src 'self';"));
        assert_eq!(h[header::X_FRAME_OPTIONS], "SAMEORIGIN");
        assert_eq!(h[header::REFERRER_POLICY], "same-origin");
        let (_, h, _) = get(&app, &format!("/content/{BOOK}/index.html"), None).await;
        assert!(
            h.get(header::CONTENT_SECURITY_POLICY).is_none(),
            "books run as written"
        );
        assert_eq!(h[header::REFERRER_POLICY], "same-origin");
        let (st, h, _) = get(&app, "/_arkw/viewer.js", None).await;
        assert_eq!(
            (st, h[header::CONTENT_TYPE].to_str().unwrap()),
            (StatusCode::OK, "text/javascript; charset=utf-8")
        );

        // Favicon (SVG) is served for both the explicit link and the default probe.
        let (st, h, body) = get(&app, "/favicon.ico", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "image/svg+xml");
        assert!(String::from_utf8_lossy(&body).starts_with("<svg"));
    }

    /// A file name is any string: every link to its book must survive that.
    #[tokio::test]
    async fn odd_book_names() {
        let Some(app) = app_with("climate.zim", "C# 100% notes") else {
            return;
        };
        const ENC: &str = "C%23%20100%25%20notes";
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        let home = text(get(&app, "/", None).await.2);
        assert!(home.contains(&format!("href=\"/viewer/{ENC}\"")));
        assert!(home.contains(&format!("src=\"/_arkw/illustration/{ENC}\"")));
        let (st, _, body) = get(&app, &format!("/viewer/{ENC}"), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(text(body).contains(&format!("src=\"/content/{ENC}\"")));
        let feed = text(get(&app, "/catalog/v2/entries", None).await.2);
        assert!(feed.contains(&format!("href=\"/content/{ENC}\"")));
        // Its main page is reachable, as arkw shows it and as stored.
        let (_, h, _) = get(&app, &format!("/content/{ENC}"), None).await;
        let main = h[header::LOCATION].to_str().unwrap().to_owned();
        assert!(main.starts_with(&format!("/content/{ENC}/")), "{main}");
        assert_eq!(get(&app, &main, None).await.0, StatusCode::OK);
        let raw = main
            .replace("/content/", "/raw/")
            .replacen(ENC, &format!("{ENC}/content"), 1);
        assert_eq!(get(&app, &raw, None).await.0, StatusCode::OK);
    }

    /// Resuming a download of an archive that has since been replaced.
    #[tokio::test]
    async fn if_range() {
        let Some(app) = app() else { return };
        let uri = format!("/raw/{BOOK}/content/index.html");
        let (_, h, full) = get(&app, &uri, None).await;
        let etag = h[header::ETAG].to_str().unwrap().to_owned();
        for (tag, want) in [
            (etag.as_str(), StatusCode::PARTIAL_CONTENT),
            ("\"older\"", StatusCode::OK),
        ] {
            let req = Request::get(&uri)
                .header("range", "bytes=0-9")
                .header("if-range", tag)
                .body(Body::empty())
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), want, "{tag}");
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            let len = if want == StatusCode::OK {
                full.len()
            } else {
                10
            };
            assert_eq!(body.len(), len, "{tag}");
        }
    }

    /// The phone layout's markup: what the stylesheet folds, shows and hides.
    #[tokio::test]
    async fn phone_markup() {
        let Some(app) = app() else { return };
        let page = |uri: String, hdr: Option<(&'static str, &'static str)>| {
            let app = app.clone();
            async move { String::from_utf8(get(&app, &uri, hdr).await.2).unwrap() }
        };

        // Random and the theme switch fold behind "Menu" (a popover: no JS).
        let html = page(format!("/viewer/{BOOK}"), None).await;
        let (bar, menu) = html
            .split_once("<div id=\"barmenu\" popover>")
            .expect("the menu");
        assert!(bar.contains("popovertarget=\"barmenu\""), "{bar}");
        let (menu, _) = menu.split_once("</div>").unwrap();
        assert!(menu.contains("class=\"random\"") && menu.contains("class=\"seg\""));

        // The toolbar colour follows a forced theme, in the viewer too.
        for uri in ["/".to_string(), format!("/viewer/{BOOK}")] {
            let html = page(uri, Some(("cookie", "arkw_theme=dark"))).await;
            assert!(html.contains("<meta name=\"theme-color\" content=\"#161616\">"));
        }

        // Home takes focus by script, on computers only: `autofocus` raises
        // the on-screen keyboard over the books.
        let html = page("/".into(), None).await;
        assert!(!html.contains("autofocus") && html.contains("/_arkw/home.js"));
        assert_eq!(get(&app, "/_arkw/home.js", None).await.0, StatusCode::OK);

        // Under the viewer's bar a missing page brings no second bar, and its
        // way out leaves the frame. On its own it has the full chrome.
        let missing = format!("/content/{BOOK}/no-such-page");
        let html = page(missing.clone(), Some(("sec-fetch-dest", "iframe"))).await;
        assert!(!html.contains("<header class=\"top\"") && !html.contains("<footer"));
        assert!(html.contains("href=\"/\" target=\"_top\""), "{html}");
        let html = page(missing, None).await;
        assert!(html.contains("<header class=\"top\"") && html.contains("<footer"));

        // Results hold the query and the book, and point at the title matches
        // that sit below them on a narrow screen.
        let html = page("/search?pattern=beginners&books.name=fmhy.net".into(), None).await;
        let (head, _) = html.split_once("</header>").unwrap();
        assert!(
            head.contains("name=\"pattern\" value=\"beginners\""),
            "{head}"
        );
        assert!(
            head.contains("name=\"books.name\" value=\"fmhy.net\""),
            "{head}"
        );
        assert_eq!(
            html.contains("href=\"#by-book\""),
            html.contains("id=\"by-book\"")
        );
        assert!(html.contains("href=\"/search?pattern=beginners\""), "widen");
        // The query is text, never markup.
        let html = page("/search?pattern=%22%3E%3Cb%3E".into(), None).await;
        assert!(html.contains("value=\"&quot;&gt;&lt;b&gt;\""), "{html}");
    }

    /// Public openzim fixture (fetch-test-zims.sh): a modern Wikipedia ZIM
    /// whose index holds bare stems — the style most real ZIMs use.
    #[tokio::test]
    async fn large_uncompressed_entries_are_streamed() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        // The embedded Xapian index: uncompressed and > 1 MiB, so it takes
        // the streaming path. Its bytes must match the file exactly.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/climate.zim");
        let a = zim::Archive::open(path).unwrap();
        let e = a
            .resolve(a.entry_by_path(b'X', "fulltext/xapian").unwrap())
            .unwrap();
        let da = a.direct_access(&e).unwrap().unwrap();
        assert!(
            da.len >= STREAM_MIN,
            "fixture entry must exercise streaming"
        );
        let want = a.raw_range(da.offset, da.len).unwrap();

        let (st, h, body) = get(&app, "/raw/climate/content/X/fulltext/xapian", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h[header::CONTENT_LENGTH], da.len.to_string().as_str());
        assert!(body == want, "streamed body == file bytes");

        // A range spanning a chunk boundary.
        let (s0, s1) = (STREAM_CHUNK - 10, STREAM_CHUNK + 9);
        let (st, h, part) = get(
            &app,
            "/raw/climate/content/X/fulltext/xapian",
            Some(("range", &format!("bytes={s0}-{s1}"))),
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            h[header::CONTENT_RANGE],
            format!("bytes {s0}-{s1}/{}", da.len).as_str()
        );
        assert!(part == want[s0 as usize..=s1 as usize]);
        let (st, _, _) = get(
            &app,
            "/raw/climate/content/X/fulltext/xapian",
            Some(("range", &format!("bytes={}-", da.len + 5))),
        )
        .await;
        assert_eq!(st, StatusCode::RANGE_NOT_SATISFIABLE);
    }

    #[tokio::test]
    async fn search_limits() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        let long = "a".repeat(MAX_QUERY_CHARS + 1);
        let (st, _, _) = get(&app, &format!("/search?pattern={long}"), None).await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "over-long query never reaches Xapian"
        );
        let (st, _, _) = get(&app, &format!("/suggest?content=climate&term={long}"), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let ok = "a".repeat(MAX_QUERY_CHARS);
        assert_eq!(
            get(&app, &format!("/search?pattern={ok}"), None).await.0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn climate_full_text_search() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        // Inflected query reaches the stemmed index, snippets highlight.
        let (st, _, body) = get(
            &app,
            "/search?pattern=glaciers+melted&books.name=climate",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("href=\"/content/climate/"), "{html}");
        assert!(html.contains("<mark>"), "highlighted snippet: {html}");
        let about = html
            .split(" of ")
            .nth(1)
            .and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|n| n.parse::<u32>().ok())
            .expect("a result count");
        assert!(about >= 10, "expected many hits, got {about}");
        // Accent-folded query matches the unaccented index.
        let (_, _, body) = get(
            &app,
            "/search?pattern=gl%C3%A1ciers&books.name=climate",
            None,
        )
        .await;
        assert!(String::from_utf8_lossy(&body).contains("<mark>"));
        // Main page.
        let (st, h, _) = get(&app, "/content/climate", None).await;
        assert!(st.is_redirection());
        assert_eq!(h[header::LOCATION], "/content/climate/index");
    }

    /// Old-namespace (`A/`) archive: content URLs without the namespace work.
    #[tokio::test]
    async fn old_namespace_archive() {
        let Some(app) = app_with("wikibooks_be_old.zim", "wb") else {
            return;
        };
        let (st, h, _) = get(&app, "/content/wb", None).await;
        assert!(st.is_redirection());
        let loc = h[header::LOCATION].to_str().unwrap().to_owned();
        let (st, h, body) = get(&app, &loc, None).await;
        assert_eq!(st, StatusCode::OK, "{loc}");
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html"));
        assert!(body.len() > 1000);
        // No full-text index: found by title, with the start of the page.
        let (st, _, body) = get(
            &app,
            "/search?pattern=%D0%9F%D0%B5%D1%80%D1%88%D0%B0%D1%8F",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&body);
        assert!(
            html.contains("class=\"title\" href=\"/content/wb/"),
            "{html}"
        );
        assert!(html.contains("class=\"snippet\""), "{html}");
    }

    /// The paths of the results on a page, in order (`book/entry`).
    fn result_paths(html: &str) -> Vec<String> {
        html.split("<a class=\"title\" href=\"/content/")
            .skip(1)
            .filter_map(|t| t.split('"').next())
            .map(|p| {
                let p = p.replace("&amp;", "&");
                percent_encoding::percent_decode_str(&p)
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .collect()
    }

    /// testdata/search_queries.tsv: what people type, and the page that has to
    /// come first. docs/SEARCH.md has the same table with 1.1.0's results.
    #[tokio::test]
    async fn search_queries() {
        let books: Vec<(&str, &str)> = [
            ("climate.zim", "climate"),
            ("fmhy.zim", "fmhy"),
            ("wikibooks_be_old.zim", "wikibooks_be_old"),
        ]
        .into_iter()
        .filter(|(f, _)| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures")
                .join(f)
                .exists()
        })
        .collect();
        let Some(app) = app_many(&books) else { return };
        let has = |b: &str| books.iter().any(|(_, n)| *n == b);
        let enc = |s: &str| {
            percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
        };
        let mut wrong = Vec::new();
        let mut asked = 0;
        for line in include_str!("../testdata/search_queries.tsv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let [_, scope, query, expected] = line.split('\t').collect::<Vec<_>>()[..] else {
                panic!("four columns: {line}");
            };
            if (scope != "*" && !has(scope))
                || (expected != "-" && !has(expected.split('/').next().unwrap()))
            {
                continue;
            }
            asked += 1;
            let mut url = format!("/search?pattern={}", enc(query));
            if scope != "*" {
                url.push_str(&format!("&books.name={scope}"));
            }
            let (st, _, body) = get(&app, &url, None).await;
            assert_eq!(st, StatusCode::OK, "{query}");
            let first = result_paths(&String::from_utf8_lossy(&body))
                .into_iter()
                .next()
                .unwrap_or("-".into());
            let first = first.trim_end_matches(".html");
            // `book/*end`: any page of the book ending like this.
            let good = match expected.split_once('*') {
                Some((start, end)) => first.starts_with(start) && first.ends_with(end),
                None => first == expected,
            };
            if !good {
                wrong.push(format!("{query} ({scope}): {first}, not {expected}"));
            }
        }
        assert!(asked > 0, "no query fits the fixtures");
        assert!(wrong.is_empty(), "{} of {asked}: {wrong:#?}", wrong.len());
    }

    /// Pages follow on from each other: nothing twice, nothing skipped, and the
    /// last one is where the count says.
    #[tokio::test]
    async fn search_paging() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        for query in ["glaciers", "hurricane"] {
            let mut seen = Vec::new();
            let mut start = 0;
            let total = loop {
                let url = format!("/search?pattern={query}&pageLength=40&start={start}");
                let (_, _, body) = get(&app, &url, None).await;
                let html = String::from_utf8_lossy(&body).into_owned();
                let page = result_paths(&html);
                assert!(!page.is_empty(), "{url}");
                seen.extend(page);
                start += 40;
                if !html.contains("rel=\"next\"") {
                    let count = html.split(" of ").nth(1).unwrap();
                    let count = count.split('<').next().unwrap().replace(',', "");
                    break count.trim().parse::<usize>().unwrap();
                }
            };
            assert_eq!(seen.len(), total, "{query}: the count is true");
            let unique: std::collections::HashSet<_> = seen.iter().collect();
            assert_eq!(unique.len(), total, "{query}: nothing twice");
        }
    }

    /// Odd input finds something or says it found nothing; never an error page.
    #[tokio::test]
    async fn search_odd_input() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        for q in [
            "the",
            "a",
            "+",
            "-",
            "AND",
            "NOT+ice",
            "%22",
            "%00",
            "%22%22",
            "(",
            "%F0%9F%98%80",
            "*",
            "ice*",
            "%20",
            "x:y",
            "%22no+such+phrase%22",
            "zzqqxx+qqzzxx",
        ] {
            let (st, _, body) = get(&app, &format!("/search?pattern={q}"), None).await;
            assert_eq!(st, StatusCode::OK, "{q}");
            let html = String::from_utf8_lossy(&body);
            assert!(!html.contains("class=\"error\""), "{q}: {html}");
        }
        // An excluded word stays excluded, in titles too.
        let (_, _, body) = get(&app, "/search?pattern=climate+-change&pageLength=140", None).await;
        let paths = result_paths(&String::from_utf8_lossy(&body));
        assert!(!paths.is_empty() && !paths.contains(&"climate/Climate_change".into()));
        // Words that aren't their own stem are marked too (`climat`, `chang`).
        let (_, _, body) = get(&app, "/search?pattern=climate+change", None).await;
        let html = String::from_utf8_lossy(&body).to_lowercase();
        assert!(html.contains("<mark>climate</mark>") && html.contains("<mark>change</mark>"));
        // A misspelt word is replaced, and the page says so.
        let (_, _, body) = get(&app, "/search?pattern=permafost", None).await;
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("<strong>permafrost</strong>"), "{html}");
        // No page has them all: some of the words will do, and the page says so.
        let (_, _, body) = get(&app, "/search?pattern=permafrost+thunberg+gaia+ipcc", None).await;
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("No page has all of these words"), "{html}");
    }

    /// Suggestions: the exact title first, then titles that start like it;
    /// synonyms, words inside a title and typing mistakes find the page too.
    #[tokio::test]
    async fn suggestion_order() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };
        for (term, path) in [
            ("climate change", "Climate_change"),
            ("CLIMATE CHANGE", "Climate_change"),
            ("ipcc", "Intergovernmental_Panel_on_Climate_Change"),
            ("thunberg", "Greta_Thunberg"),
            ("corinne le quere", "Corinne_Le_Quéré"),
            ("permafost", "Permafrost"),
        ] {
            let url = format!("/suggest?content=climate&term={}", term.replace(' ', "+"));
            let (st, _, body) = get(&app, &url, None).await;
            assert_eq!(st, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let first = v[0]["path"].as_str().unwrap_or("nothing");
            assert_eq!(first.trim_end_matches(".html"), path, "{term}: {v}");
            assert_eq!(v.as_array().unwrap().last().unwrap()["kind"], "pattern");
        }
    }

    /// The OPDS catalog (v2 + v1 legacy) against a single book.
    #[tokio::test]
    async fn opds_catalog() {
        let Some(app) = app() else { return };

        // Navigation root lists the sub-feeds and the search description.
        let (st, h, body) = get(&app, "/catalog/v2/root.xml", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("kind=navigation"));
        let root = String::from_utf8_lossy(&body);
        assert!(root.contains("OPDS Catalog Root"), "{root}");
        assert!(root.contains("href=\"/catalog/v2/entries\""), "{root}");
        assert!(root.contains("href=\"/catalog/v2/searchdescription.xml\""));

        // Acquisition feed: one entry, OpenSearch paging counts, the book's
        // uuid, an HTML link into the content, and the article count.
        let (st, h, body) = get(&app, "/catalog/v2/entries", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("kind=acquisition"));
        let feed = String::from_utf8_lossy(&body);
        assert!(feed.contains("<totalResults>1</totalResults>"), "{feed}");
        assert!(feed.contains("<title>fmhy.net</title>"), "{feed}");
        assert!(
            feed.contains(&format!("href=\"/content/{BOOK}\"")),
            "{feed}"
        );
        assert!(feed.contains("<articleCount>36</articleCount>"), "{feed}");
        assert!(feed.contains("urn:uuid:"), "{feed}");

        // The same uuid resolves as a standalone entry document.
        let uuid = first_uuid(&body);
        let (st, h, body) = get(&app, &format!("/catalog/v2/entry/{uuid}"), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("type=entry"));
        let entry = String::from_utf8_lossy(&body);
        assert!(entry.contains(&format!("urn:uuid:{uuid}")), "{entry}");
        assert!(
            entry.contains("xmlns=\"http://www.w3.org/2005/Atom\""),
            "{entry}"
        );
        assert_eq!(
            get(
                &app,
                "/catalog/v2/entry/00000000-0000-0000-0000-000000000000",
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );

        // Partial entries carry only an alternate link, no summary/counts.
        let (_, _, body) = get(&app, "/catalog/v2/partial_entries", None).await;
        let partial = String::from_utf8_lossy(&body);
        assert!(
            partial.contains(&format!("href=\"/catalog/v2/entry/{uuid}\"")),
            "{partial}"
        );
        assert!(!partial.contains("<articleCount>"), "{partial}");

        // OpenSearch description advertises the entries template.
        let (st, h, body) = get(&app, "/catalog/v2/searchdescription.xml", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("opensearchdescription"));
        assert!(String::from_utf8_lossy(&body).contains("/catalog/v2/entries?q="));

        // v1 (legacy kiwix) feeds share the acquisition shape.
        let (st, _, body) = get(&app, "/catalog/root.xml", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("<title>fmhy.net</title>"));
        let (st, _, _) = get(&app, "/catalog/search?q=fmhy", None).await;
        assert_eq!(st, StatusCode::OK);
    }

    /// Catalog facets, filters and illustration, against a book that has a
    /// `_category:` tag and an illustration (climate).
    #[tokio::test]
    async fn opds_catalog_facets() {
        let Some(app) = app_with("climate.zim", "climate") else {
            return;
        };

        // The category facet names wikipedia and links to a filtered feed.
        let (st, _, body) = get(&app, "/catalog/v2/categories", None).await;
        assert_eq!(st, StatusCode::OK);
        let cats = String::from_utf8_lossy(&body);
        assert!(cats.contains("<title>wikipedia</title>"), "{cats}");
        assert!(cats.contains("category=wikipedia"), "{cats}");

        // The language facet names eng with a dc:language tag.
        let (_, _, body) = get(&app, "/catalog/v2/languages", None).await;
        let langs = String::from_utf8_lossy(&body);
        assert!(langs.contains("<dc:language>eng</dc:language>"), "{langs}");

        // Filtering by category keeps the book; an unknown one empties the feed.
        let (_, _, body) = get(&app, "/catalog/v2/entries?category=wikipedia", None).await;
        assert!(String::from_utf8_lossy(&body).contains("<totalResults>1</totalResults>"));
        let (_, _, body) = get(&app, "/catalog/v2/entries?category=nope", None).await;
        assert!(String::from_utf8_lossy(&body).contains("<totalResults>0</totalResults>"));

        // The 48×48 illustration is a PNG; any other size is a 404.
        let (_, _, body) = get(&app, "/catalog/v2/entries", None).await;
        let uuid = first_uuid(&body);
        let (st, h, png) = get(
            &app,
            &format!("/catalog/v2/illustration/{uuid}/?size=48"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "image/png");
        assert_eq!(&png[..4], b"\x89PNG", "PNG magic");
        assert_eq!(
            get(
                &app,
                &format!("/catalog/v2/illustration/{uuid}/?size=96"),
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }

    /// `/search?format=xml`: the OpenSearch RSS results document.
    #[tokio::test]
    async fn opensearch_rss_results() {
        let Some(app) = app() else { return };

        let (st, h, body) = get(
            &app,
            "/search?pattern=torrent&books.name=fmhy.net&format=xml&pageLength=3",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/rss+xml"));
        let rss = String::from_utf8_lossy(&body);
        assert!(rss.contains("<rss") && rss.contains("<channel>"), "{rss}");
        assert!(rss.contains("opensearch:totalResults"), "{rss}");
        // Responses are 1-based per OpenSearch (page 1 → startIndex 1).
        assert!(
            rss.contains("<opensearch:startIndex>1</opensearch:startIndex>"),
            "{rss}"
        );
        assert!(rss.contains("<item>"), "{rss}");
        // Snippet markers become escaped <b> tags, not raw control characters.
        assert!(rss.contains("&lt;b&gt;"), "{rss}");
        assert!(!rss.contains('\u{1}'), "raw markers leaked: {rss}");
        assert!(rss.contains(&format!("/content/{BOOK}/")), "{rss}");

        // The OpenSearch description for /search points back at it.
        let (st, _, body) = get(&app, "/search/searchdescription.xml", None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("/search?pattern="));

        // An unknown format is a 400, not a silent fallback.
        assert_eq!(
            get(&app, "/search?pattern=x&format=json", None).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    /// Multi-book selection and the relevance merge across two indexed books.
    #[tokio::test]
    async fn multi_book_search() {
        let Some(app) = app_many(&[("fmhy.zim", "fmhy.net"), ("climate.zim", "climate")]) else {
            return;
        };

        // Both books selected by name: hits from each are in one list
        // and each hit is labelled with its book.
        let (st, _, body) = get(
            &app,
            "/search?pattern=download&books.name=fmhy.net&books.name=climate&pageLength=20",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("/content/fmhy.net/"), "fmhy hits: {html}");
        assert!(html.contains("/content/climate/"), "climate hits: {html}");

        assert!(
            html.contains("id=\"by-book\""),
            "narrow to one book: {html}"
        );

        // The RSS form of the merged search is also valid and spans both books.
        let (_, _, body) = get(
            &app,
            "/search?pattern=download&books.name=fmhy.net&books.name=climate&format=xml&pageLength=20",
            None,
        )
        .await;
        let rss = String::from_utf8_lossy(&body);
        assert!(
            rss.contains("/content/fmhy.net/") && rss.contains("/content/climate/"),
            "{rss}"
        );

        // Home filters: two categories → chips; a category filter narrows
        // the shelf to that category's books only.
        let (_, _, body) = get(&app, "/", None).await;
        let home = String::from_utf8_lossy(&body);
        assert!(
            home.contains("href=\"/?category=wikipedia\""),
            "category chip: {home}"
        );
        let (_, _, body) = get(&app, "/?category=wikipedia", None).await;
        let home = String::from_utf8_lossy(&body);
        assert!(home.contains("href=\"/viewer/climate\""));
        assert!(!home.contains("href=\"/viewer/fmhy.net\""), "filtered out");
        let (_, _, body) = get(&app, "/?category=other", None).await;
        let home = String::from_utf8_lossy(&body);
        assert!(
            home.contains("href=\"/viewer/fmhy.net\"")
                && !home.contains("href=\"/viewer/climate\"")
        );

        // Selecting by uuid works, and an unknown id is a 404 (like kiwix).
        // climate is the only book with the wikipedia category, so this isolates it.
        let (_, _, body) = get(&app, "/catalog/v2/entries?category=wikipedia", None).await;
        let uuid = first_uuid(&body);
        let (st, _, _) = get(
            &app,
            &format!("/search?pattern=climate&books.id={uuid}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            get(
                &app,
                "/search?pattern=x&books.id=00000000-0000-0000-0000-000000000000",
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }
}
