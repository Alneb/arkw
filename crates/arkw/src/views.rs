//! HTML rendering (Maud). **Interim, Phase-1 UI**: functional and tidy, but the
//! real look is designed from scratch in Phase 3 (`docs/UI.md`). Keep markup
//! semantic so the Phase-3 stylesheet can restyle without rewriting handlers.

use std::sync::Arc;

use axum::http::StatusCode;
use maud::{html, Markup, PreEscaped, DOCTYPE};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::library::{Book, Library};
use crate::routes::{content_url, SearchResults};

pub const STYLE_CSS: &str = include_str!("style.css");

/// The favicon: a plain document tile, drawn as a scalable SVG so it needs no
/// raster assets. Neutral — no distinct visual identity (reverted Phase-3).
pub const FAVICON_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\">\
<rect width=\"32\" height=\"32\" rx=\"6\" fill=\"#3a5a8c\"/>\
<rect x=\"9\" y=\"8\" width=\"14\" height=\"3\" rx=\"1.5\" fill=\"#fff\"/>\
<rect x=\"9\" y=\"14.5\" width=\"14\" height=\"3\" rx=\"1.5\" fill=\"#fff\"/>\
<rect x=\"9\" y=\"21\" width=\"9\" height=\"3\" rx=\"1.5\" fill=\"#fff\"/>\
</svg>";

/// Bumped whenever the in-book bar's markup/style changes, so the salted ETag
/// (see `routes::content`) invalidates pages cached with an older bar.
pub const BOOK_BAR_VERSION: u32 = 3;

/// Style for the in-book bar. Fully self-contained and scoped under `#__arkw`
/// with `!important`, because it is injected into a book's own page and must
/// not inherit from — or leak into — the book's CSS. Colours are the arkw
/// palette, hard-coded (the book page does not load `/_arkw/style.css`).
const BOOK_BAR_CSS: &str = "\
#__arkw{position:fixed!important;right:12px!important;bottom:12px!important;z-index:2147483000!important;all:initial;font-family:system-ui,sans-serif!important;}\
#__arkw summary{list-style:none;cursor:pointer;display:inline-flex;align-items:center;gap:.4em;background:#1d1c1a;color:#fbfaf7;font-weight:700;letter-spacing:.04em;padding:.45em .8em;border-radius:999px;box-shadow:0 2px 10px rgba(0,0,0,.3);font-size:14px;}\
#__arkw summary::-webkit-details-marker{display:none;}\
#__arkw[open] summary{border-bottom-left-radius:4px;border-bottom-right-radius:4px;}\
#__arkw .p{position:absolute;right:0;bottom:100%;margin-bottom:8px;background:#fff;color:#1d1c1a;border:1px solid #e6e2da;border-radius:12px;box-shadow:0 6px 24px rgba(0,0,0,.25);padding:10px;width:min(78vw,320px);display:flex;flex-direction:column;gap:8px;font-size:14px;}\
#__arkw .p a{color:#3a5a8c;text-decoration:none;font-weight:600;}\
#__arkw .t{color:#6b6760;font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}\
#__arkw input[type=search]{width:100%;box-sizing:border-box;padding:.45em .6em;border:1px solid #e6e2da;border-radius:8px;font:inherit;font-size:14px;}\
@media (prefers-color-scheme:dark){#__arkw .p{background:#1f1e1b;color:#ebe8e2;border-color:#2e2c28;}#__arkw .p a{color:#8fb0e3;}#__arkw input[type=search]{background:#161614;color:#ebe8e2;border-color:#2e2c28;}#__arkw .t{color:#9a958c;}}";

/// The in-book bar: a collapsed "arkw" pill (bottom-right) that opens to a
/// Library link and a search scoped to this book. Pure HTML — the `<details>`
/// element toggles with no JavaScript.
fn book_bar(name: &str, title: &str) -> String {
    html! {
        style { (PreEscaped(BOOK_BAR_CSS)) }
        details id="__arkw" {
            summary { "arkw" }
            div.p {
                a href="/" { "↩ Library" }
                div.t { (title) }
                form action="/search" method="get" {
                    input type="hidden" name="books.name" value=(name);
                    input type="search" name="pattern"
                        placeholder="Search in this book…" aria-label="Search in this book";
                }
            }
        }
    }
    .into_string()
}

/// Inject the in-book bar into a served HTML page, just before `</body>` (or
/// appended if there is none). The book's own markup and styles are left
/// untouched; only the isolated bar is added.
pub fn inject_book_bar(mut body: Vec<u8>, name: &str, title: &str) -> Vec<u8> {
    let snippet = book_bar(name, title);
    let snippet = snippet.as_bytes();
    // Find the last `</body>` case-insensitively by scanning the raw bytes —
    // no full lowercased copy of the page. `rposition` over `windows` searches
    // from the end, so it stops at the trailing tag after reading little.
    match body
        .windows(7)
        .rposition(|w| w.eq_ignore_ascii_case(b"</body>"))
    {
        Some(pos) => {
            body.splice(pos..pos, snippet.iter().copied());
            body
        }
        None => {
            body.extend_from_slice(snippet);
            body
        }
    }
}

/// The shared page chrome. `header_search` shows the compact search field in
/// the top bar — on for every page except the home page, which leads with its
/// own search hero instead (so the field is never shown twice).
fn page(title: &str, header_search: bool, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · arkw" }
                link rel="stylesheet" href="/_arkw/style.css";
                link rel="icon" type="image/svg+xml" href="/_arkw/favicon.svg";
                meta name="theme-color" content="#3a5a8c";
                // Browsers offer "add search engine" from this.
                link rel="search" type="application/opensearchdescription+xml" title="arkw" href="/search/searchdescription.xml";
            }
            body {
                header.top {
                    a.brand href="/" { "arkw" }
                    @if header_search {
                        form.search action="/search" method="get" {
                            input type="search" name="pattern" placeholder="Search all books…" aria-label="Search";
                        }
                    }
                }
                main { (body) }
                // AGPL-3.0 §13: offer the source to everyone using the service.
                footer.site {
                    "arkw " (env!("CARGO_PKG_VERSION")) " · "
                    a href=(env!("CARGO_PKG_REPOSITORY")) { "source" }
                    " (AGPL-3.0)"
                }
            }
        }
    }
}

/// The library front door: a search hero, then the shelf. The shelf is grouped
/// into sections by `_category:` when the library spans more than one category
/// (a shape-based choice, not a mode switch); a single-category or
/// category-less library gets one flat grid.
pub fn home(lib: &Library) -> Markup {
    let n = lib.len();
    let books = plural(n, "book", "books");
    let groups = group_by_category(lib);
    page(
        "Library",
        false,
        html! {
            section.hero {
                p.hero-sub { "Offline library · " (n) " " (books) }
                form.hero-search action="/search" method="get" {
                    input type="search" name="pattern"
                        placeholder=(format!("Search {n} {books}…"))
                        aria-label="Search all books" autofocus;
                    button type="submit" { "Search" }
                }
            }
            @if n == 0 {
                p.empty { "No ZIM archives found yet. New files in the library folder appear here automatically." }
            } @else if groups.len() <= 1 {
                ul.books { @for b in lib.books() { li { (book_card(b)) } } }
            } @else {
                @for (cat, books) in &groups {
                    section.shelf {
                        h2.shelf-head { (cat) " " small { (books.len()) } }
                        ul.books { @for b in books { li { (book_card(b)) } } }
                    }
                }
            }
        },
    )
}

/// "1 book" / "3 books".
fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else {
        many
    }
}

/// Group the shelf by `_category:`, keyed by a display name; books without a
/// category fall under "Other", which always sorts last.
fn group_by_category(lib: &Library) -> Vec<(String, Vec<&Arc<Book>>)> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, Vec<&Arc<Book>>> = BTreeMap::new();
    for b in lib.books() {
        let key = b
            .category()
            .map(prettify_category)
            .unwrap_or_else(|| "Other".to_string());
        map.entry(key).or_default().push(b);
    }
    let mut out: Vec<_> = map.into_iter().collect();
    out.sort_by(|a, b| (a.0 == "Other", &a.0).cmp(&(b.0 == "Other", &b.0)));
    out
}

/// `wikipedia` → "Wikipedia", `stack_exchange` → "Stack Exchange".
fn prettify_category(cat: &str) -> String {
    cat.split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn book_card(b: &Book) -> Markup {
    html! {
        a.book href=(format!("/content/{}", b.name)) {
            @if b.meta.illustration.is_some() {
                img src=(format!("/_arkw/illustration/{}", b.name)) alt="" width="48" height="48" loading="lazy";
            } @else {
                span.noicon { (b.title().chars().next().unwrap_or('?')) }
            }
            span.meta {
                strong { (b.title()) }
                @if let Some(d) = &b.meta.description { span.desc { (d) } }
                span.facts {
                    @if let Some(c) = &b.meta.creator { (c) " · " }
                    @if let Some(l) = &b.meta.language { (l) " · " }
                    @if let Some(d) = &b.meta.date { (d) " · " }
                    (human_size(b.archive.file_len()))
                }
            }
        }
    }
}

pub fn search(r: &SearchResults) -> Markup {
    let shown_to = r.start as usize + r.hits.len();
    // Show which book a hit is from only when several books were searched.
    let multi = r.multi;
    page(
        &format!("Search: {}", r.pattern),
        true,
        html! {
            h1 { "Results for “" (r.pattern) "”" }
            @if let Some(s) = &r.label { p.note { "In: " code { (s) } } }
            @for e in &r.errors { p.error { (e) } }
            @if r.pattern.is_empty() {
                p.empty { "Type something to search for." }
            } @else if r.hits.is_empty() && r.title_groups.is_empty() {
                p.empty { "Nothing matched." }
            }
            @if !r.title_groups.is_empty() {
                aside.titles {
                    @for g in &r.title_groups {
                        section.hits {
                            h2 {
                                @if g.has_fts { "Titles" } @else { "Titles (no full-text index)" }
                                @if multi { " — " (g.book.title()) }
                            }
                            ol { @for e in &g.hits { li { a href=(content_url(&g.book.name, &e.path)) { (e.title) } } } }
                        }
                    }
                }
            }
            @if !r.hits.is_empty() {
                p.note {
                    "Results " (r.start + 1) "–" (shown_to) " of about " (r.estimated)
                }
                ol.results start=(r.start + 1) {
                    @for h in &r.hits {
                        li {
                            a.title href=(content_url(&h.book.name, &h.hit.path)) { (h.hit.title) }
                            @if let Some(snip) = &h.hit.snippet { p.snippet { (snippet_html(snip)) } }
                            p.meta {
                                @if multi { span.book { (h.book.title()) } " · " }
                                @if let Some(n) = h.hit.word_count { (n) " words · " }
                                (h.hit.percent) "%"
                            }
                        }
                    }
                }
                nav.pager {
                    @if r.start > 0 {
                        a rel="prev" href=(page_href(r, r.start.saturating_sub(r.page_len))) { "← Previous" }
                    }
                    @if (shown_to as u64) < r.estimated && r.hits.len() == r.page_len as usize {
                        a rel="next" href=(page_href(r, r.start + r.page_len)) { "Next →" }
                    }
                }
            }
        },
    )
}

/// HTML for a snippet: escape the text, then turn Xapian's match markers
/// (control bytes, untouched by escaping) into `<mark>`.
fn snippet_html(snippet: &str) -> PreEscaped<String> {
    let escaped = html! { (snippet) }.into_string();
    PreEscaped(
        escaped
            .replace(xapian_sys::MATCH_START, "<mark>")
            .replace(xapian_sys::MATCH_END, "</mark>"),
    )
}

/// `/search` URL for another page of the same query.
fn page_href(r: &SearchResults, start: u32) -> String {
    let enc = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    let mut href = format!(
        "/search?pattern={}&start={start}&pageLength={}",
        enc(&r.pattern),
        r.page_len
    );
    for (k, v) in &r.select_params {
        href.push_str(&format!("&{}={}", enc(k), enc(v)));
    }
    href
}

pub fn error_page(status: StatusCode, msg: &str) -> Markup {
    page(
        status.canonical_reason().unwrap_or("Error"),
        true,
        html! {
            h1 { (status.as_u16()) " — " (status.canonical_reason().unwrap_or("Error")) }
            p { (msg) }
            p { a href="/" { "Back to the library" } }
        },
    )
}

/// 1536 → "1.5 KB" (binary multiples, one decimal).
fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes() {
        assert_eq!(super::human_size(512), "512 B");
        assert_eq!(super::human_size(1536), "1.5 KB");
        assert_eq!(super::human_size(127 * 1024 * 1024 * 1024), "127.0 GB");
    }
}
