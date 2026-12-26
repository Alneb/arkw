//! Pure-Rust reader for the openZIM (`.zim`) archive format.
//!
//! Scope: everything arkw needs to *serve* a ZIM — random access to entries by
//! path, the main page, title-ordered iteration (for suggestions), metadata,
//! and the byte range of an uncompressed blob (so libxapian can open the
//! embedded full-text index in place). It does not write ZIMs.
//!
//! Format reference: <https://wiki.openzim.org/wiki/ZIM_file_format>. The reader
//! targets the "new namespace" layout (version ≥ 6: content in `C`, metadata in
//! `M`, search/listing in `X`, well-known in `W`) used by every current archive,
//! while still parsing the shared on-disk structures.
//!
//! The file is `mmap`ed read-only; clusters are decompressed lazily and cached.
//! A 127 GB archive therefore costs almost nothing until an entry is touched.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use memmap2::Mmap;

mod read;
use read::{u16le, u32le, u64le};

/// `ZIM\x04` — openZIM magic number (0x044D_495A), little-endian on disk.
const MAGIC: u32 = 0x044D_495A;
const HEADER_LEN: usize = 80;

/// Sentinel mimetype in a directory entry marking a redirect (vs. content).
const MIME_REDIRECT: u16 = 0xFFFF;
const MIME_LINKTARGET: u16 = 0xFFFE;
const MIME_DELETED: u16 = 0xFFFD;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o opening ZIM: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a ZIM file (bad magic)")]
    BadMagic,
    #[error("ZIM truncated or malformed: {0}")]
    Malformed(&'static str),
    #[error("unsupported cluster compression: {0}")]
    Compression(u8),
    #[error("index {0} out of range")]
    OutOfRange(u32),
}

// Decompression (liblzma/zstd) surfaces `std::io::Error`, which folds into
// `Error::Io` via `?` — one arm covers both open-time and decode-time i/o.

pub type Result<T> = std::result::Result<T, Error>;

/// Parsed ZIM header (the fixed 80-byte prefix). Field names follow the spec.
#[derive(Debug, Clone)]
struct Header {
    /// Format version (bytes 4..8). Major 6 with minor >= 1 means the "new
    /// namespace scheme": all user content in `C`. Older archives put
    /// articles in `A` (and images in `I`, metadata in `M`, …).
    major_version: u16,
    minor_version: u16,
    uuid: [u8; 16],
    entry_count: u32,
    cluster_count: u32,
    url_ptr_pos: u64,
    title_ptr_pos: u64,
    cluster_ptr_pos: u64,
    mime_list_pos: u64,
    main_page: u32,
    checksum_pos: u64,
}

impl Header {
    fn parse(b: &[u8]) -> Result<Header> {
        if b.len() < HEADER_LEN {
            return Err(Error::Malformed("file shorter than header"));
        }
        if u32le(b, 0) != MAGIC {
            return Err(Error::BadMagic);
        }
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&b[8..24]);
        Ok(Header {
            major_version: u16::from_le_bytes([b[4], b[5]]),
            minor_version: u16::from_le_bytes([b[6], b[7]]),
            uuid,
            entry_count: u32le(b, 24),
            cluster_count: u32le(b, 28),
            url_ptr_pos: u64le(b, 32),
            title_ptr_pos: u64le(b, 40),
            cluster_ptr_pos: u64le(b, 48),
            mime_list_pos: u64le(b, 56),
            main_page: u32le(b, 64),
            checksum_pos: u64le(b, 72),
        })
    }
}

/// A resolved directory entry.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Index into the URL pointer list (stable id within the archive).
    pub index: u32,
    pub namespace: u8,
    pub path: String,
    pub title: String,
    kind: EntryKind,
}

#[derive(Debug, Clone)]
enum EntryKind {
    Content { mime: u16, cluster: u32, blob: u32 },
    Redirect { target: u32 },
}

impl Entry {
    pub fn is_redirect(&self) -> bool {
        matches!(self.kind, EntryKind::Redirect { .. })
    }
    /// For a content entry, the index of its MIME type in the archive's MIME list.
    pub fn mime_index(&self) -> Option<u16> {
        match self.kind {
            EntryKind::Content { mime, .. } => Some(mime),
            EntryKind::Redirect { .. } => None,
        }
    }
    /// For a redirect, the URL-list index it points at.
    pub fn redirect_target(&self) -> Option<u32> {
        match self.kind {
            EntryKind::Redirect { target } => Some(target),
            EntryKind::Content { .. } => None,
        }
    }
}

/// The absolute byte range of a blob stored in an *uncompressed* cluster.
/// This is how the embedded Xapian index is opened in place: `lseek` the ZIM's
/// own fd to `offset` and hand the fd to `Xapian::Database`.
#[derive(Debug, Clone, Copy)]
pub struct DirectAccess {
    pub offset: u64,
    pub len: u64,
}

/// Every [`STEP`]th key of a sorted list, in memory.
///
/// A binary search in a list of 30 million entries reads some 25 of them, the
/// first 15 or so far apart: on a hard disk, 15 movements of its arm. With these
/// it starts at the right stretch, and what is left lies in one place.
struct Signposts(Vec<Key>);

/// Namespace and name.
type Key = (u8, Box<[u8]>);

const STEP: u32 = 4096;

impl Signposts {
    /// Where the first entry not below `key` can be: `lo..=hi`, for `n` entries.
    fn narrow(&self, key: (u8, &[u8]), n: u32) -> (u32, u32) {
        let after = self.0.partition_point(|(ns, k)| (*ns, &**k) < key) as u32;
        (
            after.saturating_sub(1).saturating_mul(STEP).min(n),
            after.saturating_mul(STEP).min(n),
        )
    }
}

/// A memory-mapped ZIM archive, ready for random access.
pub struct Archive {
    /// The same file, for reads that must not bring their surroundings along.
    file: File,
    by_path: OnceLock<Option<Signposts>>,
    by_title: OnceLock<Option<Signposts>>,
    mmap: Mmap,
    header: Header,
    mime_list: Vec<String>,
    /// Decompressed-cluster cache, keyed by cluster index. Small, first in first out.
    cache: Mutex<ClusterCache>,
}

impl Archive {
    /// Open and parse a ZIM file. The data is mmaped; parsing only reads the
    /// header, MIME list, and validates the pointer tables are in range.
    pub fn open(path: impl AsRef<Path>) -> Result<Archive> {
        let file = File::open(path)?;
        // SAFETY: the file is opened read-only and treated as immutable for the
        // lifetime of the map (ZIMs on the server are served from a :ro mount).
        let mmap = unsafe { Mmap::map(&file)? };
        let header = Header::parse(&mmap)?;
        let mime_list = parse_mime_list(&mmap, header.mime_list_pos as usize)?;
        let archive = Archive {
            file,
            by_path: OnceLock::new(),
            by_title: OnceLock::new(),
            mmap,
            header,
            mime_list,
            cache: Mutex::new(ClusterCache::new(64)),
        };
        archive.expect_random_reads();
        Ok(archive)
    }

    /// Tell the system that the entry list and the pointer tables are read here
    /// and there. It would otherwise fetch up to megabytes around every miss.
    fn expect_random_reads(&self) {
        let h = &self.header;
        let n = h.entry_count;
        let table = |pos: u64, len: u64| Some((usize::try_from(pos).ok()?, len as usize));
        let entries = n.checked_sub(1).and_then(|last| {
            let (a, b) = (self.entry_offset(0).ok()?, self.entry_offset(last).ok()?);
            Some((a, b.checked_sub(a)?))
        });
        let parts = [
            table(h.url_ptr_pos, u64::from(n) * 8),
            table(h.title_ptr_pos, u64::from(n) * 4),
            table(h.cluster_ptr_pos, u64::from(h.cluster_count) * 8),
            entries,
        ];
        for (start, len) in parts.into_iter().flatten() {
            if start.checked_add(len).is_some_and(|e| e <= self.mmap.len()) {
                // Only a hint.
                let _ = self.mmap.advise_range(memmap2::Advice::Random, start, len);
            }
        }
    }

    /// Have `len` bytes at `start` read in the background, at most 4 MiB.
    fn will_need(&self, start: usize, len: usize) {
        /// Linux cuts a longer request to the disk's read-ahead size.
        const PIECE: usize = 128 * 1024;
        let end = start
            .saturating_add(len.min(4 * 1024 * 1024))
            .min(self.mmap.len());
        for at in (start..end).step_by(PIECE) {
            // Only a hint: without it the bytes are read when needed.
            let _ = self
                .mmap
                .advise_range(memmap2::Advice::WillNeed, at, PIECE.min(end - at));
        }
    }

    /// Have the entries `lo..=hi` of the entry list read in one go: a binary
    /// search between them would otherwise read a dozen places one by one.
    pub fn prefetch_entries(&self, lo: u32, hi: u32) {
        /// Rather than that much, read what the search touches.
        const MOST: usize = 4 * 1024 * 1024;
        let hi = hi.min(self.header.entry_count.saturating_sub(1));
        if lo > hi || (hi - lo) as usize > MOST / 8 {
            return;
        }
        if let Ok(at) = off(self.header.url_ptr_pos as usize, lo as usize * 8) {
            self.will_need(at, (hi - lo + 1) as usize * 8);
        }
        if let (Ok(a), Ok(b)) = (self.entry_offset(lo), self.entry_offset(hi)) {
            // libzim writes entries in this order; others may not.
            if let Some(len) = b.checked_sub(a).filter(|l| *l <= MOST) {
                self.will_need(a, len + 256);
            }
        }
    }

    /// The same for the positions `lo..=hi` of the title list.
    fn prefetch_titles(&self, lo: u32, hi: u32) {
        let hi = hi.min(self.header.entry_count.saturating_sub(1));
        if lo > hi || hi - lo > 8 * STEP {
            return;
        }
        let table = self.header.title_ptr_pos as usize;
        let at = |i: u32| off(table, i as usize * 4);
        if let Ok(start) = at(lo) {
            self.will_need(start, (hi - lo + 1) as usize * 4);
        }
        let entry = |i| self.read_u32(at(i)?);
        if let (Ok(a), Ok(b)) = (entry(lo), entry(hi)) {
            // Titles are mostly in the order of the paths.
            self.prefetch_entries(a, b);
        }
    }

    /// Read the signposts that make look-ups fast. Optional, and slow on a hard
    /// disk (up to a minute for the largest archives), so for a background
    /// thread; look-ups work before and during it.
    pub fn read_signposts(&self) {
        let n = self.header.entry_count;
        if n < 8 * STEP {
            return;
        }
        // With an unreadable entry there are none, and look-ups stay slow.
        let posts = |key: &dyn Fn(u32) -> Option<Key>| {
            let all: Option<Vec<_>> = (0..n).step_by(STEP as usize).map(key).collect();
            all.map(Signposts)
        };
        self.by_path
            .get_or_init(|| posts(&|i| self.key_of(i).map(|(key, _)| key)));
        self.by_title.get_or_init(|| {
            posts(&|i| {
                let mut b = [0; 4];
                let at = self.header.title_ptr_pos.checked_add(u64::from(i) * 4)?;
                self.file.read_exact_at(&mut b, at).ok()?;
                let ((ns, _), title) = self.key_of(u32::from_le_bytes(b))?;
                Some((ns, title))
            })
        });
    }

    /// Namespace and path, and title, of an entry, by reading just that: through the
    /// memory map, the system would fetch megabytes around it.
    fn key_of(&self, index: u32) -> Option<(Key, Box<[u8]>)> {
        if index >= self.header.entry_count {
            return None;
        }
        let mut b = [0; 8];
        let at = self.header.url_ptr_pos.checked_add(u64::from(index) * 8)?;
        self.file.read_exact_at(&mut b, at).ok()?;
        let at = u64::from_le_bytes(b);
        let mut b = [0; 1024];
        let len = self.file.read_at(&mut b, at).ok()?;
        let e = match parse_dirent(b.get(..len)?, index, 0) {
            Ok(e) => e,
            // Longer than that: the usual way.
            Err(_) => self.entry_by_url_index(index).ok()?,
        };
        let bytes = |s: String| s.into_bytes().into_boxed_slice();
        Some(((e.namespace, bytes(e.path)), bytes(e.title)))
    }

    /// Tell the system that this entry's content is about to be read, all of it.
    pub fn prefetch(&self, entry: &Entry) {
        let EntryKind::Content { cluster, .. } = entry.kind else {
            return;
        };
        let (Ok(start), Ok(end)) = (
            self.cluster_offset(cluster),
            self.next_cluster_start(cluster),
        ) else {
            return;
        };
        if let Some(len) = end.min(self.mmap.len()).checked_sub(start) {
            self.will_need(start, len);
        }
    }

    /// Cheap structural completeness check: a finished ZIM ends with a 16-byte
    /// MD5 whose position the header records, so `checksumPos + 16 == len`.
    /// A file still being copied/downloaded in place fails this, which is how
    /// the server's hot-reload avoids serving half-written archives. (It does
    /// not verify the MD5 itself — that would read the whole file.)
    pub fn looks_complete(&self) -> bool {
        self.header.checksum_pos.checked_add(16) == Some(self.mmap.len() as u64)
    }

    /// Namespace holding the articles: `C` for new-scheme archives (format
    /// 6.1+), `A` for older ones. Use it wherever entries are *enumerated*
    /// (title search, random article); single lookups can just try both.
    pub fn content_namespace(&self) -> u8 {
        let h = &self.header;
        if h.major_version > 6 || (h.major_version == 6 && h.minor_version >= 1) {
            b'C'
        } else {
            b'A'
        }
    }

    /// Size of the archive file in bytes.
    pub fn file_len(&self) -> u64 {
        self.mmap.len() as u64
    }

    pub fn entry_count(&self) -> u32 {
        self.header.entry_count
    }

    pub fn mime_type(&self, index: u16) -> Option<&str> {
        self.mime_list.get(index as usize).map(String::as_str)
    }

    /// The archive's 16-byte UUID from the header. Stable per build of a ZIM,
    /// so it makes a good HTTP ETag component (content never changes for a uuid).
    pub fn uuid(&self) -> [u8; 16] {
        self.header.uuid
    }

    /// The MIME type of a (resolved) content entry, or `None` for a redirect.
    pub fn entry_mime(&self, entry: &Entry) -> Option<&str> {
        entry.mime_index().and_then(|m| self.mime_type(m))
    }

    /// Raw value of metadata item `M/<name>` (e.g. `Title`, `Description`,
    /// `Language`, `Illustration_48x48@1`). Text items are UTF-8.
    pub fn metadata(&self, name: &str) -> Option<Vec<u8>> {
        let e = self.entry_by_path(b'M', name)?;
        let e = self.resolve(e).ok()?;
        self.read_blob(&e).ok()
    }

    /// Text metadata item as a trimmed string; `None` if absent or empty.
    pub fn metadata_str(&self, name: &str) -> Option<String> {
        let raw = self.metadata(name)?;
        let s = String::from_utf8_lossy(&raw).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    /// Up to `limit` entries in namespace `ns` whose title starts with `prefix`,
    /// in title order. The header's title pointer list is sorted by
    /// (namespace, title bytes), so this is a lower-bound binary search followed
    /// by a short forward scan — O(log n + limit) dirent reads. Byte-exact
    /// (case-sensitive); callers wanting case folding try several casings.
    pub fn titles_with_prefix(&self, ns: u8, prefix: &str, limit: usize) -> Vec<Entry> {
        let key = (ns, prefix.as_bytes());
        let n = self.header.entry_count;
        let (mut lo, mut hi) = match self.by_title.get().and_then(Option::as_ref) {
            Some(posts) => posts.narrow(key, n),
            None => (0, n),
        };
        self.prefetch_titles(lo, hi);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let Ok(e) = self.entry_by_title_index(mid) else {
                return Vec::new();
            };
            if (e.namespace, e.title.as_bytes()) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut out = Vec::new();
        let mut i = lo;
        while i < n && out.len() < limit {
            let Ok(e) = self.entry_by_title_index(i) else {
                break;
            };
            if e.namespace != ns || !e.title.as_bytes().starts_with(prefix.as_bytes()) {
                break;
            }
            out.push(e);
            i += 1;
        }
        out
    }

    /// URL-list indexes of the "front articles" (real pages, not assets), from
    /// `X/listing/titleOrdered/v1` — a packed little-endian u32 array. `None`
    /// when the archive predates that listing. Used for `/random`. On a large
    /// Wikipedia this is ~25 MB, so callers should load it once and cache it.
    pub fn front_articles(&self) -> Option<Vec<u32>> {
        let e = self.entry_by_path(b'X', "listing/titleOrdered/v1")?;
        let raw = self.read_blob(&self.resolve(e).ok()?).ok()?;
        Some(raw.chunks_exact(4).map(|c| u32le(c, 0)).collect())
    }

    /// The archive's main page entry, if the header declares one.
    pub fn main_page(&self) -> Option<Entry> {
        let mp = self.header.main_page;
        if mp == u32::MAX {
            return None;
        }
        self.entry_by_url_index(mp).ok()
    }

    /// Read the directory entry at URL-list position `index`.
    pub fn entry_by_url_index(&self, index: u32) -> Result<Entry> {
        if index >= self.header.entry_count {
            return Err(Error::OutOfRange(index));
        }
        parse_dirent(&self.mmap, index, self.entry_offset(index)?)
    }

    fn entry_offset(&self, index: u32) -> Result<usize> {
        let at = off(self.header.url_ptr_pos as usize, index as usize * 8)?;
        Ok(self.read_u64(at)? as usize)
    }

    /// Read the directory entry at title-list position `n` (0-based, title order).
    pub fn entry_by_title_index(&self, n: u32) -> Result<Entry> {
        if n >= self.header.entry_count {
            return Err(Error::OutOfRange(n));
        }
        let ptr_pos = off(self.header.title_ptr_pos as usize, n as usize * 4)?;
        let url_index = self.read_u32(ptr_pos)?;
        self.entry_by_url_index(url_index)
    }

    /// Follow redirects to the content entry they ultimately resolve to.
    /// Bounded to avoid a cycle wedging a request.
    pub fn resolve(&self, mut entry: Entry) -> Result<Entry> {
        for _ in 0..16 {
            match entry.kind {
                EntryKind::Redirect { target } => entry = self.entry_by_url_index(target)?,
                EntryKind::Content { .. } => return Ok(entry),
            }
        }
        Err(Error::Malformed("redirect loop"))
    }

    /// Look up an entry by namespace byte and path, via binary search over the
    /// URL pointer list (which is sorted by namespace then path bytes).
    pub fn entry_by_path(&self, namespace: u8, path: &str) -> Option<Entry> {
        let key = (namespace, path.as_bytes());
        let n = self.header.entry_count;
        let (mut lo, mut hi) = match self.by_path.get().and_then(Option::as_ref) {
            // The entry at `hi` may be the one itself.
            Some(posts) => {
                let (lo, hi) = posts.narrow(key, n);
                (lo, hi.saturating_add(1).min(n))
            }
            None => (0, n),
        };
        self.prefetch_entries(lo, hi);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let e = self.entry_by_url_index(mid).ok()?;
            let here = (e.namespace, e.path.as_bytes());
            match here.cmp(&key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(e),
            }
        }
        None
    }

    /// Return the decompressed bytes of the blob a content entry references.
    pub fn read_blob(&self, entry: &Entry) -> Result<Vec<u8>> {
        let (cluster, blob) = match entry.kind {
            EntryKind::Content { cluster, blob, .. } => (cluster, blob),
            EntryKind::Redirect { .. } => return Err(Error::Malformed("blob of a redirect")),
        };
        self.cluster_blob(cluster, blob, true)
    }

    /// [`read_blob`](Self::read_blob) for content that won't be asked for again
    /// soon: what was decompressed for it is not kept in memory.
    pub fn read_blob_once(&self, entry: &Entry) -> Result<Vec<u8>> {
        match entry.kind {
            EntryKind::Content { cluster, blob, .. } => self.cluster_blob(cluster, blob, false),
            EntryKind::Redirect { .. } => Err(Error::Malformed("blob of a redirect")),
        }
    }

    /// `len` bytes of the file at `offset` (from [`direct_access`]), or `None`
    /// if that range isn't inside the file — checked, never a panic. Lets the
    /// server stream a large uncompressed entry in chunks instead of copying
    /// it whole.
    ///
    /// [`direct_access`]: Self::direct_access
    pub fn raw_range(&self, offset: u64, len: u64) -> Option<&[u8]> {
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        self.mmap.get(start..end)
    }

    /// If a content entry's cluster is stored uncompressed, return the absolute
    /// byte range of its blob within the file. `None` for compressed clusters.
    /// Used to open the embedded Xapian index without extracting it.
    pub fn direct_access(&self, entry: &Entry) -> Result<Option<DirectAccess>> {
        let (cluster, blob) = match entry.kind {
            EntryKind::Content { cluster, blob, .. } => (cluster, blob),
            EntryKind::Redirect { .. } => return Ok(None),
        };
        let cl_off = self.cluster_offset(cluster)?;
        let info = *self
            .mmap
            .get(cl_off)
            .ok_or(Error::Malformed("cluster header past EOF"))?;
        let comp = info & 0x0F;
        let extended = info & 0x10 != 0;
        if comp != 0 && comp != 1 {
            return Ok(None); // compressed: no in-place access
        }
        // Blob offsets live immediately after the 1-byte cluster header.
        let body = off(cl_off, 1)?;
        let (o0, o1) = self.blob_bounds(body, blob, extended)?;
        let (start, end) = (off(body, o0)?, off(body, o1)?);
        if start > end || end > self.mmap.len() {
            return Err(Error::Malformed("blob bounds outside the file"));
        }
        Ok(Some(DirectAccess {
            offset: start as u64,
            len: (end - start) as u64,
        }))
    }

    // ── internals ──────────────────────────────────────────────────────────

    fn cluster_offset(&self, cluster: u32) -> Result<usize> {
        if cluster >= self.header.cluster_count {
            return Err(Error::OutOfRange(cluster));
        }
        let ptr = off(self.header.cluster_ptr_pos as usize, cluster as usize * 8)?;
        Ok(self.read_u64(ptr)? as usize)
    }

    /// The [start, end) offsets (relative to the cluster body) of blob `blob`,
    /// reading from `body` where the offset table begins. Works for compressed
    /// clusters too — but then the offsets are into the *decompressed* body, so
    /// this helper is only called with the body of an uncompressed cluster or
    /// with a decompressed buffer base of 0 (see `cluster_blob`).
    fn blob_bounds(&self, body: usize, blob: u32, extended: bool) -> Result<(usize, usize)> {
        let step = if extended { 8 } else { 4 };
        let read = |i: u32| -> Result<usize> {
            let at = off(body, i as usize * step)?;
            Ok(if extended {
                self.read_u64(at)? as usize
            } else {
                self.read_u32(at)? as usize
            })
        };
        // The first offset is the table's own size; 0 (or < step) would
        // underflow the count — malformed, not a panic.
        let count = (read(0)? / step)
            .checked_sub(1)
            .ok_or(Error::Malformed("empty blob table"))?;
        if blob as usize >= count {
            return Err(Error::OutOfRange(blob));
        }
        let next = blob.checked_add(1).ok_or(Error::OutOfRange(blob))?;
        Ok((read(blob)?, read(next)?))
    }

    fn cluster_blob(&self, cluster: u32, blob: u32, keep: bool) -> Result<Vec<u8>> {
        let cl_off = self.cluster_offset(cluster)?;
        let info = *self
            .mmap
            .get(cl_off)
            .ok_or(Error::Malformed("cluster EOF"))?;
        let comp = info & 0x0F;
        let extended = info & 0x10 != 0;
        let body = off(cl_off, 1)?;

        if comp == 0 || comp == 1 {
            let (o0, o1) = self.blob_bounds(body, blob, extended)?;
            return Ok(slice(&self.mmap, off(body, o0)?, off(body, o1)?)?.to_vec());
        }

        // Compressed cluster: decompress the whole body (cached if `keep`), then slice.
        let data = self.decompressed_cluster(cluster, cl_off, comp, keep)?;
        let (o0, o1) = bounds_in(&data, blob, extended)?;
        Ok(slice(&data, o0, o1)?.to_vec())
    }

    fn decompressed_cluster(
        &self,
        cluster: u32,
        cl_off: usize,
        comp: u8,
        keep: bool,
    ) -> Result<std::sync::Arc<Vec<u8>>> {
        if let Some(hit) = self.cache.lock().unwrap().get(cluster) {
            return Ok(hit);
        }
        // The compressed stream runs to the next cluster (or checksum/EOF).
        let end = self.next_cluster_start(cluster)?;
        // Checked: in a truncated or malformed file the next cluster can start
        // past EOF or before this one (found by fuzzing: a panic, not an error).
        let src = self.mmap.get(off(cl_off, 1)?..end).ok_or(Error::Malformed(
            "cluster extends past the file or overlaps the next",
        ))?;
        let out = match comp {
            4 => bounded_decode(liblzma::read::XzDecoder::new(src))?,
            5 => bounded_decode(zstd::stream::read::Decoder::with_buffer(src)?)?,
            other => return Err(Error::Compression(other)),
        };
        let arc = std::sync::Arc::new(out);
        if keep {
            self.cache.lock().unwrap().put(cluster, arc.clone());
        }
        Ok(arc)
    }

    /// File offset where the data after `cluster` begins: the next cluster's
    /// offset, or the checksum/EOF for the last one.
    fn next_cluster_start(&self, cluster: u32) -> Result<usize> {
        // `checked_add`: a cluster number of u32::MAX must not overflow.
        if let Some(next) = cluster
            .checked_add(1)
            .filter(|&n| n < self.header.cluster_count)
        {
            self.cluster_offset(next)
        } else {
            // Last cluster: decoders stop at the stream end regardless; give EOF.
            Ok(self.mmap.len())
        }
    }

    fn read_u32(&self, at: usize) -> Result<u32> {
        u32le_checked(&self.mmap, at)
    }
    fn read_u64(&self, at: usize) -> Result<u64> {
        if !fits(&self.mmap, at, 8) {
            return Err(Error::Malformed("u64 past EOF"));
        }
        Ok(u64le(&self.mmap, at))
    }
}

/// The directory entry at `at` in `b`.
fn parse_dirent(b: &[u8], index: u32, at: usize) -> Result<Entry> {
    // Every field offset is checked: `at` comes from the file.
    let f = |n: usize| off(at, n);
    let mime = u16le_checked(b, at)?;
    let param_len = *b.get(f(2)?).ok_or(Error::Malformed("dirent trunc"))? as usize;
    let namespace = *b.get(f(3)?).ok_or(Error::Malformed("dirent trunc"))?;
    // off+4..8: revision (unused). Then the variant-specific u32, and
    // `after` is the byte offset where the url string begins.
    let (kind, after) = if mime == MIME_REDIRECT || mime == MIME_LINKTARGET || mime == MIME_DELETED
    {
        let target = u32le_checked(b, f(8)?)?;
        (EntryKind::Redirect { target }, f(12)?)
    } else {
        let cluster = u32le_checked(b, f(8)?)?;
        let blob = u32le_checked(b, f(12)?)?;
        (
            EntryKind::Content {
                mime,
                cluster,
                blob,
            },
            f(16)?,
        )
    };
    let (path, rest) = cstr(b, after)?;
    let (title, _) = cstr(b, rest)?;
    let title = if title.is_empty() {
        path.clone()
    } else {
        title
    };
    let _ = param_len; // parameter data trails the title; unused by the server
    Ok(Entry {
        index,
        namespace,
        path,
        title,
        kind,
    })
}

/// Blob bounds within an already-decompressed cluster body (base 0).
fn bounds_in(data: &[u8], blob: u32, extended: bool) -> Result<(usize, usize)> {
    let step = if extended { 8 } else { 4 };
    let read = |i: u32| -> Result<usize> {
        let at = i as usize * step;
        if !fits(data, at, step) {
            return Err(Error::Malformed("blob offset past cluster"));
        }
        Ok(if extended {
            u64le(data, at) as usize
        } else {
            u32le(data, at) as usize
        })
    };
    let count = (read(0)? / step)
        .checked_sub(1)
        .ok_or(Error::Malformed("empty blob table"))?;
    if blob as usize >= count {
        return Err(Error::OutOfRange(blob));
    }
    let next = blob.checked_add(1).ok_or(Error::OutOfRange(blob))?;
    Ok((read(blob)?, read(next)?))
}

fn parse_mime_list(b: &[u8], mut at: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    loop {
        let (s, next) = cstr(b, at)?;
        if s.is_empty() {
            break; // empty string terminates the list
        }
        out.push(s);
        at = next;
        if out.len() > 10_000 {
            return Err(Error::Malformed("mime list unterminated"));
        }
    }
    Ok(out)
}

/// Read a null-terminated UTF-8 string at `at`; return it and the offset just
/// past the terminator. Invalid UTF-8 is lossily converted (ZIM paths are UTF-8
/// by spec, but we never want a bad byte to panic a request).
fn cstr(b: &[u8], at: usize) -> Result<(String, usize)> {
    let slice = b.get(at..).ok_or(Error::Malformed("string past EOF"))?;
    let end = slice
        .iter()
        .position(|&c| c == 0)
        .ok_or(Error::Malformed("unterminated string"))?;
    Ok((
        String::from_utf8_lossy(&slice[..end]).into_owned(),
        at + end + 1,
    ))
}

/// The most a single cluster may decompress to. Real ZIM clusters are a few
/// MB (libzim's default target is 2 MB); a crafted one could otherwise expand
/// to gigabytes from a few KB (a "decompression bomb") and exhaust memory.
const MAX_CLUSTER_BYTES: u64 = 512 * 1024 * 1024;

/// Read a decoder to the end, refusing to go past `MAX_CLUSTER_BYTES`.
fn bounded_decode(r: impl std::io::Read) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    r.take(MAX_CLUSTER_BYTES + 1).read_to_end(&mut out)?;
    if out.len() as u64 > MAX_CLUSTER_BYTES {
        return Err(Error::Malformed("cluster decompresses past the size limit"));
    }
    Ok(out)
}

/// `a + b` for file-derived offsets: an error, never a wrap or a panic.
fn off(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b).ok_or(Error::Malformed("offset overflow"))
}

/// `data[o0..o1]`, checked: a crafted blob table may have `o0 > o1` or point
/// past the data — an error, never a panic.
fn slice(data: &[u8], o0: usize, o1: usize) -> Result<&[u8]> {
    data.get(o0..o1)
        .ok_or(Error::Malformed("blob bounds outside the cluster"))
}

/// `at..at+n` lies inside `b`. `checked_add`: offsets come from the file, and
/// a crafted one near usize::MAX must not wrap past the check (fuzz-found).
fn fits(b: &[u8], at: usize, n: usize) -> bool {
    at.checked_add(n).is_some_and(|end| end <= b.len())
}

fn u16le_checked(b: &[u8], at: usize) -> Result<u16> {
    if !fits(b, at, 2) {
        return Err(Error::Malformed("u16 past EOF"));
    }
    Ok(u16le(b, at))
}
fn u32le_checked(b: &[u8], at: usize) -> Result<u32> {
    if !fits(b, at, 4) {
        return Err(Error::Malformed("u32 past EOF"));
    }
    Ok(u32le(b, at))
}

/// Tiny bounded cluster cache: decompressing a 1 MB cluster per blob would be
/// ruinous, so keep the last few around. Eviction is crude (oldest first);
/// serving is overwhelmingly reads of a working set that fits.
struct ClusterCache {
    cap: usize,
    /// Total decompressed bytes held. Bounded by `MAX_CACHE_BYTES` as well as
    /// by count: 64 slots of attacker-sized clusters (each up to
    /// `MAX_CLUSTER_BYTES`) would otherwise be 32 GB from one hostile ZIM.
    bytes: usize,
    map: std::collections::HashMap<u32, std::sync::Arc<Vec<u8>>>,
    order: std::collections::VecDeque<u32>,
}

/// The most decompressed data one archive's cluster cache may hold.
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;

impl ClusterCache {
    fn new(cap: usize) -> Self {
        ClusterCache {
            cap,
            bytes: 0,
            map: std::collections::HashMap::new(),
            order: Default::default(),
        }
    }
    fn get(&mut self, k: u32) -> Option<std::sync::Arc<Vec<u8>>> {
        self.map.get(&k).cloned()
    }
    fn put(&mut self, k: u32, v: std::sync::Arc<Vec<u8>>) {
        if self.map.contains_key(&k) {
            return;
        }
        // A cluster bigger than the whole budget is served but never cached.
        if v.len() > MAX_CACHE_BYTES {
            return;
        }
        // Evict oldest until both the count and the byte budget fit.
        while self.order.len() >= self.cap || self.bytes + v.len() > MAX_CACHE_BYTES {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(gone) = self.map.remove(&old) {
                self.bytes -= gone.len();
            }
        }
        self.bytes += v.len();
        self.order.push_back(k);
        self.map.insert(k, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stretch must hold the first entry not below the key, whatever the key,
    /// also with equal keys (titles repeat).
    #[test]
    fn signposts_never_miss() {
        let n = 3 * STEP + 17;
        let name = |i: u32| format!("{:06}", i / 3 * 2).into_bytes();
        let all: Vec<(u8, Vec<u8>)> = (0..n).map(|i| (b'C', name(i))).collect();
        let posts = Signposts(
            (0..n)
                .step_by(STEP as usize)
                .map(|i| (b'C', name(i).into_boxed_slice()))
                .collect(),
        );
        for v in 0..(n / 3 * 2 + 5) {
            for ns in *b"ACX" {
                let key = format!("{v:06}").into_bytes();
                let first = all.partition_point(|(s, k)| (*s, k) < (ns, &key)) as u32;
                let (lo, hi) = posts.narrow((ns, &key), n);
                assert!(
                    lo <= first && first <= hi,
                    "{v} {ns}: {first} not in {lo}..={hi}"
                );
                assert!(hi - lo <= STEP);
            }
        }
    }
}
