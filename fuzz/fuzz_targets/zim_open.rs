//! Fuzz target: any byte string, treated as a ZIM file, must never make the
//! reader panic, hang or read out of bounds — only return errors. It drives
//! everything a request does: header, MIME list, every entry (bounded), redirect
//! resolution, blob reads (cluster decompression), metadata, the title index.
#![no_main]
use std::io::Write;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // The reader mmaps a path, so the input goes through a file in RAM.
    let path = format!("/dev/shm/arkw-fuzz-{}.zim", std::process::id());
    let Ok(mut f) = std::fs::File::create(&path) else { return };
    if f.write_all(data).is_err() {
        return;
    }
    drop(f);
    if let Ok(a) = zim::Archive::open(&path) {
        let _ = a.looks_complete();
        let _ = a.uuid();
        let _ = a.main_page();
        let _ = a.front_articles();
        let _ = a.metadata("Title");
        let _ = a.titles_with_prefix(b'C', "a", 5);
        let _ = a.entry_by_path(b'C', "index.html");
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
    let _ = std::fs::remove_file(&path);
});
