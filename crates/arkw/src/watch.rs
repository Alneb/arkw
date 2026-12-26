//! Hot-reload: keep the [`LibraryHandle`] in sync with the ZIM directory.
//!
//! This replaces kiwix's need for an external restart (e.g. a systemd path
//! unit that restarts kiwix-serve on a new file). Two triggers feed one rescan loop:
//!
//! 1. **inotify** (via `notify`) on the directory — reacts within seconds.
//! 2. **A periodic rescan** (`--rescan-secs`) — a safety net for filesystems
//!    where inotify is blind (network mounts, some bind mounts in containers)
//!    and for an archive that was skipped as incomplete and finished writing
//!    without a further event we noticed.
//!
//! Events are debounced: a multi-GB download emits a storm of modify events,
//! and each rescan only needs to happen once the storm settles. A rescan is
//! cheap anyway — unchanged files are reused, not reopened (see `library::scan`).
//! A storm can also last for hours (a 100 GB download), so waiting is capped.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::event::{AccessKind, AccessMode, EventKind};
use notify::{RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::library::{self, LibraryHandle};

/// Quiet period after the last filesystem event before rescanning.
const DEBOUNCE: Duration = Duration::from_secs(2);
/// Rescan at least this often while events keep coming: without it a long
/// download into the directory would hold up every other change until its end
/// (the periodic rescan runs in the same loop, so it would wait too).
const DEBOUNCE_MAX: Duration = Duration::from_secs(30);

/// Did this event change anything? Opening and reading do not, and must not
/// count: a rescan opens the directory, so it would trigger the next rescan,
/// forever. Finishing a write does count.
fn is_change(kind: &EventKind) -> bool {
    match kind {
        EventKind::Access(a) => *a == AccessKind::Close(AccessMode::Write),
        _ => true,
    }
}

/// Absorb events until none has come for `quiet`, or for at most `max`.
async fn settle(rx: &mut mpsc::UnboundedReceiver<()>, quiet: Duration, max: Duration) {
    let _ = tokio::time::timeout(max, async {
        while let Ok(Some(())) = tokio::time::timeout(quiet, rx.recv()).await {}
    })
    .await;
}

/// In the background, read what would make the first searches of a book slow: its
/// indexes are opened, and its archive's signposts read. Nothing happens for books
/// where that is done, or while the last call is still at it.
///
/// A plain thread: tokio would wait for a blocking task when shutting down.
fn warm_up(lib: Arc<library::Library>, busy: Arc<Mutex<()>>) {
    std::thread::spawn(move || {
        let Ok(_busy) = busy.try_lock() else { return };
        for b in lib.books() {
            b.fts();
            b.title_index();
        }
        for b in lib.books() {
            b.archive.read_signposts();
        }
    });
}

/// Spawn the watcher task. Returns immediately; the task runs for the life of
/// the process. The `notify` watcher is moved into the task to keep it alive.
pub fn spawn(dir: PathBuf, lib: LibraryHandle, rescan_every: Duration) {
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        match res {
            // Any change is just a nudge; scan decides what it was.
            Ok(ev) if is_change(&ev.kind) => {
                let _ = tx.send(());
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("watch error: {e}"),
        }
    });
    let watcher = match watcher {
        Ok(mut w) => match w.watch(&dir, RecursiveMode::NonRecursive) {
            Ok(()) => {
                tracing::info!(dir = %dir.display(), "watching for library changes");
                Some(w)
            }
            Err(e) => {
                tracing::warn!(dir = %dir.display(), "inotify unavailable ({e}); relying on periodic rescan");
                None
            }
        },
        Err(e) => {
            tracing::warn!("cannot create watcher ({e}); relying on periodic rescan");
            None
        }
    };

    tokio::spawn(async move {
        let _keep_alive = watcher;
        let mut tick = tokio::time::interval(rescan_every);
        tick.tick().await; // the first tick fires immediately; startup already scanned
        let warming = Arc::new(Mutex::new(()));
        loop {
            warm_up(lib.load_full(), warming.clone());
            tokio::select! {
                Some(()) = rx.recv() => {
                    settle(&mut rx, DEBOUNCE, DEBOUNCE_MAX).await;
                    rescan(&dir, &lib, "filesystem change").await;
                }
                _ = tick.tick() => rescan(&dir, &lib, "periodic").await,
            }
        }
    });
}

/// Build a new snapshot off the async runtime (opening archives touches disk)
/// and swap it in. Logs only when the book set actually changed.
pub async fn rescan(dir: &Path, lib: &LibraryHandle, why: &'static str) {
    let dir = dir.to_path_buf();
    let prev = lib.load_full();
    let res = tokio::task::spawn_blocking(move || library::scan(&dir, &prev)).await;
    match res {
        Ok(next) => {
            let before: Vec<String> = lib.load().books().map(|b| b.name.clone()).collect();
            let after: Vec<String> = next.books().map(|b| b.name.clone()).collect();
            if before != after {
                tracing::info!(why, books = after.len(), "library reloaded");
            }
            lib.store(Arc::new(next));
        }
        Err(e) => tracing::error!("rescan task panicked: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, ModifyKind};

    #[test]
    fn reading_is_not_a_change() {
        use AccessKind::{Close, Open, Read};
        for a in [Open(AccessMode::Any), Read, Close(AccessMode::Read)] {
            assert!(!is_change(&EventKind::Access(a)), "{a:?}");
        }
        assert!(is_change(&EventKind::Access(Close(AccessMode::Write))));
        assert!(is_change(&EventKind::Create(CreateKind::File)));
        assert!(is_change(&EventKind::Modify(ModifyKind::Any)));
    }

    /// Events that never pause still let a rescan through.
    #[tokio::test]
    async fn settling_is_capped() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let busy = tokio::spawn(async move {
            while tx.send(()).is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let ms = Duration::from_millis;
        let done = tokio::time::timeout(ms(5000), settle(&mut rx, ms(1000), ms(100))).await;
        assert!(done.is_ok(), "waited for a pause that never came");
        busy.abort();
    }
}
