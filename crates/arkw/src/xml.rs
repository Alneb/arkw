//! A minimal XML writer for the OPDS catalog and OpenSearch feeds.
//!
//! Maud is HTML-only (no `<tag/>` self-closing, HTML void-element rules), so
//! the few XML documents arkw serves are written with this instead. Every
//! piece of text and every attribute value goes through [`escape`]; the only
//! way to emit raw markup is [`Xml::raw`], used for fixed literals.

use std::fmt::Write;

/// Escape text for an XML element body or a double-quoted attribute value.
pub fn escape(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains(['<', '>', '&', '"', '\'']) && !s.chars().any(is_forbidden) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters are not allowed in XML 1.0 at all, not even
            // escaped; ZIM metadata occasionally contains them. Drop them.
            c if is_forbidden(c) => {}
            c => out.push(c),
        }
    }
    out.into()
}

fn is_forbidden(c: char) -> bool {
    (c < ' ' && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// Builds one document. Elements must be closed in order; [`Xml::finish`]
/// asserts (in debug builds) that none were left open.
pub struct Xml {
    out: String,
    open: Vec<&'static str>,
}

impl Xml {
    /// A new document, starting with the XML declaration.
    pub fn new() -> Xml {
        Xml {
            out: String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"),
            open: Vec::new(),
        }
    }

    fn indent(&mut self) {
        for _ in 0..self.open.len() {
            self.out.push_str("  ");
        }
    }

    fn start_tag(&mut self, tag: &str, attrs: &[(&str, &str)]) {
        self.indent();
        self.out.push('<');
        self.out.push_str(tag);
        for (k, v) in attrs {
            let _ = write!(self.out, " {k}=\"{}\"", escape(v));
        }
    }

    /// `<tag attrs…>` — must be matched by [`Xml::close`].
    pub fn open(&mut self, tag: &'static str, attrs: &[(&str, &str)]) -> &mut Self {
        self.start_tag(tag, attrs);
        self.out.push_str(">\n");
        self.open.push(tag);
        self
    }

    /// Close the innermost open element.
    pub fn close(&mut self) -> &mut Self {
        let tag = self.open.pop().expect("Xml::close without open");
        self.indent();
        let _ = writeln!(self.out, "</{tag}>");
        self
    }

    /// `<tag attrs…>text</tag>` on one line.
    pub fn text(&mut self, tag: &str, attrs: &[(&str, &str)], text: &str) -> &mut Self {
        self.start_tag(tag, attrs);
        let _ = writeln!(self.out, ">{}</{tag}>", escape(text));
        self
    }

    /// `<tag attrs…/>`.
    pub fn empty(&mut self, tag: &str, attrs: &[(&str, &str)]) -> &mut Self {
        self.start_tag(tag, attrs);
        self.out.push_str("/>\n");
        self
    }

    /// The finished document.
    pub fn finish(self) -> String {
        debug_assert!(self.open.is_empty(), "unclosed: {:?}", self.open);
        self.out
    }
}

/// Seconds since the Unix epoch → `YYYY-MM-DDThh:mm:ssZ` (UTC), for Atom
/// `<updated>`. Civil-from-days conversion (H. Hinnant), so no date crate.
pub fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// The current time as [`rfc3339`].
pub fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    rfc3339(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_and_drops_controls() {
        assert_eq!(escape("plain"), "plain");
        assert_eq!(escape("a<b & \"c\"\u{1}"), "a&lt;b &amp; &quot;c&quot;");
    }

    #[test]
    fn writes_nested_document() {
        let mut x = Xml::new();
        x.open("feed", &[("xmlns", "urn:x")])
            .text("title", &[], "A & B")
            .empty("link", &[("href", "/a?b=1&c=2")])
            .close();
        let s = x.finish();
        assert!(s.contains("<feed xmlns=\"urn:x\">\n  <title>A &amp; B</title>\n"));
        assert!(s.contains("<link href=\"/a?b=1&amp;c=2\"/>"));
        assert!(s.ends_with("</feed>\n"));
    }

    #[test]
    fn dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_764_806_399), "2025-12-03T23:59:59Z");
    }
}
