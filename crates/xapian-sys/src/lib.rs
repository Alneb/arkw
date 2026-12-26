//! Safe Rust wrapper over a statically linked libxapian, scoped to what arkw
//! needs: open the full-text index **embedded in a ZIM** in place, run a query
//! the way libzim does, and read hits + highlighted snippets.
//!
//! Mechanism (see docs/DESIGN.md): the index is an uncompressed blob inside
//! the ZIM. `Xapian::Database(fd)` reads from the fd's current offset, so we
//! `dup` the ZIM's fd, seek it to the blob, and hand it over. Nothing is
//! extracted to disk.
//!
//! Threading: a Xapian `Database` must not be used from two threads at once,
//! so [`Database`] is `Send` but not `Sync` — the type system forces callers to
//! wrap it in a `Mutex` (or open one per thread) rather than relying on care.

use std::ffi::{c_char, c_int, CStr, CString};
use std::fs::File;
use std::marker::PhantomData;
use std::os::fd::IntoRawFd;
use std::ptr::NonNull;

// Force-link the static zlib libxapian.a depends on.
use libz_sys as _;

/// Marks the start / end of a matched term inside a snippet (see
/// [`MSet::snippet`]). Control bytes never occur in text extracted from HTML,
/// so they survive HTML-escaping and can be swapped for `<mark>` afterwards.
pub const MATCH_START: char = '\u{1}';
pub const MATCH_END: char = '\u{2}';

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An exception thrown inside libxapian, with its description.
    #[error("xapian: {0}")]
    Xapian(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("string contains a NUL byte")]
    Nul(#[from] std::ffi::NulError),
}

pub type Result<T> = std::result::Result<T, Error>;

mod ffi {
    use std::ffi::{c_char, c_int};

    #[repr(C)]
    pub struct ArkwDb {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct ArkwMset {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn arkw_free(p: *mut c_char);
        pub fn arkw_db_open(fd: c_int, offset: u64, err: *mut *mut c_char) -> *mut ArkwDb;
        pub fn arkw_db_free(db: *mut ArkwDb);
        pub fn arkw_db_doccount(db: *const ArkwDb, err: *mut *mut c_char) -> u32;
        pub fn arkw_db_metadata(
            db: *const ArkwDb,
            key: *const c_char,
            len: *mut usize,
            err: *mut *mut c_char,
        ) -> *mut c_char;
        pub fn arkw_db_stem_style(
            db: *const ArkwDb,
            lang: *const c_char,
            err: *mut *mut c_char,
        ) -> c_int;
        pub fn arkw_db_search(
            db: *mut ArkwDb,
            query: *const c_char,
            lang: *const c_char,
            style: c_int,
            mode: c_int,
            first: u32,
            max: u32,
            check_at_least: u32,
            err: *mut *mut c_char,
        ) -> *mut ArkwMset;
        pub fn arkw_db_words(
            db: *const ArkwDb,
            prefix: *const c_char,
            min_len: usize,
            max_len: usize,
            max: u32,
            len: *mut usize,
            err: *mut *mut c_char,
        ) -> *mut c_char;
        pub fn arkw_mset_exact(m: *const ArkwMset) -> c_int;
        pub fn arkw_mset_free(m: *mut ArkwMset);
        pub fn arkw_mset_size(m: *const ArkwMset) -> u32;
        pub fn arkw_mset_estimate(m: *const ArkwMset) -> u32;
        pub fn arkw_mset_percent(m: *const ArkwMset, i: u32) -> i32;
        pub fn arkw_mset_docid(m: *const ArkwMset, i: u32) -> u32;
        pub fn arkw_db_doc_data(
            db: *const ArkwDb,
            docid: u32,
            len: *mut usize,
            err: *mut *mut c_char,
        ) -> *mut c_char;
        pub fn arkw_db_doc_value(
            db: *const ArkwDb,
            docid: u32,
            slot: u32,
            len: *mut usize,
            err: *mut *mut c_char,
        ) -> *mut c_char;
        pub fn arkw_mset_snippet(
            m: *const ArkwMset,
            text: *const c_char,
            text_len: usize,
            max_len: usize,
            len: *mut usize,
            err: *mut *mut c_char,
        ) -> *mut c_char;
    }
}

/// Turn a shim error out-parameter into an `Error`, freeing the C string.
fn take_err(err: *mut c_char) -> Error {
    if err.is_null() {
        return Error::Xapian("unknown error (no message)".into());
    }
    // SAFETY: the shim returns a malloc'd, NUL-terminated string.
    let msg = unsafe { CStr::from_ptr(err) }
        .to_string_lossy()
        .into_owned();
    unsafe { ffi::arkw_free(err) };
    Error::Xapian(msg)
}

/// Call a shim function returning a malloc'd byte string; copy it into a
/// `String` (lossy UTF-8 — Xapian data is UTF-8 by convention) and free it.
fn take_string(f: impl FnOnce(*mut usize, *mut *mut c_char) -> *mut c_char) -> Result<String> {
    let mut len = 0usize;
    let mut err: *mut c_char = std::ptr::null_mut();
    let p = f(&mut len, &mut err);
    if p.is_null() {
        return Err(take_err(err));
    }
    // SAFETY: p points at `len` bytes allocated by the shim.
    let s = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p as *const u8, len) })
        .into_owned();
    unsafe { ffi::arkw_free(p) };
    Ok(s)
}

/// An open Xapian database (read-only).
pub struct Database {
    raw: NonNull<ffi::ArkwDb>,
}

// SAFETY: the handle owns its C++ object; moving it between threads is fine.
// It is deliberately NOT Sync (see module docs).
unsafe impl Send for Database {}

impl Database {
    /// Open the single-file database embedded at byte `offset` of `file`
    /// (e.g. a ZIM's `X/fulltext/xapian` blob, located with
    /// `zim::Archive::direct_access`). `file` itself is untouched: Xapian gets
    /// (and will close) a duplicate descriptor.
    pub fn open_embedded(file: &File, offset: u64) -> Result<Database> {
        let fd: c_int = file.try_clone()?.into_raw_fd();
        let mut err: *mut c_char = std::ptr::null_mut();
        // SAFETY: fd is an owned, open descriptor whose ownership moves to the shim.
        let raw = unsafe { ffi::arkw_db_open(fd, offset, &mut err) };
        NonNull::new(raw)
            .map(|raw| Database { raw })
            .ok_or_else(|| take_err(err))
    }

    pub fn doc_count(&self) -> Result<u32> {
        let mut err: *mut c_char = std::ptr::null_mut();
        let n = unsafe { ffi::arkw_db_doccount(self.raw.as_ptr(), &mut err) };
        if err.is_null() {
            Ok(n)
        } else {
            Err(take_err(err))
        }
    }

    /// User metadata stored in the index; empty when absent. libzim writes
    /// `language` (ISO 639-3), `stopwords`, `valuesmap` (e.g. `title:0;wordcount:1`).
    pub fn metadata(&self, key: &str) -> Result<String> {
        let key = CString::new(key)?;
        take_string(|len, err| unsafe {
            ffi::arkw_db_metadata(self.raw.as_ptr(), key.as_ptr(), len, err)
        })
    }

    /// Work out how this index stored word stems, given the Xapian stemmer
    /// for its language (`"english"`, `"en"`; empty → no stemmer → [`Stemming::Off`]).
    ///
    /// Real ZIMs come in three styles and a query only matches when parsed
    /// the same way (see the shim's `arkw_db_stem_style`):
    /// plain words only → `Off`; words plus `Z`-prefixed stems → `Prefixed`;
    /// bare stems (`climat`) → `Unprefixed`. Costs one scan of a few
    /// thousand terms — call once per opened index, not per query.
    pub fn stemming<'a>(&self, lang: &'a str) -> Result<Stemming<'a>> {
        let l = CString::new(lang)?;
        let mut err: *mut c_char = std::ptr::null_mut();
        match unsafe { ffi::arkw_db_stem_style(self.raw.as_ptr(), l.as_ptr(), &mut err) } {
            0 => Ok(Stemming::Off),
            1 => Ok(Stemming::Prefixed(lang)),
            2 => Ok(Stemming::Unprefixed(lang)),
            _ => Err(take_err(err)),
        }
    }

    /// Run `query` (Xapian query-parser syntax, AND by default; phrases,
    /// `AND`/`OR`/`NOT`, `+`/`-` work) and return hits ranked
    /// `[first, first + max)`. `stemming` must come from [`stemming`](Self::stemming)
    /// on this same database.
    pub fn search(
        &mut self,
        query: &str,
        stemming: Stemming<'_>,
        first: u32,
        max: u32,
    ) -> Result<MSet<'_>> {
        self.query(query, stemming, Mode::Syntax, first, max, 0)
    }

    /// [`search`](Self::search) with a choice of how the words are read. The
    /// total is exact when it is below `check_at_least` ([`MSet::exact`]).
    pub fn query(
        &mut self,
        query: &str,
        stemming: Stemming<'_>,
        mode: Mode,
        first: u32,
        max: u32,
        check_at_least: u32,
    ) -> Result<MSet<'_>> {
        let q = CString::new(query)?;
        let (lang, style) = match stemming {
            Stemming::Off => ("", 0),
            Stemming::Prefixed(l) => (l, 1),
            Stemming::Unprefixed(l) => (l, 2),
        };
        let l = CString::new(lang)?;
        let mut err: *mut c_char = std::ptr::null_mut();
        let raw = unsafe {
            ffi::arkw_db_search(
                self.raw.as_ptr(),
                q.as_ptr(),
                l.as_ptr(),
                style,
                mode as c_int,
                first,
                max,
                check_at_least,
                &mut err,
            )
        };
        NonNull::new(raw)
            .map(|raw| MSet {
                raw,
                _db: PhantomData,
            })
            .ok_or_else(|| take_err(err))
    }

    /// The data of document `docid`. For a libzim index: the entry path *with*
    /// its namespace, e.g. `C/torrenting`.
    pub fn data(&self, docid: u32) -> Result<String> {
        take_string(|len, err| unsafe { ffi::arkw_db_doc_data(self.raw.as_ptr(), docid, len, err) })
    }

    /// Value slot `slot` of document `docid` (libzim: the `valuesmap` metadata
    /// names the slots).
    pub fn value(&self, docid: u32, slot: u32) -> Result<String> {
        take_string(|len, err| unsafe {
            ffi::arkw_db_doc_value(self.raw.as_ptr(), docid, slot, len, err)
        })
    }

    /// Indexed words starting with `prefix`, `bytes` long, with the number of
    /// documents each is in. Reads at most `max` terms.
    pub fn words(
        &self,
        prefix: &str,
        bytes: std::ops::RangeInclusive<usize>,
        max: u32,
    ) -> Result<Vec<(String, u32)>> {
        let p = CString::new(prefix)?;
        let s = take_string(|len, err| unsafe {
            ffi::arkw_db_words(
                self.raw.as_ptr(),
                p.as_ptr(),
                *bytes.start(),
                *bytes.end(),
                max,
                len,
                err,
            )
        })?;
        Ok(s.lines()
            .filter_map(|l| l.split_once('\t'))
            .filter_map(|(w, n)| Some((w.to_owned(), n.parse().ok()?)))
            .collect())
    }
}

/// How the words of a query are read. The numbers are the shim's `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Query syntax (`AND`, `-word`, `"…"`); every word is required.
    Syntax = 0,
    /// Plain words; any of them will do.
    AnyWord = 1,
    /// Plain words, all required; the last may be unfinished.
    Typing = 2,
    /// Not for finding pages: a query to make [`MSet::snippet`]s with.
    Mark = 3,
    /// Plain words, all required, all finished.
    AllWords = 4,
}

/// How queries against one index are stemmed. The language travels inside
/// the stemmed variants, so "stem with no language" cannot be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stemming<'a> {
    /// The index holds plain words: never stem the query.
    Off,
    /// Words plus `Z`-prefixed stems (Xapian `STEM_SOME`): stem query words
    /// except capitalised ones / phrases, matching against `Z` terms.
    Prefixed(&'a str),
    /// The index holds bare stems only (Xapian `STEM_ALL`, modern libzim).
    Unprefixed(&'a str),
}

impl Drop for Database {
    fn drop(&mut self) {
        unsafe { ffi::arkw_db_free(self.raw.as_ptr()) }
    }
}

/// One page of search results. Borrows the database mutably: Xapian result
/// sets share internals with it, so no other query may run on that database
/// while this is alive.
pub struct MSet<'db> {
    raw: NonNull<ffi::ArkwMset>,
    _db: PhantomData<&'db mut Database>,
}

/// One hit's identity and rank.
#[derive(Debug, Clone, Copy)]
pub struct Hit {
    /// Its document: see [`Database::data`] and [`Database::value`].
    pub docid: u32,
    /// Relevance 0–100.
    pub percent: i32,
}

impl MSet<'_> {
    /// Hits on this page.
    pub fn len(&self) -> u32 {
        unsafe { ffi::arkw_mset_size(self.raw.as_ptr()) }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Xapian's estimate of the total number of matches (for "about N results").
    pub fn estimated(&self) -> u32 {
        unsafe { ffi::arkw_mset_estimate(self.raw.as_ptr()) }
    }

    /// Is [`estimated`](Self::estimated) the true number?
    pub fn exact(&self) -> bool {
        unsafe { ffi::arkw_mset_exact(self.raw.as_ptr()) != 0 }
    }

    /// Hit `i` (0-based within this page). Panics if `i >= len()`.
    pub fn hit(&self, i: u32) -> Hit {
        assert!(i < self.len(), "hit index out of range");
        Hit {
            docid: unsafe { ffi::arkw_mset_docid(self.raw.as_ptr(), i) },
            percent: unsafe { ffi::arkw_mset_percent(self.raw.as_ptr(), i) },
        }
    }

    /// A snippet of `text` (an article's plain text) around this query's
    /// matches, at most ~`max_len` bytes. Matches are wrapped in
    /// [`MATCH_START`]…[`MATCH_END`]; escape the result for HTML first, then
    /// replace the markers with `<mark>`/`</mark>`.
    pub fn snippet(&self, text: &str, max_len: usize) -> Result<String> {
        take_string(|len, err| unsafe {
            ffi::arkw_mset_snippet(
                self.raw.as_ptr(),
                text.as_ptr() as *const c_char,
                text.len(),
                max_len,
                len,
                err,
            )
        })
    }
}

impl Drop for MSet<'_> {
    fn drop(&mut self) {
        unsafe { ffi::arkw_mset_free(self.raw.as_ptr()) }
    }
}
