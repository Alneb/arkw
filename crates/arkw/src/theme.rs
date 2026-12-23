//! Light/dark theme choice and the per-request context the views render with.
//!
//! The choice lives in a cookie (`arkw_theme`) so it works with **no
//! JavaScript**: the theme switch is three plain links to `/_arkw/theme`,
//! which sets the cookie and redirects back. It applies to arkw's own pages
//! *and* to book pages (see `views::inject_book_ui`, which darkens a book in
//! dark mode).
//!
//! A tiny middleware (`capture`) reads the cookie and the request URL once
//! and stores them in a task-local [`RequestCtx`], so any view — including
//! the error page rendered from `AppError::into_response` — can draw the
//! right theme and "come back here" links without every handler threading
//! them through.

use axum::extract::{Query, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::routes::Dest;

const COOKIE: &str = "arkw_theme";

/// The reader's theme choice. `Auto` follows the OS (`prefers-color-scheme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

impl Theme {
    /// Every choice, in the order the switch shows them.
    pub const ALL: [Theme; 3] = [Theme::Light, Theme::Auto, Theme::Dark];

    /// Stable token: cookie value, `data-theme` attribute, `?set=` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Auto => "auto",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    /// Human label for the switch (also its tooltip / aria-label).
    pub fn label(self) -> &'static str {
        match self {
            Theme::Auto => "Match system theme",
            Theme::Light => "Light theme",
            Theme::Dark => "Dark theme",
        }
    }

    /// Short visible text for the switch.
    pub fn short(self) -> &'static str {
        match self {
            Theme::Auto => "Auto",
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }

    pub fn parse(s: &str) -> Option<Theme> {
        match s {
            "auto" => Some(Theme::Auto),
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }

    /// The theme from the request's `Cookie` header(s); `Auto` if absent or
    /// unrecognised (a stale/garbled cookie must never break a page).
    pub fn from_headers(h: &HeaderMap) -> Theme {
        h.get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .find(|(k, _)| *k == COOKIE)
            .and_then(|(_, v)| Theme::parse(v.trim()))
            .unwrap_or_default()
    }
}

/// What a view needs to know about the request it is rendering for.
#[derive(Clone, Debug)]
pub struct RequestCtx {
    pub theme: Theme,
    /// Path + query of this request, for "switch theme and come back" links.
    pub here: String,
    /// Loading in the viewer's frame, under arkw's bar.
    pub framed: bool,
}

impl Default for RequestCtx {
    fn default() -> Self {
        RequestCtx {
            theme: Theme::Auto,
            here: "/".into(),
            framed: false,
        }
    }
}

tokio::task_local! {
    static CTX: RequestCtx;
}

/// The current request's context; the default (auto theme, `/`) outside a
/// request (unit tests rendering a view directly).
pub fn current() -> RequestCtx {
    CTX.try_with(Clone::clone).unwrap_or_default()
}

/// Middleware: capture theme + URL for the whole request (handler *and* the
/// response conversion, which runs inside `next.run`).
pub async fn capture(req: Request, next: Next) -> Response {
    let ctx = RequestCtx {
        theme: Theme::from_headers(req.headers()),
        here: req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_else(|| "/".into()),
        framed: Dest::of(req.headers()) == Dest::Frame,
    };
    CTX.scope(ctx, next.run(req)).await
}

/// `/_arkw/theme?set=<auto|light|dark>&back=<path>` — remember the choice for
/// a year, then return to `back`.
pub async fn set(Query(q): Query<SetQuery>) -> Response {
    let Some(theme) = q.set.as_deref().and_then(Theme::parse) else {
        return (StatusCode::BAD_REQUEST, "Unknown theme.").into_response();
    };
    let cookie = format!(
        "{COOKIE}={}; Path=/; Max-Age=31536000; SameSite=Lax",
        theme.as_str()
    );
    let back = safe_back(q.back.as_deref());
    let mut resp = StatusCode::SEE_OTHER.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("ascii"),
    );
    // `safe_back` only returns a validated local path, but a header value can
    // still reject odd bytes — fall back home rather than panic.
    h.insert(
        header::LOCATION,
        HeaderValue::from_str(back).unwrap_or(HeaderValue::from_static("/")),
    );
    resp
}

#[derive(Deserialize)]
pub struct SetQuery {
    set: Option<String>,
    back: Option<String>,
}

/// Only same-site paths are allowed as a return target, so the theme switch
/// can't be abused as an open redirect: must start with one `/`, and not `//`
/// or `/\` (both of which browsers treat as another host).
fn safe_back(back: Option<&str>) -> &str {
    match back {
        Some(b)
            if b.starts_with('/')
                && !b.starts_with("//")
                && !b.starts_with("/\\")
                && !b.chars().any(char::is_control) =>
        {
            b
        }
        _ => "/",
    }
}

/// `/_arkw/theme?set=…&back=…` link for switching to `t` and returning to the
/// current page.
pub fn switch_href(t: Theme, here: &str) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    format!(
        "/_arkw/theme?set={}&back={}",
        t.as_str(),
        utf8_percent_encode(here, NON_ALPHANUMERIC)
    )
}

/// Kani proof (see routes.rs `proofs`): the theme switch can never be turned
/// into an open redirect — for ANY `back` value, the target is a local path.
#[cfg(kani)]
mod proofs {
    #[kani::proof]
    #[kani::unwind(8)]
    fn back_is_always_local() {
        let buf: [u8; 6] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= buf.len());
        let input = core::str::from_utf8(&buf[..len]).ok();
        let b = super::safe_back(input);
        assert!(b.starts_with('/'));
        assert!(!b.starts_with("//") && !b.starts_with("/\\"));
        assert!(!b.chars().any(char::is_control));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        assert_eq!(Theme::from_headers(&h), Theme::Auto);
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; arkw_theme=dark; b=2"),
        );
        assert_eq!(Theme::from_headers(&h), Theme::Dark);
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("arkw_theme=purple"),
        );
        assert_eq!(Theme::from_headers(&h), Theme::Auto);
    }

    #[test]
    fn back_is_local_only() {
        assert_eq!(safe_back(Some("/search?pattern=x")), "/search?pattern=x");
        assert_eq!(safe_back(Some("//evil.example/")), "/");
        assert_eq!(safe_back(Some("/\\evil.example/")), "/");
        assert_eq!(safe_back(Some("https://evil.example/")), "/");
        assert_eq!(safe_back(Some("/a\r\nSet-Cookie: x")), "/");
        assert_eq!(safe_back(None), "/");
    }
}
