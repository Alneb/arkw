//! Integration test against a real ZIM. The fixture is large and not ours to
//! redistribute, so it is gitignored and the test SKIPS when it is absent
//! (CI and clean checkouts stay green). To run it locally, place a ZIM at
//! `fixtures/fmhy.zim` (see docs/DESIGN.md for how to pull one).
//!
//! The public openzim fixtures at the bottom run in CI
//! (`docs/scripts/fetch-test-zims.sh`).

use std::path::Path;
use zim::Archive;

fn fixture() -> Option<Archive> {
    // CARGO_MANIFEST_DIR = crates/zim; the fixture lives at the workspace root.
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fmhy.zim");
    if !p.exists() {
        eprintln!("skipping: {} not present", p.display());
        return None;
    }
    Some(Archive::open(&p).expect("open fixture"))
}

#[test]
fn reads_main_page_html() {
    let Some(a) = fixture() else { return };
    let mp = a.resolve(a.main_page().expect("has a main page")).unwrap();
    assert_eq!(a.mime_type(mp.mime_index().unwrap()), Some("text/html"));
    let body = a.read_blob(&mp).unwrap();
    assert!(
        body.len() > 1000,
        "main page should be a real HTML document"
    );
    assert!(
        body.windows(5)
            .any(|w| w.eq_ignore_ascii_case(b"<html") || w == b"<!doc"[..5].as_ref()),
        "body should look like HTML"
    );
}

#[test]
fn fulltext_index_is_directly_accessible() {
    let Some(a) = fixture() else { return };
    let e = a
        .entry_by_path(b'X', "fulltext/xapian")
        .expect("has a fulltext index");
    let da = a.direct_access(&e).unwrap().expect("index is uncompressed");
    assert!(da.len > 0 && da.offset > 0);
}

#[test]
fn path_lookup_matches_url_scan() {
    let Some(a) = fixture() else { return };
    // Every entry found by index must be findable by its (namespace, path).
    for i in 0..a.entry_count().min(50) {
        let e = a.entry_by_url_index(i).unwrap();
        let found = a
            .entry_by_path(e.namespace, &e.path)
            .expect("binary search finds it");
        assert_eq!(found.index, e.index);
    }
}

#[test]
fn metadata_and_uuid() {
    let Some(a) = fixture() else { return };
    assert!(a.metadata_str("Title").is_some(), "M/Title present");
    assert_ne!(a.uuid(), [0u8; 16]);
}

#[test]
fn title_prefix_search_is_sorted_and_prefixed() {
    let Some(a) = fixture() else { return };
    // Take a real content title and search by its first few characters.
    let mp = a.resolve(a.main_page().unwrap()).unwrap();
    let prefix: String = mp.title.chars().take(3).collect();
    let hits = a.titles_with_prefix(b'C', &prefix, 50);
    assert!(
        hits.iter().any(|e| e.index == mp.index),
        "main page found by its own title prefix"
    );
    assert!(hits.iter().all(|e| e.title.starts_with(&prefix)));
    assert!(hits.windows(2).all(|w| w[0].title <= w[1].title));
}

#[test]
fn front_articles_are_html() {
    let Some(a) = fixture() else { return };
    let Some(front) = a.front_articles() else {
        return;
    };
    assert!(!front.is_empty());
    for &i in front.iter().take(10) {
        let e = a.resolve(a.entry_by_url_index(i).unwrap()).unwrap();
        assert_eq!(a.entry_mime(&e), Some("text/html"), "{}", e.path);
    }
}

#[test]
fn complete_archive_looks_complete() {
    let Some(a) = fixture() else { return };
    assert!(a.looks_complete());
}

/// Public fixtures (docs/scripts/fetch-test-zims.sh), so CI exercises the
/// reader too: a modern archive and an old `A/`-namespace one.
fn public(name: &str) -> Option<Archive> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    if !p.exists() {
        eprintln!("skipping: {} not present", p.display());
        return None;
    }
    Some(Archive::open(&p).expect("open fixture"))
}

#[test]
fn public_modern_archive() {
    let Some(a) = public("climate.zim") else {
        return;
    };
    assert!(a.looks_complete());
    assert!(a.entry_count() > 10_000);
    let mp = a.resolve(a.main_page().unwrap()).unwrap();
    assert_eq!(mp.path, "index");
    assert_eq!(a.content_namespace(), b'C');
    assert!(a.metadata_str("Title").is_some());
    let hits = a.titles_with_prefix(b'C', "Glacier", 5);
    assert!(hits.iter().all(|e| e.title.starts_with("Glacier")) && !hits.is_empty());
    assert!(a.front_articles().is_some_and(|f| !f.is_empty()));
}

#[test]
fn public_old_namespace_archive() {
    let Some(a) = public("wikibooks_be_old.zim") else {
        return;
    };
    assert!(a.looks_complete());
    let mp = a.resolve(a.main_page().unwrap()).unwrap();
    assert_eq!(mp.namespace, b'A');
    assert_eq!(a.content_namespace(), b'A');
    assert!(!a.titles_with_prefix(b'A', "Перш", 5).is_empty());
    let body = a.read_blob(&mp).unwrap();
    assert!(std::str::from_utf8(&body).unwrap().contains("<html"));
}
