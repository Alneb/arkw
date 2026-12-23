//! Fuzz target: the ONE place an HTTP client's text reaches C++ — Xapian's
//! query parser and matcher (`/search?pattern=`). Any query string, against a
//! real embedded index (fixtures/climate.zim), with every stemming style arkw
//! uses, must return a result or an error: never crash, hang or corrupt memory.
//! (libxapian itself is built without ASan, so this catches crashes/aborts and
//! hangs in it; memory errors inside it would need an instrumented build.)
#![no_main]
use std::fs::File;
use std::sync::{Mutex, OnceLock};

use libfuzzer_sys::fuzz_target;
use xapian_sys::{Database, Mode, Stemming};

fn db() -> &'static Mutex<Database> {
    static DB: OnceLock<Mutex<Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../fixtures/climate.zim");
        let a = zim::Archive::open(path).expect("fixture");
        let e = a.resolve(a.entry_by_path(b'X', "fulltext/xapian").expect("index")).unwrap();
        let at = a.direct_access(&e).unwrap().expect("uncompressed index");
        Mutex::new(Database::open_embedded(&File::open(path).unwrap(), at.offset).unwrap())
    })
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    // arkw caps a query's length (routes::MAX_QUERY_LEN); stay inside it.
    let (style, q) = (data[0] % 3, String::from_utf8_lossy(&data[1..data.len().min(257)]));
    let stem = match style {
        0 => Stemming::Off,
        1 => Stemming::Prefixed("english"),
        _ => Stemming::Unprefixed("english"),
    };
    let mut d = db().lock().unwrap();
    let mode = match data[0] / 3 % 4 {
        0 => Mode::Syntax,
        1 => Mode::AnyWord,
        2 => Mode::Typing,
        _ => Mode::Mark,
    };
    if let Ok(m) = d.query(&q, stem, mode, 0, 10, 0) {
        for i in 0..m.len() {
            let _ = m.hit(i);
            let _ = m.snippet("climate change is a change in climate", 200);
        }
    };
});
