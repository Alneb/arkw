//! HTML rendering (Maud). **Interim, Phase-1 UI**: functional and tidy, but the
//! real look is designed from scratch in Phase 3 (`docs/UI.md`). Keep markup
//! semantic so the Phase-3 stylesheet can restyle without rewriting handlers.

use axum::http::StatusCode;
use maud::{html, Markup, PreEscaped, DOCTYPE};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::library::{Book, Library};
use crate::routes::{content_url, SearchResults};

pub const STYLE_CSS: &str = include_str!("style.css");

fn page(title: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · arkw" }
                link rel="stylesheet" href="/_arkw/style.css";
                // Browsers offer "add search engine" from this.
                link rel="search" type="application/opensearchdescription+xml" title="arkw" href="/search/searchdescription.xml";
            }
            body {
                header.top {
                    a.brand href="/" { "arkw" }
                    form.search action="/search" method="get" {
                        input type="search" name="pattern" placeholder="Search all books…" aria-label="Search";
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

pub fn home(lib: &Library) -> Markup {
    page(
        "Library",
        html! {
            h1 { "Library" small { " · " (lib.len()) " books" } }
            @if lib.len() == 0 {
                p.empty { "No ZIM archives found yet. New files in the library folder appear here automatically." }
            }
            ul.books {
                @for b in lib.books() { li { (book_card(b)) } }
            }
        },
    )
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
