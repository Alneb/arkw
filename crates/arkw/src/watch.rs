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

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::library::{self, LibraryHandle};

/// Quiet period after the last filesystem event before rescanning.
const DEBOUNCE: Duration = Duration::from_secs(2);

/// Spawn the watcher task. Returns immediately; the task runs for the life of
/// the process. The `notify` watcher is moved into the task to keep it alive.
pub fn spawn(dir: PathBuf, lib: LibraryHandle, rescan_every: Duration) {
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        match res {
            // Any event is just a "something changed" nudge; scan decides what.
            Ok(_) => {
                let _ = tx.send(());
            }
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
        loop {
            tokio::select! {
                Some(()) = rx.recv() => {
                    // Debounce: keep absorbing events until DEBOUNCE passes quietly.
                    while let Ok(Some(())) = tokio::time::timeout(DEBOUNCE, rx.recv()).await {}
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
