//! HTML rendering (Maud) — the Phase-3 UI (`docs/UI.md`, "Look" section).
//!
//! Everything is server-rendered and works with no JavaScript: the theme
//! switch and the home filters are plain links, the in-book UI is plain HTML.
//! Markup stays semantic; `style.css` carries the whole look.

use std::sync::Arc;

use axum::http::StatusCode;
use maud::{html, Markup, PreEscaped, DOCTYPE};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::library::{Book, Library};
use crate::routes::{book_url, content_url, HomeQuery};
use crate::search::SearchResults;
use crate::theme::{self, RequestCtx, Theme};

pub const STYLE_CSS: &str = include_str!("style.css");

/// The favicon: a lowercase "a" in white on a near-black square. Plain on
/// purpose (see docs/UI.md, "The look") — a tab marker, not a brand mark.
pub const FAVICON_SVG: &str = concat!(
    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\">",
    "<rect width=\"32\" height=\"32\" rx=\"4\" fill=\"#1b1b1b\"/>",
    "<text x=\"16\" y=\"23\" text-anchor=\"middle\" font-family=\"Helvetica,Arial,sans-serif\" ",
    "font-weight=\"700\" font-size=\"22\" fill=\"#fff\">a</text></svg>"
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
}

// ── books: the viewer + the theme inside a book ─────────────────────────────

/// Bumped whenever what is injected into a book page changes, so the salted
/// ETag (see `routes::etag`) invalidates pages cached with an older version.
pub const BOOK_UI_VERSION: u32 = 6;

/// Dark mode for a book's own page. Books are arbitrary HTML with their own
/// hard-coded colours, so instead of restyling them the whole page is
/// inverted (hue-rotated back so colours keep their hue) and media is
/// inverted again so photos look right. "Media" includes inline-style
/// `url(…)` backgrounds (image tiles), but not CSS gradients, which are
/// decoration and should darken with the page. `invert(.93)` turns white into
/// exactly arkw's own dark background and dims media slightly. A filter on the
/// root element does not break the book's own `position:fixed` elements
/// (spec: the root is exempt from becoming their containing block).
///
/// Not for a page that is dark by itself, as Wikipedia's are when the system is:
/// inverted, those came out light grey. `BOOK_JS` marks them.
const BOOK_DARK_CSS: &str = "\
html:not([data-arkw-dark]){filter:invert(.93) hue-rotate(180deg)!important;background:#fff;}\
html:not([data-arkw-dark]) :is(img,video,canvas,iframe,embed,object,svg image,[style*=\"url(\"]){filter:invert(1) hue-rotate(180deg)!important;}";

/// Marks a book page that is dark by itself (`data-arkw-dark` on `<html>`), so
/// that dark mode leaves it alone. Served as `/_arkw/book.js`.
///
/// Only the browser can tell: it depends on the book's stylesheets and scripts,
/// and on the system's own setting. So it looks at the result, with arkw's style
/// switched off: the page's background, or the text colour if it sets none.
/// It runs before the page is first shown, and again when the system or the book
/// itself (fmhy has a switch) changes between light and dark.
pub const BOOK_JS: &str = r#"(()=>{const r=document.documentElement;
const light=c=>{const m=/^rgba?\(([^)]+)\)/.exec(c);if(!m)return null;
 const [R,G,B,a=1]=m[1].split(/[\s,\/]+/).map(Number);
 return a<.5?null:(.2126*R+.7152*G+.0722*B)/255;};
const look=()=>{const own=document.getElementById('__arkw_theme');if(own)own.disabled=true;
 const css=[document.body,r].filter(Boolean).map(e=>getComputedStyle(e));
 const back=css.map(s=>light(s.backgroundColor)).find(l=>l!==null);
 const dark=back!==undefined?back<.4:light(css[0].color)>.6;
 if(own)own.disabled=false;
 r.toggleAttribute('data-arkw-dark',dark);};
look();addEventListener('load',look);
matchMedia('(prefers-color-scheme:dark)').addEventListener('change',look);
const o=new MutationObserver(look),w={attributes:true,attributeFilter:['class','style','data-theme']};
o.observe(r,w);if(document.body)o.observe(document.body,w);
})();"#;

/// The style injected into a book page for the reader's theme, or `None`
/// (light: the book is served exactly as stored).
fn book_theme_style(theme: Theme) -> Option<String> {
    match theme {
        Theme::Light => None,
        Theme::Dark => Some(BOOK_DARK_CSS.to_string()),
        Theme::Auto => Some(format!(
            "@media (prefers-color-scheme:dark){{{BOOK_DARK_CSS}}}"
        )),
    }
}

/// Inject the reader's theme into a served book page, just before `</body>`
/// (or appended if there is none). This is the ONLY change arkw makes to a
/// book's HTML — the bar lives in the viewer page around it, so it can never
/// cover the book's own layout (e.g. a site's fixed header).
pub fn inject_book_theme(body: Vec<u8>, theme: Theme) -> Vec<u8> {
    let Some(css) = book_theme_style(theme) else {
        return body;
    };
    // The script first: it must see the page without the style.
    let snippet =
        format!("<script src=\"/_arkw/book.js\"></script><style id=\"__arkw_theme\">{css}</style>");
    insert_before_body(body, snippet.as_bytes())
}

/// Insert `snippet` before the last `</body>` (case-insensitive), or append
/// it if there is none. Proven (`proofs::insertion_preserves_the_page`): never
/// panics, and the page's own bytes stay intact and in order.
fn insert_before_body(mut body: Vec<u8>, snippet: &[u8]) -> Vec<u8> {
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

/// The three-way light / auto / dark switch: plain links that set the cookie
/// and come back here (no JavaScript).
fn theme_switch(ctx: &RequestCtx) -> Markup {
    html! {
        span.seg role="group" aria-label="Theme" {
            @for t in Theme::ALL {
                a href=(theme::switch_href(t, &ctx.here)) title=(t.label())
                    aria-current=[(t == ctx.theme).then_some("true")] rel="nofollow" {
                    (t.short())
                }
            }
        }
    }
}

/// Keeps the viewer in step with the book frame (progressive: without it the
/// viewer still works, the address bar just stays on the first page): mirror
/// the frame's `/content/…` URL into the address bar as `/viewer/…` (so
/// reload/bookmark/share land on the same page), take the page title, and
/// point the theme switch's "come back" at the current page. Runs on every
/// frame load AND on a short poll, because single-page apps (VitePress:
/// fmhy) change pages with `history.pushState`, which fires no load event.
///
/// The viewer's own `#section` never reaches the server, so the frame starts
/// without it: hand it over once the page is there (and mirror nothing until
/// then, or the address bar would lose it). It also closes the phone menu
/// when a page loads or the book is tapped — a tap in a frame is not a tap
/// outside the popover, so the browser alone would leave it open.
pub const VIEWER_JS: &str = "\
(()=>{const f=document.getElementById('book');let last='',hash=location.hash;\
const sync=()=>{try{const l=f.contentWindow.location;if(!l.pathname.startsWith('/content/'))return;\
if(hash){if(f.contentDocument.readyState!=='complete')return;if(!l.hash)l.replace(l.href+hash);hash='';}\
const v='/viewer/'+l.pathname.slice(9)+l.search+l.hash;const t=f.contentDocument.title;\
if(v===last&&(!t||document.title===t+' · arkw'))return;last=v;\
history.replaceState(null,'',v);if(t)document.title=t+' · arkw';\
for(const a of document.querySelectorAll('.seg a')){const u=new URL(a.href);u.searchParams.set('back',v);a.href=u;}\
}catch(e){}};f.addEventListener('load',sync);setInterval(sync,400);\
const m=document.getElementById('barmenu'),shut=()=>{if(m.matches(':popover-open'))m.hidePopover();};\
f.addEventListener('load',shut);addEventListener('blur',shut);})();";

/// Page background, light | dark: `--bg` in style.css. A phone paints its own
/// toolbar in `theme-color`, so the two must match (`theme_color_matches_css`).
const BG_LIGHT: &str = "#ffffff";
const BG_DARK: &str = "#121212";

/// What every arkw page has in its `<head>`. No `viewport-fit=cover`: without
/// it the browser itself keeps the page clear of notches and rounded corners.
fn head_common(title: &str, theme: Theme) -> Markup {
    html! {
        meta charset="utf-8";
        meta name="viewport" content="width=device-width, initial-scale=1";
        title { (title) " · arkw" }
        link rel="stylesheet" href="/_arkw/style.css";
        link rel="icon" type="image/svg+xml" href="/_arkw/favicon.svg";
        @match theme {
            Theme::Light => { meta name="theme-color" content=(BG_LIGHT); }
            Theme::Dark => { meta name="theme-color" content=(BG_DARK); }
            Theme::Auto => {
                meta name="theme-color" media="(prefers-color-scheme: light)" content=(BG_LIGHT);
                meta name="theme-color" media="(prefers-color-scheme: dark)" content=(BG_DARK);
            }
        }
    }
}

/// The book viewer: arkw's bar (library · book · search in book · random ·
/// theme) above a full-height frame showing the book page at `src`.
pub fn viewer(book: &Book, src: &str) -> Markup {
    let ctx = theme::current();
    let title = book.title();
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(ctx.theme.as_str()) {
            head { (head_common(title, ctx.theme)) }
            body.viewer {
                nav.bookbar aria-label="arkw" {
                    a.brand href="/" title="Library" { "arkw" }
                    span.sep aria-hidden="true" { "/" }
                    a.book-link href=(book_url("content", &book.name)) target="book" title=(title) {
                        @if book.meta.illustration.is_some() {
                            img src=(book_url("_arkw/illustration", &book.name)) alt="" width="18" height="18";
                        }
                        span { (title) }
                    }
                    form.search action="/search" method="get" role="search" {
                        (PreEscaped(icon::SEARCH))
                        input type="hidden" name="books.name" value=(book.name);
                        input type="search" name="pattern" data-suggest=(book.name) enterkeyhint="search"
                            placeholder=(format!("Search {title}…")) aria-label=(format!("Search {title}"));
                    }
                    // On a phone these fold behind "Menu"; style.css lays the
                    // popover out inline where there is room. Plain HTML: it
                    // opens without JavaScript.
                    button.more type="button" popovertarget="barmenu" { "Menu" }
                    div #barmenu popover {
                        a.random href=(format!("/random?content={}", enc(&book.name))) target="book" rel="nofollow" { "Random" }
                        (theme_switch(&ctx))
                    }
                }
                // Sandboxed only to withhold *scripted* top-level navigation:
                // some sites ship a frame-buster (fmhy.net:
                // `window.top.location=…`) that would eject the page from the
                // viewer. Real clicks on `target=_top` links still work
                // (`…-by-user-activation`); everything else a page normally
                // does stays allowed (same-origin scripts, forms, popups,
                // downloads, dialogs).
                iframe #book name="book" src=(src) title=(title)
                    sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads allow-modals allow-top-navigation-by-user-activation" {}
                // A file, not inline: the CSP allows scripts from 'self' only.
                script src="/_arkw/viewer.js" {}
                script src="/_arkw/suggest.js" {}
            }
        }
    }
}

// ── arkw's own pages ───────────────────────────────────────────────────────

/// The compact search field in the top bar.
enum HeaderSearch<'a> {
    /// Home leads with its own search hero: never show the field twice.
    Hidden,
    Blank,
    /// On results: holds the query and keeps its book selection, so a typo is
    /// corrected rather than retyped (on a phone keyboard that matters).
    Refine(&'a SearchResults),
}

impl HeaderSearch<'_> {
    fn render(&self) -> Markup {
        let r = match self {
            HeaderSearch::Hidden => return html! {},
            HeaderSearch::Blank => None,
            HeaderSearch::Refine(r) => Some(*r),
        };
        let query = r.map_or("", |r| r.pattern.as_str());
        let scope = r.and_then(|r| r.label.as_deref());
        let params = r.map_or(&[][..], |r| r.select_params.as_slice());
        let prompt = scope.map_or("Search all books".into(), |s| format!("Search {s}"));
        html! {
            form.search action="/search" method="get" role="search" {
                (PreEscaped(icon::SEARCH))
                @for (k, v) in params { input type="hidden" name=(k) value=(v); }
                input type="search" name="pattern" value=[(!query.is_empty()).then_some(query)]
                    placeholder=(format!("{prompt}…")) aria-label=(prompt) enterkeyhint="search";
            }
        }
    }
}

/// The shared page chrome. Inside the viewer's frame (a missing page, a link
/// that leaves the archive) only the body is drawn: arkw's bar is already
/// above it.
fn page(title: &str, search: HeaderSearch, body: Markup) -> Markup {
    let ctx = theme::current();
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(ctx.theme.as_str()) {
            head {
                (head_common(title, ctx.theme))
                // Browsers offer "add search engine" from this.
                link rel="search" type="application/opensearchdescription+xml" title="arkw" href="/search/searchdescription.xml";
            }
            body {
                @if !ctx.framed {
                    header.top {
                        a.brand href="/" { "arkw" }
                        (search.render())
                        (theme_switch(&ctx))
                    }
                }
                main { (body) }
                // AGPL-3.0 §13: offer the source to everyone using the service.
                @if !ctx.framed {
                    footer.site {
                        "arkw " (env!("CARGO_PKG_VERSION")) " · "
                        a href=(env!("CARGO_PKG_REPOSITORY")) { "source" }
                        " (AGPL-3.0)"
                    }
                }
            }
        }
    }
}

/// A shelf-filter value. `Other` is the bucket for books without the
/// `_category:` tag — and also for books tagged `_category:other`, so the two
/// never split into separate shelves that share the label and `?category=other`
/// link. It is addressable (`?category=other`) like a category.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CatKey<'a> {
    Named(&'a str),
    Other,
}

impl<'a> CatKey<'a> {
    fn of(b: &'a Book) -> Self {
        Self::parse(b.category().unwrap_or("other"))
    }
    fn parse(s: &'a str) -> Self {
        if s.eq_ignore_ascii_case("other") {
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
    /// Shelf / chip order: the wiki family first (Wikipedia leading), then the
    /// other named collections alphabetically, then the `Other` catch-all last.
    /// `rank()` is a total order consistent with `Eq` (equal keys rank equal),
    /// so it is safe to drive both `Ord` and the grouping `BTreeMap`.
    fn rank(self) -> (u8, &'a str) {
        match self {
            CatKey::Named(c) => {
                let p = match c {
                    "wikipedia" => 0,
                    "wikisource" => 1,
                    "wikibooks" => 2,
                    "wikiquote" => 3,
                    "wikivoyage" => 4,
                    "wikinews" => 5,
                    "wikispecies" => 6,
                    "wiktionary" => 7,
                    _ => 50,
                };
                (p, c)
            }
            CatKey::Other => (u8::MAX, ""),
        }
    }
}

impl Ord for CatKey<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}
impl PartialOrd for CatKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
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
    let gallery = q.view.as_deref() == Some("gallery");
    let view = gallery.then_some("gallery");

    // Facets are counted over the whole library, so every chip stays visible
    // (and shows its total) whatever is selected.
    let cat_counts = count_by(lib.books().map(|b| CatKey::of(b)));
    let lang_counts = count_by(lib.books().flat_map(|b| b.languages()));
    let shown: Vec<&Arc<Book>> = lib
        .books()
        .filter(|b| cat.map_or(true, |c| CatKey::of(b) == c))
        .filter(|b| lang.map_or(true, |l| b.languages().any(|x| x == l)))
        .collect();

    let articles: u64 = lib
        .books()
        .fold(0u64, |n, b| n.saturating_add(b.meta.article_count));
    let bytes: u64 = lib.books().map(|b| b.archive.file_len()).sum();

    page(
        "Library",
        HeaderSearch::Hidden,
        html! {
            section.hero {
                form.hero-search action="/search" method="get" role="search" {
                    input type="search" name="pattern"
                        placeholder=(format!("Search {n} {books}…"))
                        aria-label="Search all books" enterkeyhint="search";
                    button type="submit" { "Search" }
                }
                script src="/_arkw/home.js" {}
                p.hero-sub {
                    (n) " " (books)
                    @if articles > 0 { " · " (thousands(articles)) " articles" }
                    " · " (human_size(bytes))
                }
            }
            @if n == 0 {
                p.empty { "No ZIM archives found yet. New files in the library folder appear here automatically." }
            } @else {
                nav.filters aria-label="Filter the library" {
                    @if cat_counts.len() > 1 {
                        div.chips {
                            span.chips-label { "Category" }
                            a.chip href=(home_href(None, lang, view)) aria-current=[cat.is_none().then_some("true")] { "All" }
                            @for (c, k) in &cat_counts {
                                a.chip href=(home_href(Some(c.token()), lang, view))
                                    aria-current=[(cat == Some(*c)).then_some("true")] {
                                    (c.label()) small { (k) }
                                }
                            }
                        }
                    }
                    @if lang_counts.len() > 1 {
                        div.chips {
                            span.chips-label { "Language" }
                            a.chip href=(home_href(cat.map(CatKey::token), None, view)) aria-current=[lang.is_none().then_some("true")] { "All" }
                            @for (l, k) in &lang_counts {
                                a.chip href=(home_href(cat.map(CatKey::token), Some(l), view))
                                    aria-current=[(lang == Some(*l)).then_some("true")] {
                                    (language_name(l)) small { (k) }
                                }
                            }
                        }
                    }
                    div.chips {
                        span.chips-label { "View" }
                        a.chip href=(home_href(cat.map(CatKey::token), lang, None)) aria-current=[(!gallery).then_some("true")] { "List" }
                        a.chip href=(home_href(cat.map(CatKey::token), lang, Some("gallery"))) aria-current=[gallery.then_some("true")] { "Gallery" }
                    }
                }
                @if shown.is_empty() {
                    p.empty { "No books match these filters. " a href=(home_href(None, None, view)) { "Show all" } }
                } @else if cat.is_some() || cat_counts.len() <= 1 {
                    ul.books.gallery[gallery] { @for b in &shown { li { (book_card(b)) } } }
                } @else {
                    @for (c, group) in group_by(&shown, CatKey::of) {
                        section.shelf {
                            h2.shelf-head {
                                a href=(home_href(Some(c.token()), lang, view)) { (c.label()) }
                                small { (group.len()) }
                            }
                            ul.books.gallery[gallery] { @for b in group { li { (book_card(b)) } } }
                        }
                    }
                }
            }
        },
    )
}

/// Ready to type on a computer; not on a touch screen, where focus would throw
/// the on-screen keyboard over the shelf (which is what `autofocus` did).
/// Served as `/_arkw/home.js`.
pub const HOME_JS: &str = "\
if(matchMedia('(hover:hover) and (pointer:fine)').matches)\
document.querySelector('.hero-search input').focus({preventScroll:true});";

/// `/` with the given filters and layout (any may be absent; `view` is left off
/// for the default list, so a plain link stays `/`).
fn home_href(cat: Option<&str>, lang: Option<&str>, view: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(c) = cat {
        parts.push(format!("category={}", enc(c)));
    }
    if let Some(l) = lang {
        parts.push(format!("lang={}", enc(l)));
    }
    if let Some(v) = view {
        parts.push(format!("view={}", enc(v)));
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

/// One catalogue row: icon, title + description, and a line of facts.
fn book_card(b: &Book) -> Markup {
    html! {
        a.book href=(book_url("viewer", &b.name)) {
            @if b.meta.illustration.is_some() {
                img.cover src=(book_url("_arkw/illustration", &b.name)) alt="" width="40" height="40" loading="lazy";
            } @else {
                span.cover.noicon { (b.title().chars().next().unwrap_or('?')) }
            }
            span.info {
                strong { (b.title()) @if let Some(e) = edition(b) { small { (e) } } }
                @if let Some(d) = &b.meta.description { span.desc { (d) } }
            }
            span.facts {
                @if b.meta.article_count > 0 { span { (thousands(b.meta.article_count)) " articles" } }
                @if let Some(l) = &b.meta.language { span { (language_name(l.split(',').next().unwrap_or(l).trim())) } }
                @if let Some(d) = &b.meta.date { span { (d) } }
                span { (human_size(b.archive.file_len())) }
            }
        }
    }
}

/// What sets this edition apart from others of the same book, which have the
/// same title: kiwix's `M/Flavour`, in words.
fn edition(b: &Book) -> Option<&'static str> {
    match b.meta.flavour.as_deref()? {
        "nopic" => Some("without pictures"),
        "mini" => Some("introductions only"),
        _ => None, // `maxi`: everything
    }
}

/// Percent-encode a query value.
fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

/// 3804 → "3,804": exact counts read as a catalogue, not a dashboard.
fn thousands(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::with_capacity(d.len() + d.len() / 3);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// How many there are, honestly: `about` only where the index estimates.
fn count_line(r: &SearchResults) -> String {
    let about = if r.exact { "" } else { "about " };
    let n = thousands(r.total);
    if r.start == 0 && !r.more {
        let s = if r.total == 1 { "" } else { "s" };
        return format!("{about}{n} result{s}");
    }
    let from = u64::from(r.start) + 1;
    format!(
        "Results {}–{} of {about}{n}",
        thousands(from),
        thousands(from + r.hits.len() as u64 - 1)
    )
}

pub fn search(r: &SearchResults) -> Markup {
    page(
        &format!("Search: {}", r.pattern),
        HeaderSearch::Refine(r),
        html! {
            header.results-head {
                h1 {
                    @if r.pattern.is_empty() { "Search" } @else { "“" (r.pattern) "”" }
                }
                p.note {
                    @if !r.hits.is_empty() { (count_line(r)) }
                    @if let Some(s) = &r.label {
                        @if !r.hits.is_empty() { " · " }
                        "in " span.scope { (s) }
                        " · " a href=(format!("/search?pattern={}", enc(&r.pattern))) { "Search all books" }
                    }
                }
                @if let Some(c) = &r.corrected {
                    p { "Nothing has “" (r.pattern) "”. These are the results for " strong { (c) } "." }
                }
                @if r.any_word {
                    p { "No page has all of these words. These have some of them." }
                }
                // Stacked below the results on narrow screens: a way there
                // that isn't scrolling past all of them.
                @if !r.hits.is_empty() && !r.per_book.is_empty() {
                    a.jump href="#by-book" { "Results by book ↓" }
                }
            }
            @for e in &r.errors { p.error { (e) } }
            @if !r.slow.is_empty() {
                p.error {
                    "No answer in time from " (r.slow.join(", ")) ". "
                    a href=(page_href(r, r.start)) { "Search again" }
                }
            }
            (nothing_found(r))
            div.results-layout {
                @if !r.hits.is_empty() || !r.books.is_empty() {
                    div.results-main { (result_list(r)) }
                }
                @if !r.per_book.is_empty() {
                    aside.titles #by-book {
                        section.hits {
                            h2 { "Results by book" }
                            ol { @for (b, n) in &r.per_book {
                                li { a href=(one_book_href(r, b)) { (b.title()) small { (thousands(*n)) } } }
                            } }
                        }
                    }
                }
            }
        },
    )
}

/// The line that stands in for an empty list. Not after a failure: then
/// nobody knows whether there is something.
fn nothing_found(r: &SearchResults) -> Markup {
    let answered = r.errors.is_empty() && r.slow.is_empty();
    html! {
        @if r.pattern.trim().is_empty() {
            p.empty { "Type something to search for." }
        } @else if r.hits.is_empty() && r.start > 0 {
            p.empty { "No more results. " a href=(page_href(r, 0)) { "Back to the first page" } }
        } @else if r.hits.is_empty() && r.books.is_empty() && answered {
            p.empty { "Nothing matched. Try fewer or different words." }
        }
    }
}

fn result_list(r: &SearchResults) -> Markup {
    html! {
        @if !r.books.is_empty() {
            p.found-books {
                span.note { "Books:" }
                @for b in &r.books { a.from href=(book_url("viewer", &b.name)) { (book_label(b)) } }
            }
        }
        ol.results start=(r.start + 1) {
            @for h in &r.hits {
                li.result {
                    // Which book, only when several were searched.
                    @if r.multi {
                        a.from href=(book_url("content", &h.book.name)) { (book_label(&h.book)) }
                    }
                    a.title href=(content_url(&h.book.name, &h.path)) { (h.title) }
                    @if let Some(s) = &h.snippet { p.snippet { (snippet_html(s)) } }
                    @if let Some(n) = h.word_count { p.meta { (thousands(n.into())) " words" } }
                }
            }
        }
        nav.pager {
            @if r.start > 0 {
                a.btn rel="prev" href=(page_href(r, r.start.saturating_sub(r.page_len))) { "← Previous" }
            }
            @if r.more {
                a.btn rel="next" href=(page_href(r, r.start + r.page_len)) { "Next →" }
            }
        }
    }
}

fn book_label(b: &Book) -> Markup {
    html! {
        @if b.meta.illustration.is_some() {
            img src=(book_url("_arkw/illustration", &b.name)) alt="" width="16" height="16";
        }
        (b.title())
    }
}

/// The same search in one book.
fn one_book_href(r: &SearchResults, b: &Book) -> String {
    let q = r.corrected.as_ref().unwrap_or(&r.pattern);
    format!("/search?pattern={}&books.name={}", enc(q), enc(&b.name))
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

/// Shown in the viewer's frame for a link to a site that isn't in the
/// archive: most sites refuse to be framed, so offer it in a new tab rather
/// than loading it here.
pub fn external_link(url: &str) -> Markup {
    page(
        "External link",
        HeaderSearch::Hidden,
        html! {
            section.oops {
                p.code { "external" }
                h1 { "This page is not in the archive" }
                p { "It is a link to another website. Opening it needs an internet connection." }
                p { a.btn href=(url) target="_blank" rel="noreferrer noopener" { "Open " (url) " ↗" } }
            }
        },
    )
}

/// Search-as-you-type for the viewer's book search (served as
/// `/_arkw/suggest.js`). Progressive: without it the form still submits a full
/// search. Suggestions are inserted with `textContent` only — a hostile book
/// title can never become markup. Title picks open in the book frame.
/// A new letter voids the answers and the selection made for the old text.
/// `fit` keeps the list above an on-screen keyboard, which CSS cannot see: the
/// keyboard shrinks only the *visual* viewport.
pub const SUGGEST_JS: &str = r#"(()=>{
const inp=document.querySelector('input[data-suggest]');if(!inp)return;
const book=inp.dataset.suggest,frame=document.getElementById('book');
const ul=document.createElement('ul');ul.className='suggest';ul.hidden=true;ul.setAttribute('role','listbox');
inp.after(ul);inp.setAttribute('autocomplete','off');
let t=0,seq=0,sel=-1,items=[],ac=null;
const vv=window.visualViewport;
const fit=()=>{if(vv&&!ul.hidden)ul.style.maxHeight=Math.max(96,vv.offsetTop+vv.height-ul.getBoundingClientRect().top-8)+'px';};
if(vv)vv.addEventListener('resize',fit);
const enc=p=>p.split('/').map(encodeURIComponent).join('/');
const go=s=>{ul.hidden=true;inp.blur();
 if(s.kind==='path'){const u='/content/'+encodeURIComponent(book)+'/'+enc(s.path);if(frame)frame.src=u;else location.href=u;}
 else{inp.form.submit();}};
const show=()=>{ul.replaceChildren(...items.map((s,i)=>{const li=document.createElement('li');
 li.textContent=s.label;li.setAttribute('role','option');if(i===sel)li.setAttribute('aria-selected','true');
 li.addEventListener('mousedown',e=>{e.preventDefault();go(s);});return li;}));ul.hidden=!items.length;fit();};
inp.addEventListener('input',()=>{clearTimeout(t);const my=++seq,q=inp.value.trim();sel=-1;
 if(ac)ac.abort();
 if(!q){items=[];show();return;}
 t=setTimeout(async()=>{ac=new AbortController();
  try{const r=await fetch('/suggest?content='+encodeURIComponent(book)+'&count=8&term='+encodeURIComponent(q),{signal:ac.signal});
   if(!r.ok||my!==seq||document.activeElement!==inp)return;items=await r.json();sel=-1;show();}catch(e){}},150);});
inp.addEventListener('keydown',e=>{if(ul.hidden)return;
 if(e.key==='ArrowDown'||e.key==='ArrowUp'){e.preventDefault();const n=items.length;
  sel=e.key==='ArrowDown'?(sel+1)%n:(sel-1+n)%n;show();}
 else if(e.key==='Enter'&&sel>=0){e.preventDefault();go(items[sel]);}
 else if(e.key==='Escape'){ul.hidden=true;}});
inp.addEventListener('focus',()=>{if(items.length)show();});
inp.addEventListener('blur',()=>setTimeout(()=>{ul.hidden=true;},150));
})();"#;

/// The forwarder for bare `/viewer` (served as `/_arkw/forward.js`).
pub const FORWARD_JS: &str =
    "(()=>{const h=location.hash.slice(1);location.replace(h?'/viewer/'+h.replace(/^\\/+/,''):'/');})();";

/// Bare `/viewer`: forward kiwix's `/viewer#book/path` (the hash never
/// reaches the server) to arkw's `/viewer/book/path`; no hash → the library.
pub fn viewer_hash_forward() -> Markup {
    page(
        "Viewer",
        HeaderSearch::Blank,
        html! {
            script src="/_arkw/forward.js" {}
            noscript { p { a href="/" { "Go to the library" } } }
        },
    )
}

pub fn error_page(status: StatusCode, msg: &str) -> Markup {
    let reason = status.canonical_reason().unwrap_or("Error");
    page(
        reason,
        HeaderSearch::Blank,
        html! {
            section.oops {
                p.code { (status.as_u16()) }
                h1 { (reason) }
                p { (msg) }
                // `_top`: out of the viewer's frame, never the library inside it.
                p { a.btn href="/" target="_top" { "Back to the library" } }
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

/// Kani proof (see routes.rs `proofs`): injecting the theme into ANY book
/// page never panics and never alters the book's own bytes — the output is
/// the input with one block inserted (or the input itself, in light mode).
#[cfg(kani)]
mod proofs {
    use super::*;

    /// For ANY page (≤7 bytes — room for a full `</body>`) and ANY snippet (≤2 bytes): no panic, and the
    /// output is the page with exactly the snippet inserted at one place —
    /// the book's own bytes are never altered or reordered. (The real snippet
    /// is the theme CSS; its content does not change this property.)
    #[kani::proof]
    #[kani::unwind(10)]
    fn insertion_preserves_the_page() {
        let (pb, sb): ([u8; 7], [u8; 2]) = (kani::any(), kani::any());
        let (pl, sl): (usize, usize) = (kani::any(), kani::any());
        kani::assume(pl <= 7 && sl <= 2);
        let (page, snip) = (&pb[..pl], &sb[..sl]);
        let out = insert_before_body(page.to_vec(), snip);
        // The specification, written independently of the implementation:
        // the cut is at the LAST case-insensitive `</body>`, else at the end.
        let mut p = page.len();
        let mut i = page.len();
        while i >= 7 {
            i -= 1;
            let st = i + 1 - 7;
            if page[st..st + 7].eq_ignore_ascii_case(b"</body>") {
                p = st;
                break;
            }
        }
        assert!(out.len() == page.len() + snip.len());
        assert!(out[..p] == page[..p]);
        assert!(out[p..p + snip.len()] == *snip);
        assert!(out[p + snip.len()..] == page[p..]);
    }

    /// Light mode leaves the page untouched.
    #[kani::proof]
    #[kani::unwind(10)]
    fn light_theme_is_a_no_op() {
        let b: [u8; 8] = kani::any();
        let l: usize = kani::any();
        kani::assume(l <= 8);
        assert!(inject_book_theme(b[..l].to_vec(), Theme::Light) == b[..l]);
    }
}

#[cfg(test)]
mod tests {
    /// The browser toolbar colour and the page's `--bg` are one colour.
    #[test]
    fn theme_color_matches_css() {
        let bg = format!("light-dark({}, {})", super::BG_LIGHT, super::BG_DARK);
        assert!(super::STYLE_CSS.contains(&format!("--bg:      {bg};")));
    }

    /// What broke or annoyed on phones, as far as the stylesheet can tell.
    #[test]
    fn small_screen_css() {
        let css = super::STYLE_CSS;
        let (_, touch) = css
            .split_once("@media (pointer: coarse), (max-width: 40rem) {")
            .expect("the touch block");
        let (touch, phone) = touch
            .split_once("@media (max-width: 40rem) {")
            .expect("the small-screen block, after the touch block it refines");
        // Under 16px an iPhone zooms the page into the focused field.
        assert!(touch.contains("form.search { height: 2.75rem; font-size: 1rem; }"));
        // The list's two-column rows must not reach the gallery's tiles: that
        // pushed every cover out of its tile.
        for rule in ["a.book {", ".facts {"] {
            let scoped = format!("ul.books:not(.gallery) {rule}");
            assert_eq!(phone.matches(rule).count(), 1, "{rule}");
            assert!(phone.contains(&scoped), "{scoped}");
        }
        // Long words (URLs, German titles) wrap instead of widening the page.
        assert!(css.contains("overflow-wrap: anywhere"));
    }

    #[test]
    fn thousands() {
        assert_eq!(super::thousands(7), "7");
        assert_eq!(super::thousands(3804), "3,804");
        assert_eq!(super::thousands(6_200_000), "6,200,000");
    }

    #[test]
    fn sizes() {
        assert_eq!(super::human_size(512), "512 B");
        assert_eq!(super::human_size(1536), "1.5 KB");
        assert_eq!(super::human_size(127 * 1024 * 1024 * 1024), "127.0 GB");
    }

    #[test]
    fn catkey_other_is_one_bucket() {
        use super::CatKey;
        // An explicit `_category:other` tag (any case) collapses into the same
        // bucket as an untagged book, so the home page never grows two "Other"
        // shelves that share the `?category=other` link.
        assert_eq!(CatKey::parse("other"), CatKey::Other);
        assert_eq!(CatKey::parse("OTHER"), CatKey::Other);
        assert_eq!(CatKey::parse("other"), CatKey::parse("Other"));
        assert_ne!(CatKey::parse("wikipedia"), CatKey::Other);
    }

    #[test]
    fn catkey_order_wikipedia_first_other_last() {
        use super::CatKey;
        let mut keys = [
            CatKey::Other,
            CatKey::Named("stack_exchange"),
            CatKey::Named("wiktionary"),
            CatKey::Named("wikipedia"),
            CatKey::Named("gutenberg"),
        ];
        keys.sort();
        assert_eq!(keys[0], CatKey::Named("wikipedia"));
        assert_eq!(keys[1], CatKey::Named("wiktionary"));
        assert_eq!(*keys.last().unwrap(), CatKey::Other);
    }

    #[test]
    fn home_href_omits_default_view() {
        assert_eq!(super::home_href(None, None, None), "/");
        assert_eq!(
            super::home_href(Some("other"), None, Some("gallery")),
            "/?category=other&view=gallery"
        );
    }
}
