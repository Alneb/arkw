//! Debug tool: query a ZIM's embedded full-text index.
//! `cargo run -p xapian-sys --example xq -- <file.zim> <lang> <query>...`
use std::fs::File;
fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("zim path");
    let lang = args.next().unwrap_or_default();
    let a = zim::Archive::open(&path).unwrap();
    let e = a
        .entry_by_path(b'X', "fulltext/xapian")
        .expect("no FTS index");
    let da = a.direct_access(&e).unwrap().expect("index compressed");
    let mut db =
        xapian_sys::Database::open_embedded(&File::open(&path).unwrap(), da.offset).unwrap();
    let stemming = db.stemming(&lang).unwrap();
    println!("stemming: {stemming:?}");
    for q in args {
        let m = db.search(&q, stemming, 0, 5).unwrap();
        print!("{q:?} lang={lang:?}: {} (est {})", m.len(), m.estimated());
        for i in 0..m.len() {
            print!("  {}", m.hit(i).unwrap().data);
        }
        println!();
    }
}
