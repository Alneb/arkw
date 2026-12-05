//! HTML rendering (Maud) — the Phase-3 UI (`docs/UI.md`, "Look" section).
//!
//! Everything is server-rendered and works with no JavaScript: the theme
//! switch and the home filters are plain links, the in-book UI is plain HTML.
//! Markup stays semantic; `style.css` carries the whole look.

use std::sync::{Arc, LazyLock};

use axum::http::StatusCode;
use maud::{html, Markup, PreEscaped, DOCTYPE};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::library::{Book, Library};
use crate::routes::{content_url, HomeQuery, SearchResults};
use crate::theme::{self, RequestCtx, Theme};

pub const STYLE_CSS: &str = include_str!("style.css");

/// The favicon / logo mark: an open book, white on an indigo→violet tile.
/// Scalable SVG, so no raster assets.
pub const FAVICON_SVG: &str = concat!(
    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\">",
    "<defs><linearGradient id=\"g\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"1\">",
    "<stop offset=\"0\" stop-color=\"#6366f1\"/><stop offset=\"1\" stop-color=\"#8b5cf6\"/>",
    "</linearGradient></defs>",
    "<rect width=\"32\" height=\"32\" rx=\"8\" fill=\"url(#g)\"/>",
    "<path d=\"M16 10.5c-2.2-1.6-5-2.2-8-2v13c3-.2 5.8.4 8 2 2.2-1.6 5-2.2 8-2v-13c-3-.2-5.8.4-8 2z\" ",
    "fill=\"none\" stroke=\"#fff\" stroke-width=\"2\" stroke-linejoin=\"round\"/>",
    "<path d=\"M16 10.5v13\" stroke=\"#fff\" stroke-width=\"2\"/></svg>"
);

/// Inline icons (24×24, stroked with `currentColor`), so they follow the
/// theme with no image requests.
mod icon {
    macro_rules! svg {
        ($body:expr) => {
            concat!(
                "<svg class=\"i\" viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" ",
                "stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" ",
                "stroke-linejoin=\"round\" aria-hidden=\"true\">",
                $body,
                "</svg>"
            )
        };
    }
    pub const SEARCH: &str =
        svg!("<circle cx=\"11\" cy=\"11\" r=\"7\"/><path d=\"m20 20-3.6-3.6\"/>");
    pub const SUN: &str = svg!("<circle cx=\"12\" cy=\"12\" r=\"4\"/><path d=\"M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4\"/>");
    pub const MOON: &str =
        svg!("<path d=\"M20.5 14.1A8.5 8.5 0 1 1 9.9 3.5a6.8 6.8 0 0 0 10.6 10.6z\"/>");
    pub const AUTO: &str = svg!("<circle cx=\"12\" cy=\"12\" r=\"8.5\"/><path d=\"M12 3.5a8.5 8.5 0 0 1 0 17z\" fill=\"currentColor\"/>");
    pub const SHUFFLE: &str =
        svg!("<path d=\"M16 3h5v5M4 20 21 3M21 16v5h-5M15 15l6 6M4 4l5 5\"/>");
}

/// The logo mark at a given pixel size (same drawing as the favicon).
fn logo(px: u32) -> Markup {
    html! {
        img.logo src="/_arkw/favicon.svg" alt="" width=(px) height=(px);
    }
}

// ── in-book UI ─────────────────────────────────────────────────────────────

/// Bumped whenever the in-book UI's markup/style changes, so the salted ETag
/// (see `routes::etag`) invalidates pages cached with an older version.
pub const BOOK_UI_VERSION: u32 = 4;

/// Height of the in-book top bar; the book's page is pushed down by this much.
const BAR_H: &str = "44px";

/// Style for the in-book top bar. It is injected into a book's own page, so
/// it must neither inherit from nor leak into the book's CSS:
/// - every rule is scoped under `§` (expanded to `#__arkw#__arkw`, a doubled id
///   so it out-ranks the book's own id selectors),
/// - every bar element starts from `all:unset` (SVG internals excluded — `d`
///   and `fill` are CSS properties a reset would wipe),
/// - colours are hard-coded with `light-dark()`; the bar's `color-scheme`
///   (set inline per theme) picks the side.
const BOOK_UI_CSS_RAW: &str = "\
§{all:initial;position:fixed!important;top:0!important;left:0!important;right:0!important;z-index:2147483000!important;\
height:44px;box-sizing:border-box;display:flex;align-items:center;gap:6px;padding:0 10px;\
font:14px/1.2 system-ui,-apple-system,'Segoe UI',Roboto,sans-serif;\
background:light-dark(rgba(255,255,255,.92),rgba(18,18,24,.92));color:light-dark(#16161d,#ececf1);\
border-bottom:1px solid light-dark(#e4e4ea,#26262f);backdrop-filter:saturate(1.4) blur(10px);-webkit-backdrop-filter:saturate(1.4) blur(10px);}\
§ :where(*:not(svg,svg *)){all:unset;box-sizing:border-box;}\
§ svg.i{display:block;flex:none;width:18px;height:18px;}\
§ a{cursor:pointer;display:flex;align-items:center;gap:8px;color:inherit;border-radius:8px;padding:6px 8px;white-space:nowrap;}\
§ a:hover{background:light-dark(#f0f0f4,#1f1f28);}\
§ a:focus-visible,§ input:focus-visible{outline:2px solid light-dark(#4f46e5,#8b87ff);outline-offset:1px;}\
§ .home{font-weight:750;letter-spacing:-.01em;}\
§ .home img{display:block;width:22px;height:22px;border-radius:6px;}\
§ .sep{width:1px;height:20px;background:light-dark(#e4e4ea,#2e2e38);flex:none;}\
§ .book{min-width:0;flex:0 1 auto;font-weight:600;}\
§ .book img{display:block;width:20px;height:20px;border-radius:4px;flex:none;}\
§ .book span{overflow:hidden;text-overflow:ellipsis;}\
§ form{display:flex;align-items:center;gap:6px;flex:1 1 220px;max-width:420px;margin-left:auto;height:32px;padding:0 10px;\
border-radius:999px;background:light-dark(#f0f0f4,#1c1c24);border:1px solid light-dark(#e4e4ea,#2a2a34);color:light-dark(#63636f,#9a9aa8);}\
§ form:focus-within{border-color:light-dark(#4f46e5,#8b87ff);}\
§ input{flex:1;min-width:0;height:100%;color:light-dark(#16161d,#ececf1);font:inherit;}\
§ input::placeholder{color:light-dark(#8a8a96,#7c7c8a);}\
§ .ic{padding:7px;color:light-dark(#4a4a55,#b4b4c0);}\
§ .seg{display:flex;gap:2px;padding:2px;border-radius:999px;background:light-dark(#f0f0f4,#1c1c24);}\
§ .seg a{padding:5px;border-radius:999px;color:light-dark(#63636f,#9a9aa8);}\
§ .seg a[aria-current]{background:light-dark(#fff,#2c2c38);color:light-dark(#4f46e5,#a5a2ff);box-shadow:0 1px 2px rgba(0,0,0,.15);}\
@media (max-width:640px){§ .book span,§ .home span{display:none;}§ .sep{display:none;}}";

/// `BOOK_UI_CSS_RAW` with the scope placeholder expanded (built once).
static BOOK_UI_CSS: LazyLock<String> =
    LazyLock::new(|| BOOK_UI_CSS_RAW.replace('§', "#__arkw#__arkw"));

/// Dark mode for a book's own page. Books are arbitrary HTML with their own
/// hard-coded colours, so instead of restyling them the whole page is
/// inverted (hue-rotated back so colours keep their hue) and media is
/// inverted again so photos look right. "Media" includes inline-style
/// `url(…)` backgrounds (image tiles), but not CSS gradients, which are
/// decoration and should darken with the page. `invert(.9)` lands on a soft
/// near-black rather than pure black and dims media slightly — the usual dark
/// reading treatment. A filter on the root element is the one place it does
/// *not* break `position:fixed` (spec: the root is exempt from becoming a
/// containing block), so the bar stays pinned; the bar is counter-inverted
/// like media and so shows its own dark palette.
const BOOK_DARK_CSS: &str = "\
html{filter:invert(.9) hue-rotate(180deg)!important;background:#fff;}\
img,video,canvas,iframe,embed,object,svg image,[style*=\"url(\"],#__arkw#__arkw{filter:invert(1) hue-rotate(180deg)!important;}";

/// Everything injected into a book page for the reader's theme: the bar's
/// style, the page offset for the bar, and (dark/auto) the darkening filter.
fn book_ui_style(theme: Theme) -> String {
    let mut css = String::with_capacity(BOOK_UI_CSS.len() + 400);
    // Push the book down under the bar; anchors land below it too.
    css.push_str(&format!(
        "html{{padding-top:{BAR_H}!important;scroll-padding-top:{BAR_H};}}"
    ));
    css.push_str(&BOOK_UI_CSS);
    match theme {
        Theme::Light => {}
        Theme::Dark => css.push_str(BOOK_DARK_CSS),
        Theme::Auto => {
            css.push_str("@media (prefers-color-scheme:dark){");
            css.push_str(BOOK_DARK_CSS);
            css.push('}');
        }
    }
    css
}

/// The bar's `color-scheme`, so its `light-dark()` colours match the theme.
fn color_scheme(theme: Theme) -> &'static str {
    match theme {
        Theme::Auto => "light dark",
        Theme::Light => "light",
        Theme::Dark => "dark",
    }
}

/// The three-way light / auto / dark switch: plain links that set the cookie
/// and come back here (no JavaScript).
fn theme_switch(ctx: &RequestCtx) -> Markup {
    html! {
        span.seg role="group" aria-label="Theme" {
            @for t in Theme::ALL {
                a href=(theme::switch_href(t, &ctx.here)) title=(t.label()) aria-label=(t.label())
                    aria-current=[(t == ctx.theme).then_some("true")] rel="nofollow" {
                    (PreEscaped(match t {
                        Theme::Light => icon::SUN,
                        Theme::Auto => icon::AUTO,
                        Theme::Dark => icon::MOON,
                    }))
                }
            }
        }
    }
}

/// The in-book top bar: arkw home · this book (→ its main page) · search in
/// this book · random article · theme switch.
fn book_bar(book: &Book, ctx: &RequestCtx) -> Markup {
    let title = book.title();
    html! {
        style { (PreEscaped(book_ui_style(ctx.theme))) }
        nav id="__arkw" aria-label="arkw" style=(format!("color-scheme:{}", color_scheme(ctx.theme))) {
            a.home href="/" title="Library" { (logo(22)) span { "arkw" } }
            span.sep {}
            a.book href=(format!("/content/{}", book.name)) title=(title) {
                @if book.meta.illustration.is_some() {
                    img src=(format!("/_arkw/illustration/{}", book.name)) alt="" width="20" height="20";
                }
                span { (title) }
            }
            form action="/search" method="get" role="search" {
                (PreEscaped(icon::SEARCH))
                input type="hidden" name="books.name" value=(book.name);
                input type="search" name="pattern"
                    placeholder=(format!("Search {title}…")) aria-label=(format!("Search {title}"));
            }
            a.ic href=(format!("/random?content={}", enc(&book.name))) title="Random article" aria-label="Random article" rel="nofollow" {
                (PreEscaped(icon::SHUFFLE))
            }
            (theme_switch(ctx))
        }
    }
}

/// Inject the in-book UI into a served HTML page, just before `</body>` (or
/// appended if there is none). The book's own markup is left untouched; only
/// the isolated bar and its style (incl. the dark filter) are added.
pub fn inject_book_ui(mut body: Vec<u8>, book: &Book, ctx: &RequestCtx) -> Vec<u8> {
    let snippet = book_bar(book, ctx).into_string();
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

// ── arkw's own pages ───────────────────────────────────────────────────────

/// The shared page chrome. `header_search` shows the compact search field in
/// the top bar — on for every page except the home page, which leads with its
/// own search hero instead (so the field is never shown twice).
fn page(title: &str, header_search: bool, body: Markup) -> Markup {
    let ctx = theme::current();
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(ctx.theme.as_str()) {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · arkw" }
                link rel="stylesheet" href="/_arkw/style.css";
                link rel="icon" type="image/svg+xml" href="/_arkw/favicon.svg";
                meta name="theme-color" media="(prefers-color-scheme: light)" content="#f7f7f9";
                meta name="theme-color" media="(prefers-color-scheme: dark)" content="#0c0c10";
                // Browsers offer "add search engine" from this.
                link rel="search" type="application/opensearchdescription+xml" title="arkw" href="/search/searchdescription.xml";
            }
            body {
                header.top {
                    a.brand href="/" { (logo(26)) span { "arkw" } }
                    @if header_search {
                        form.search action="/search" method="get" role="search" {
                            (PreEscaped(icon::SEARCH))
                            input type="search" name="pattern" placeholder="Search all books…" aria-label="Search all books";
                        }
                    }
                    (theme_switch(&ctx))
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

/// A shelf-filter value. `Other` is the bucket for books without the
/// `_category:` tag; it is addressable (`?category=other`) like a category.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CatKey<'a> {
    Named(&'a str),
    Other,
}

impl<'a> CatKey<'a> {
    fn of(b: &'a Book) -> Self {
        b.category().map_or(CatKey::Other, CatKey::Named)
    }
    fn parse(s: &'a str) -> Self {
        if s == "other" {
            CatKey::Other
        } else {
            CatKey::Named(s)
        }
    }
    fn token(self) -> &'a str {
        match self {
            CatKey::Named(c) => c,
            CatKey::Other => "other",
        }
    }
    fn label(self) -> String {
        match self {
            CatKey::Named(c) => prettify_category(c),
            CatKey::Other => "Other".into(),
        }
    }
}

/// The library front door, in the order the user chose: **search first**,
/// then the shelf, with the reading-room's category / language filters
/// between them. The shelf is grouped by category unless a category filter
/// is active (then it is one flat grid).
pub fn home(lib: &Library, q: &HomeQuery) -> Markup {
    let n = lib.len();
    let books = plural(n, "book", "books");
    let cat = q
        .category
        .as_deref()
        .filter(|c| !c.is_empty())
        .map(CatKey::parse);
    let lang = q.lang.as_deref().filter(|l| !l.is_empty());

    // Facets are counted over the whole library, so every chip stays visible
    // (and shows its total) whatever is selected.
    let cat_counts = count_by(lib.books().map(|b| CatKey::of(b)));
    let lang_counts = count_by(lib.books().flat_map(|b| b.languages()));
    let shown: Vec<&Arc<Book>> = lib
        .books()
        .filter(|b| cat.map_or(true, |c| CatKey::of(b) == c))
        .filter(|b| lang.map_or(true, |l| b.languages().any(|x| x == l)))
        .collect();

    let articles: u64 = lib.books().map(|b| b.meta.article_count).sum();
    let bytes: u64 = lib.books().map(|b| b.archive.file_len()).sum();

    page(
        "Library",
        false,
        html! {
            section.hero {
                h1.hero-title { "Your offline library" }
                p.hero-sub {
                    (n) " " (books)
                    @if articles > 0 { " · " (compact(articles)) " articles" }
                    " · " (human_size(bytes))
                }
                form.hero-search action="/search" method="get" role="search" {
                    (PreEscaped(icon::SEARCH))
                    input type="search" name="pattern"
                        placeholder=(format!("Search {n} {books}…"))
                        aria-label="Search all books" autofocus;
                    button type="submit" { "Search" }
                }
            }
            @if n == 0 {
                p.empty { "No ZIM archives found yet. New files in the library folder appear here automatically." }
            } @else {
                @if cat_counts.len() > 1 || lang_counts.len() > 1 {
                    nav.filters aria-label="Filter the library" {
                        @if cat_counts.len() > 1 {
                            div.chips {
                                span.chips-label { "Category" }
                                a.chip href=(home_href(None, lang)) aria-current=[cat.is_none().then_some("true")] { "All" }
                                @for (c, k) in &cat_counts {
                                    a.chip href=(home_href(Some(c.token()), lang))
                                        aria-current=[(cat == Some(*c)).then_some("true")] {
                                        (c.label()) small { (k) }
                                    }
                                }
                            }
                        }
                        @if lang_counts.len() > 1 {
                            div.chips {
                                span.chips-label { "Language" }
                                a.chip href=(home_href(cat.map(CatKey::token), None)) aria-current=[lang.is_none().then_some("true")] { "All" }
                                @for (l, k) in &lang_counts {
                                    a.chip href=(home_href(cat.map(CatKey::token), Some(l)))
                                        aria-current=[(lang == Some(*l)).then_some("true")] {
                                        (language_name(l)) small { (k) }
                                    }
                                }
                            }
                        }
                    }
                }
                @if shown.is_empty() {
                    p.empty { "No books match these filters. " a href="/" { "Show all" } }
                } @else if cat.is_some() || cat_counts.len() <= 1 {
                    ul.books { @for b in &shown { li { (book_card(b)) } } }
                } @else {
                    @for (c, group) in group_by(&shown, CatKey::of) {
                        section.shelf {
                            h2.shelf-head {
                                a href=(home_href(Some(c.token()), lang)) { (c.label()) }
                                small { (group.len()) }
                            }
                            ul.books { @for b in group { li { (book_card(b)) } } }
                        }
                    }
                }
            }
        },
    )
}

/// `/` with the given filters (either may be absent).
fn home_href(cat: Option<&str>, lang: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(c) = cat {
        parts.push(format!("category={}", enc(c)));
    }
    if let Some(l) = lang {
        parts.push(format!("lang={}", enc(l)));
    }
    if parts.is_empty() {
        "/".into()
    } else {
        format!("/?{}", parts.join("&"))
    }
}

/// Occurrences per key, in key order (`Other` sorts last by construction).
fn count_by<K: Ord>(keys: impl Iterator<Item = K>) -> Vec<(K, usize)> {
    let mut m = std::collections::BTreeMap::new();
    for k in keys {
        *m.entry(k).or_insert(0) += 1;
    }
    m.into_iter().collect()
}

/// Group already-filtered books by a key, in key order.
fn group_by<'a, K: Ord + Copy>(
    books: &[&'a Arc<Book>],
    key: impl Fn(&'a Book) -> K,
) -> Vec<(K, Vec<&'a Arc<Book>>)> {
    let mut m: std::collections::BTreeMap<K, Vec<&'a Arc<Book>>> = Default::default();
    for b in books {
        m.entry(key(b)).or_default().push(b);
    }
    m.into_iter().collect()
}

/// "1 book" / "3 books".
fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else {
        many
    }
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

/// Display name for an ISO 639-3 code (`M/Language`), in its own language.
/// Covers the languages kiwix publishes most; anything else shows its code
/// upper-cased, so an unseen language still reads sensibly.
fn language_name(code: &str) -> String {
    let name = match code {
        "eng" => "English",
        "fra" => "Français",
        "deu" => "Deutsch",
        "spa" => "Español",
        "ita" => "Italiano",
        "por" => "Português",
        "nld" => "Nederlands",
        "pol" => "Polski",
        "rus" => "Русский",
        "ukr" => "Українська",
        "bel" => "Беларуская",
        "ara" => "العربية",
        "fas" => "فارسی",
        "heb" => "עברית",
        "hin" => "हिन्दी",
        "ben" => "বাংলা",
        "zho" => "中文",
        "jpn" => "日本語",
        "kor" => "한국어",
        "tur" => "Türkçe",
        "vie" => "Tiếng Việt",
        "cat" => "Català",
        "swe" => "Svenska",
        "mul" => "Multilingual",
        _ => return code.to_uppercase(),
    };
    name.into()
}

/// A stable hue (0–359) for a book without an illustration, so its initial
/// tile gets its own colour instead of every placeholder looking the same.
fn hue(name: &str) -> u32 {
    // FNV-1a: tiny, stable across runs and platforms.
    let h = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    });
    h % 360
}

fn book_card(b: &Book) -> Markup {
    html! {
        a.book href=(format!("/content/{}", b.name)) {
            @if b.meta.illustration.is_some() {
                img.cover src=(format!("/_arkw/illustration/{}", b.name)) alt="" width="56" height="56" loading="lazy";
            } @else {
                span.cover.noicon style=(format!("--h:{}", hue(&b.name))) {
                    (b.title().chars().next().unwrap_or('?'))
                }
            }
            span.info {
                strong { (b.title()) }
                @if let Some(d) = &b.meta.description { span.desc { (d) } }
                span.facts {
                    @if b.meta.article_count > 0 { span { (compact(b.meta.article_count)) " articles" } }
                    @if let Some(l) = &b.meta.language { span { (language_name(l.split(',').next().unwrap_or(l).trim())) } }
                    @if let Some(d) = &b.meta.date { span { (d) } }
                    span { (human_size(b.archive.file_len())) }
                }
            }
        }
    }
}

/// Percent-encode a query value.
fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

/// 1234 → "1.2k", 6_200_000 → "6.2M".
fn compact(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
    .replace(".0", "")
}

pub fn search(r: &SearchResults) -> Markup {
    let shown_to = r.start as usize + r.hits.len();
    // Show which book a hit is from only when several books were searched.
    let multi = r.multi;
    page(
        &format!("Search: {}", r.pattern),
        true,
        html! {
            header.results-head {
                h1 {
                    @if r.pattern.is_empty() { "Search" } @else { "“" (r.pattern) "”" }
                }
                p.note {
                    @if !r.hits.is_empty() {
                        "Results " (r.start + 1) "–" (shown_to) " of about " (r.estimated)
                    }
                    @if let Some(s) = &r.label {
                        @if !r.hits.is_empty() { " · " }
                        "in " span.scope { (s) }
                    }
                }
            }
            @for e in &r.errors { p.error { (e) } }
            @if r.pattern.is_empty() {
                p.empty { "Type something to search for." }
            } @else if r.hits.is_empty() && r.title_groups.is_empty() {
                p.empty { "Nothing matched. Try fewer or different words." }
            }
            div.results-layout {
                @if !r.hits.is_empty() {
                    div.results-main {
                        ol.results start=(r.start + 1) {
                            @for h in &r.hits {
                                li.result {
                                    @if multi {
                                        a.from href=(format!("/content/{}", h.book.name)) {
                                            @if h.book.meta.illustration.is_some() {
                                                img src=(format!("/_arkw/illustration/{}", h.book.name)) alt="" width="16" height="16";
                                            }
                                            (h.book.title())
                                        }
                                    }
                                    a.title href=(content_url(&h.book.name, &h.hit.path)) { (h.hit.title) }
                                    @if let Some(snip) = &h.hit.snippet { p.snippet { (snippet_html(snip)) } }
                                    p.meta {
                                        @if let Some(n) = h.hit.word_count { (n) " words · " }
                                        (h.hit.percent) "% match"
                                    }
                                }
                            }
                        }
                        nav.pager {
                            @if r.start > 0 {
                                a.btn rel="prev" href=(page_href(r, r.start.saturating_sub(r.page_len))) { "← Previous" }
                            }
                            @if (shown_to as u64) < r.estimated && r.hits.len() == r.page_len as usize {
                                a.btn rel="next" href=(page_href(r, r.start + r.page_len)) { "Next →" }
                            }
                        }
                    }
                }
                @if !r.title_groups.is_empty() {
                    aside.titles {
                        @for g in &r.title_groups {
                            section.hits {
                                h2 {
                                    @if g.has_fts { "Matching titles" } @else { "Titles (no full-text index)" }
                                    @if multi { small { (g.book.title()) } }
                                }
                                ol { @for e in &g.hits { li { a href=(content_url(&g.book.name, &e.path)) { (e.title) } } } }
                            }
                        }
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
    let reason = status.canonical_reason().unwrap_or("Error");
    page(
        reason,
        true,
        html! {
            section.oops {
                p.code { (status.as_u16()) }
                h1 { (reason) }
                p { (msg) }
                p { a.btn href="/" { "Back to the library" } }
            }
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
