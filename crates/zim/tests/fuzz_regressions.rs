//! Inputs the fuzzer (fuzz/, docs/SECURITY.md) once crashed the reader with.
//! Each must now produce errors only — never a panic. Add every new crash file
//! to tests/fuzz-regressions/ when it is fixed.
use std::path::Path;

#[test]
fn fuzz_crashes_stay_fixed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fuzz-regressions");
    let mut n = 0;
    for f in std::fs::read_dir(&dir).unwrap() {
        let path = f.unwrap().path();
        n += 1;
        // The same calls as fuzz/fuzz_targets/zim_open.rs.
        if let Ok(a) = zim::Archive::open(&path) {
            let _ = (
                a.looks_complete(),
                a.uuid(),
                a.main_page(),
                a.front_articles(),
            );
            let _ = (a.metadata("Title"), a.titles_with_prefix(b'C', "a", 5));
            for i in 0..a.entry_count().min(64) {
                if let Ok(e) = a.entry_by_url_index(i) {
                    let _ = a.entry_mime(&e);
                    if let Ok(t) = a.resolve(e) {
                        let _ = a.read_blob(&t);
                        let _ = a.direct_access(&t);
                    }
                }
                let _ = a.entry_by_title_index(i);
            }
        }
    }
    assert!(n >= 1, "regression inputs present");
}
