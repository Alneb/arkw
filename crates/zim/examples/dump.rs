//! Spike / smoke tool: dump a ZIM's structure and locate its embedded Xapian
//! index. Run: `cargo run -p zim --example dump -- fixtures/fmhy.zim`

use zim::Archive;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).expect("usage: dump <file.zim>");
    let a = Archive::open(&path)?;
    println!("entries: {}", a.entry_count());

    if let Some(mp) = a.main_page() {
        let mp = a.resolve(mp)?;
        let body = a.read_blob(&mp)?;
        println!(
            "main page: ns={} path={:?} title={:?} mime={:?} bytes={}",
            mp.namespace as char,
            mp.path,
            mp.title,
            mp.mime_index().and_then(|m| a.mime_type(m)),
            body.len()
        );
    } else {
        println!("main page: (none)");
    }

    // First handful of entries in URL order.
    println!("-- first entries (url order) --");
    for i in 0..a.entry_count().min(8) {
        let e = a.entry_by_url_index(i)?;
        println!(
            "  [{i}] ns={} path={:?} {}",
            e.namespace as char,
            e.path,
            if e.is_redirect() { "-> redirect" } else { "" }
        );
    }

    // Text metadata (`M/*`): what the OPDS catalog and library page read.
    println!("-- metadata --");
    for name in [
        "Name",
        "Title",
        "Description",
        "Language",
        "Creator",
        "Publisher",
        "Date",
        "Flavour",
        "Tags",
        "Counter",
        "Source",
        "Scraper",
    ] {
        if let Some(v) = a.metadata_str(name) {
            let short: String = v.chars().take(120).collect();
            println!("  M/{name} = {short:?}");
        }
    }

    // Locate the full-text index and confirm it is directly accessible.
    for path in ["fulltext/xapian", "title/xapian"] {
        match a.entry_by_path(b'X', path) {
            Some(e) => match a.direct_access(&e)? {
                Some(da) => println!("X/{path}: offset={} len={} (in-place ✓)", da.offset, da.len),
                None => println!("X/{path}: present but COMPRESSED (cannot open in place)"),
            },
            None => println!("X/{path}: not present"),
        }
    }
    Ok(())
}
