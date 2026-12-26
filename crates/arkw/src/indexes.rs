//! Copies of what a search reads, on a faster disk (`--index-dir`).
//!
//! A search is thousands of small reads all over an index. On a hard disk each
//! costs ~10 ms, so a library of large books needs many seconds for one search,
//! while pages (one or two reads) are fine. The indexes are a small part of a
//! library, so arkw can keep them, and only them, on an SSD.
//!
//! One folder per archive, `<uuid>-<size>`, with up to three files, each a plain
//! byte range of the archive:
//!
//! * `fulltext`, `title`: the embedded Xapian databases;
//! * `tail`: the entry list with its pointer tables, which end the file. Looking
//!   up a result's title and place needs them (`zim::Archive::tail`).
//!
//! The name identifies the content, so a copy never needs checking against its
//! archive. It is made under another name and renamed when complete. Copies are
//! disposable: delete the folder and arkw makes them again.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use zim::Archive;

use crate::library::{format_uuid, Book, Library};

/// Left free on the disk that holds the copies: other things live there too.
const KEEP_FREE: u64 = 20 * 1024 * 1024 * 1024;
const UNFINISHED: &str = ".part";

/// The copies' folder name for this archive.
fn folder(a: &Archive) -> String {
    format!("{}-{}", format_uuid(a.uuid()), a.file_len())
}

/// Did arkw name this? Nothing else is ever deleted.
fn is_ours(name: &str) -> bool {
    let name = name.strip_suffix(UNFINISHED).unwrap_or(name);
    let Some((uuid, size)) = name.split_at_checked(36) else {
        return false;
    };
    let dashes = [8, 13, 18, 23];
    uuid.bytes().enumerate().all(|(i, b)| {
        if dashes.contains(&i) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    }) && size
        .strip_prefix('-')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// The finished copies for this archive, if there are any.
pub fn existing(root: &Path, a: &Archive) -> Option<PathBuf> {
    let dir = root.join(folder(a));
    dir.is_dir().then_some(dir)
}

/// What to copy: file name, place in the archive, length.
fn parts(a: &Archive) -> Vec<(&'static str, u64, u64)> {
    let index = |name: &str| {
        let e = a.resolve(a.entry_by_path(b'X', name)?).ok()?;
        a.direct_access(&e).ok()?
    };
    [
        ("fulltext", index("fulltext/xapian")),
        ("title", index("title/xapian")),
        ("tail", a.tail()),
    ]
    .into_iter()
    .filter_map(|(name, at)| at.map(|at| (name, at.offset, at.len)))
    .collect()
}

fn copy(root: &Path, book: &Book) -> io::Result<()> {
    let name = folder(&book.archive);
    let part = root.join(format!("{name}{UNFINISHED}"));
    if part.exists() {
        fs::remove_dir_all(&part)?;
    }
    fs::create_dir(&part)?;
    for (file, offset, len) in parts(&book.archive) {
        use std::io::Seek;
        let mut from = File::open(&book.path)?;
        from.seek(io::SeekFrom::Start(offset))?;
        let mut to = File::create(part.join(file))?;
        if io::copy(&mut from.take(len), &mut to)? != len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        to.sync_all()?;
    }
    fs::rename(&part, root.join(name))
}

/// Bytes free for an unprivileged user on the disk of `dir`.
fn free_space(dir: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: `path` is NUL-terminated and `st` is a plain C struct that the
    // call fills in; it is read only if the call says it did.
    let st = unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut st) != 0 {
            return Err(io::Error::last_os_error());
        }
        st
    };
    // The field types differ between platforms.
    #[allow(clippy::unnecessary_cast)]
    Ok((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Delete copies of archives that are gone, and unfinished ones.
fn clean(root: &Path, lib: &Library) -> io::Result<()> {
    if lib.len() == 0 {
        return Ok(()); // more likely a disk that isn't mounted than no books
    }
    let wanted: HashSet<String> = lib.books().map(|b| folder(&b.archive)).collect();
    for ent in fs::read_dir(root)? {
        let ent = ent?;
        let name = ent.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_ours(name) && !wanted.contains(name) {
            fs::remove_dir_all(ent.path())?;
            tracing::info!(copy = name, "deleted the index copy: its archive is gone");
        }
    }
    Ok(())
}

/// Makes missing copies in the background, one book at a time.
pub struct Copier {
    root: PathBuf,
    busy: AtomicBool,
    /// Books given up on, by folder name, so that each is logged once.
    failed: Mutex<HashSet<String>>,
}

impl Copier {
    pub fn new(root: PathBuf) -> Arc<Copier> {
        Arc::new(Copier {
            root,
            busy: AtomicBool::new(false),
            failed: Mutex::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Bring the copies in line with `lib`, unless that is going on already.
    /// `copied` is called after each book, for a rescan that starts using it.
    ///
    /// A plain thread: tokio would wait for a blocking task when shutting down,
    /// and one of these can take minutes.
    pub fn start(self: &Arc<Self>, lib: Arc<Library>, copied: impl Fn() + Send + 'static) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            /// Also after a panic, or no copy would ever be made again.
            struct Done(Arc<Copier>);
            impl Drop for Done {
                fn drop(&mut self) {
                    self.0.busy.store(false, Ordering::Release);
                }
            }
            let _done = Done(me.clone());
            me.run(&lib, copied);
        });
    }

    fn run(&self, lib: &Library, copied: impl Fn()) {
        // Open the copied indexes now, not during the first search: with fifty
        // books that took seconds. Nothing happens for those already open.
        for b in lib.books().filter(|b| b.local.is_some()) {
            b.fts();
            b.title_index();
        }
        if let Err(e) = clean(&self.root, lib) {
            tracing::warn!(dir = %self.root.display(), "cannot tidy the index copies: {e}");
        }
        let mut missing: Vec<(u64, &Arc<Book>)> = lib
            .books()
            .filter(|b| existing(&self.root, &b.archive).is_none())
            .map(|b| (parts(&b.archive).iter().map(|p| p.2).sum(), b))
            .collect();
        // Small ones first: most books are fast within seconds.
        missing.sort_by_key(|(bytes, _)| *bytes);
        for (bytes, book) in missing {
            let mut failed = self.failed.lock().unwrap_or_else(|p| p.into_inner());
            if failed.contains(&folder(&book.archive)) {
                continue;
            }
            let result = match free_space(&self.root) {
                Ok(free) if free < bytes.saturating_add(KEEP_FREE) => Err(io::Error::other(
                    format!("{} MB needed, and 20 GB must stay free", bytes / 1_000_000),
                )),
                Ok(_) => copy(&self.root, book),
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => {
                    tracing::info!(book = %book.name, mb = bytes / 1_000_000, "indexes copied");
                    copied();
                }
                Err(e) => {
                    tracing::warn!(book = %book.name,
                        "indexes not copied, searching it stays slower until arkw restarts: {e}");
                    failed.insert(folder(&book.archive));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::scan;

    #[test]
    fn only_our_folders_are_deleted() {
        let id = "00112233-4455-6677-8899-aabbccddeeff";
        assert!(is_ours(&format!("{id}-12")));
        assert!(is_ours(&format!("{id}-12.part")));
        for other in [
            "",
            "photos",
            id,
            &format!("{id}-"),
            &format!("{id}-1a"),
            "é",
        ] {
            assert!(!is_ours(other), "{other}");
        }
    }

    /// With copies, a book gives the same answers; without its archive, the
    /// copies go, and nothing else does.
    #[test]
    fn copies_are_used_and_tidied() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let plain = scan(&fixtures, None, &Library::default());
        if plain.len() == 0 {
            eprintln!("skipping: no fixtures");
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-libraries")
            .join(format!("indexes-{}", std::process::id()));
        fs::create_dir_all(root.join("not ours")).unwrap();

        for b in plain.books() {
            copy(&root, b).unwrap();
        }
        let fast = scan(&fixtures, Some(&root), &plain);
        for (a, b) in plain.books().zip(fast.books()) {
            assert!(a.local.is_none() && b.local.is_some(), "{}", a.name);
            assert_eq!(a.archive.entry_count(), b.archive.entry_count());
            for i in 0..a.archive.entry_count() {
                let (x, y) = (
                    a.archive.entry_by_title_index(i),
                    b.archive.entry_by_title_index(i),
                );
                let id = |e: zim::Result<zim::Entry>| e.ok().map(|e| (e.path, e.title));
                assert_eq!(id(x), id(y));
            }
            let find = |b: &Book| {
                let page = b.fts()?.search("climate", xapian_sys::Mode::Syntax, 20);
                Some(
                    page.unwrap()
                        .hits
                        .into_iter()
                        .map(|h| h.path)
                        .collect::<Vec<_>>(),
                )
            };
            assert_eq!(find(a), find(b));
        }
        // Scanning again keeps the opened books.
        let again = scan(&fixtures, Some(&root), &fast);
        for (a, b) in fast.books().zip(again.books()) {
            assert!(Arc::ptr_eq(a, b));
        }

        let gone = "00112233-4455-6677-8899-aabbccddeeff-12";
        fs::create_dir(root.join(gone)).unwrap();
        clean(&root, &Library::default()).unwrap();
        assert!(root.join(gone).exists(), "no books at all: keep everything");
        clean(&root, &fast).unwrap();
        assert!(!root.join(gone).exists());
        assert!(root.join("not ours").exists());
        assert!(fast.books().all(|b| existing(&root, &b.archive).is_some()));
        fs::remove_dir_all(&root).unwrap();
    }
}
