//! List every entry in title order: `cargo run -p zim --example titles -- f.zim`
fn main() -> anyhow::Result<()> {
    let a = zim::Archive::open(std::env::args().nth(1).expect("usage: titles <file.zim>"))?;
    for i in 0..a.entry_count() {
        let e = a.entry_by_title_index(i)?;
        println!(
            "{i:5} {} {:?} -> {:?}",
            e.namespace as char, e.title, e.path
        );
    }
    Ok(())
}
