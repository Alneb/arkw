//! OpenSearch for `/search`: the description document browsers and tools
//! discover (`/search/searchdescription.xml`), and the RSS results format
//! (`/search?…&format=xml`), both shaped like kiwix-serve's so scripts and
//! integrations written against kiwix keep working.

use axum::http::header;
use axum::response::IntoResponse;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::routes::content_url;
use crate::search::SearchResults;
use crate::xml::Xml;

const OPENSEARCH_NS: &str = "http://a9.com/-/spec/opensearch/1.1/";

/// `GET /search/searchdescription.xml`. `indexOffset="0"`: arkw's `start`
/// is 0-based (the HTML and RSS formats agree on that).
pub async fn description() -> impl IntoResponse {
    let mut x = Xml::new();
    let tpl = |fmt: &str| {
        format!("/search?pattern={{searchTerms}}&books.id={{kiwix:book?}}&start={{startIndex?}}&pageLength={{count?}}{fmt}")
    };
    x.open(
        "OpenSearchDescription",
        &[
            ("xmlns", OPENSEARCH_NS),
            ("xmlns:kiwix", "http://kiwix.org/opensearchextension/1.0"),
        ],
    )
    .text("ShortName", &[], "arkw")
    .text("Description", &[], "Full-text search in the ZIM library")
    .text("InputEncoding", &[], "UTF-8")
    .empty(
        "Url",
        &[
            ("type", "text/html"),
            ("indexOffset", "0"),
            ("template", &tpl("")),
        ],
    )
    .empty(
        "Url",
        &[
            ("type", "application/rss+xml"),
            ("indexOffset", "0"),
            ("template", &tpl("&format=xml")),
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
}

/// Snippet as RSS `<description>` HTML: the text is escaped first, then
/// Xapian's match markers become `<b>` tags (as kiwix emits). The XML writer
/// escapes the result once more, and a feed reader undoes only that layer: an
/// article *about* `<script>` must still be text after it.
fn snippet_markup(s: &str) -> String {
    maud::html! { (s) }
        .into_string()
        .replace(xapian_sys::MATCH_START, "<b>")
        .replace(xapian_sys::MATCH_END, "</b>")
}

/// The RSS 2.0 + OpenSearch results document for `format=xml`.
///
/// Items are the results of this page, the same ones in the same order as the
/// HTML page: books without a full-text index are in it by their titles (kiwix
/// would return nothing for them).
/// `startIndex` is 1-based, as OpenSearch defines it for responses.
pub fn results(r: &SearchResults) -> String {
    let enc = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    let mut query = format!("pattern={}", enc(&r.pattern));
    for (k, v) in &r.select_params {
        query.push_str(&format!("&{}={}", enc(k), enc(v)));
    }
    let start1 = (r.start + 1).to_string();
    let page_len = r.page_len.to_string();

    let mut x = Xml::new();
    x.open(
        "rss",
        &[
            ("version", "2.0"),
            ("xmlns:opensearch", OPENSEARCH_NS),
            ("xmlns:atom", "http://www.w3.org/2005/Atom"),
        ],
    )
    .open("channel", &[])
    .text("title", &[], &format!("Search: {}", r.pattern))
    .text("link", &[], &format!("/search?{query}"))
    .text(
        "description",
        &[],
        &format!("Search result for {}", r.pattern),
    )
    .text("opensearch:totalResults", &[], &r.total.to_string())
    .text("opensearch:startIndex", &[], &start1)
    .text("opensearch:itemsPerPage", &[], &page_len)
    .empty(
        "atom:link",
        &[
            ("rel", "search"),
            ("type", "application/opensearchdescription+xml"),
            ("href", "/search/searchdescription.xml"),
        ],
    )
    .empty(
        "opensearch:Query",
        &[
            ("role", "request"),
            ("searchTerms", &r.pattern),
            ("startIndex", &start1),
            ("count", &page_len),
        ],
    );
    for e in &r.errors {
        // Surfaced rather than swallowed: a per-book failure is not fatal.
        x.text("arkw:error", &[("xmlns:arkw", "urn:arkw")], e);
    }
    for b in &r.slow {
        let e = format!("{b}: no answer in time");
        x.text("arkw:error", &[("xmlns:arkw", "urn:arkw")], &e);
    }
    for h in &r.hits {
        x.open("item", &[]).text("title", &[], &h.title).text(
            "link",
            &[],
            &content_url(&h.book.name, &h.path),
        );
        if let Some(s) = &h.snippet {
            x.text("description", &[], &snippet_markup(s));
        }
        x.open("book", &[])
            .text("title", &[], h.book.title())
            .close();
        if let Some(n) = h.word_count {
            x.text("wordCount", &[], &n.to_string());
        }
        x.close();
    }
    x.close().close();
    x.finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn snippet_text_is_not_markup() {
        assert_eq!(
            super::snippet_markup("use \u{1}<script>\u{2} & co"),
            "use <b>&lt;script&gt;</b> &amp; co"
        );
    }
}
