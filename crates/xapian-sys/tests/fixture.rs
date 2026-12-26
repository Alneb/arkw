//! The Phase-0 proof, as a regression test: open the full-text index embedded
//! in a real ZIM *in place* (fd + offset) and get hits that resolve to real
//! entries. Skips without `fixtures/fmhy.zim`, like the other fixture tests.

use std::fs::File;
use std::path::Path;

use xapian_sys::{Database, Stemming, MATCH_END, MATCH_START};

fn open_fixture() -> Option<(zim::Archive, Database)> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fmhy.zim");
    if !p.exists() {
        eprintln!("skipping: {} not present", p.display());
        return None;
    }
    let a = zim::Archive::open(&p).unwrap();
    let e = a
        .entry_by_path(b'X', "fulltext/xapian")
        .expect("has FTS index");
    let da = a
        .direct_access(&e)
        .unwrap()
        .expect("index stored uncompressed");
    let db = Database::open_embedded(&File::open(&p).unwrap(), da.offset).unwrap();
    Some((a, db))
}

#[test]
fn opens_embedded_index_in_place() {
    let Some((_, db)) = open_fixture() else {
        return;
    };
    let n = db.doc_count().unwrap();
    assert!(n >= 30, "one doc per article, got {n}");
    eprintln!(
        "doccount={n} language={:?} valuesmap={:?}",
        db.metadata("language").unwrap(),
        db.metadata("valuesmap").unwrap()
    );
}

#[test]
fn search_hits_resolve_to_zim_entries() {
    let Some((a, mut db)) = open_fixture() else {
        return;
    };
    // fmhy's index holds bare stems (`guidanc`, `torrentempir`), no `Z`
    // terms: detection must see that, or inflected queries find nothing.
    let stemming = db.stemming("english").unwrap();
    assert_eq!(stemming, Stemming::Unprefixed("english"));
    let inflected = db.search("torrenting", stemming, 0, 1).unwrap().estimated();
    assert!(inflected > 0, "'torrenting' must reach the stem 'torrent'");
    // No stemmer for the language → never stem.
    assert_eq!(db.stemming("").unwrap(), Stemming::Off);
    let mset = db.search("torrent", stemming, 0, 10).unwrap();
    assert!(!mset.is_empty(), "'torrent' must match in an FMHY mirror");
    assert!(mset.estimated() >= mset.len());
    let hits: Vec<_> = (0..mset.len()).map(|i| mset.hit(i)).collect();
    // Snippet highlighting uses our control-byte markers.
    let snip = mset
        .snippet(
            "Here we discuss torrenting clients and torrent trackers at length.",
            200,
        )
        .unwrap();
    assert!(
        snip.contains(MATCH_START) && snip.contains(MATCH_END),
        "{snip:?}"
    );
    drop(mset);
    for hit in hits {
        // Data is the namespaced path (`C/…`).
        let data = db.data(hit.docid).unwrap();
        let path = data.strip_prefix("C/").expect("namespaced path");
        assert!(
            a.entry_by_path(b'C', path).is_some(),
            "hit {data:?} exists in the ZIM"
        );
        assert!((0..=100).contains(&hit.percent));
    }
}

#[test]
fn garbage_offset_is_an_error_not_a_crash() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fmhy.zim");
    if !p.exists() {
        return;
    }
    let r = Database::open_embedded(&File::open(&p).unwrap(), 0);
    assert!(r.is_err(), "offset 0 is the ZIM header, not a Xapian DB");
}

/// Public fixture (docs/scripts/fetch-test-zims.sh): modern libzim index with
/// bare stems. Detection must pick `Unprefixed`, and inflections must match.
#[test]
fn climate_index_is_unprefixed_stems() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/climate.zim");
    if !p.exists() {
        eprintln!("skipping: {} not present", p.display());
        return;
    }
    let a = zim::Archive::open(&p).unwrap();
    let e = a.entry_by_path(b'X', "fulltext/xapian").unwrap();
    let off = a.direct_access(&e).unwrap().unwrap().offset;
    let mut db = Database::open_embedded(&File::open(&p).unwrap(), off).unwrap();
    assert_eq!(db.metadata("language").unwrap(), "eng");
    let stemming = db.stemming("english").unwrap();
    assert_eq!(stemming, Stemming::Unprefixed("english"));
    let n = db.search("warming", stemming, 0, 10).unwrap().estimated();
    assert!(n > 100, "'warming' in a climate-change ZIM: {n}");
    // Querying it the wrong way (no stemming) is exactly the bug detection prevents.
    assert_eq!(
        db.search("warming", Stemming::Off, 0, 10)
            .unwrap()
            .estimated(),
        0
    );
}
