//! arkw — serve a directory of ZIM archives over HTTP, hot-reloading the set
//! as files come and go. Configuration is flags/env only (no deployment assumptions):
//!
//! ```text
//! arkw --zim-dir /data --listen 0.0.0.0:8080
//! ARKW_ZIM_DIR=/data ARKW_LISTEN=0.0.0.0:8080 arkw
//! ```
//!
//! Logging is `tracing`, filtered by `RUST_LOG` (default `info`).

/// mimalloc everywhere: release binaries are static musl builds, and musl's
/// own allocator serialises a multi-threaded server; mimalloc is also faster
/// than glibc's for this workload. Compiled in from source (no system lib).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod catalog;
mod fts;
mod indexes;
mod library;
mod opensearch;
mod rank;
mod routes;
mod search;
mod select;
mod theme;
mod titles;
mod views;
mod watch;
mod xml;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// Directory holding the `.zim` files (scanned non-recursively, watched live).
    #[arg(long, env = "ARKW_ZIM_DIR")]
    zim_dir: PathBuf,
    /// Keep copies of the search indexes in this folder. For a library on hard
    /// disks: with it on an SSD, searches read nothing slow. Needs about a sixth
    /// of the library's size, and always leaves 20 GB free.
    #[arg(long, env = "ARKW_INDEX_DIR")]
    index_dir: Option<PathBuf>,
    /// Address to listen on.
    #[arg(long, env = "ARKW_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Safety-net full rescan interval in seconds, for filesystems where
    /// inotify misses events.
    #[arg(long, env = "ARKW_RESCAN_SECS", default_value_t = 60)]
    rescan_secs: u64,
    /// Most archive reads to run at once. Each reads a whole entry into memory,
    /// so this caps peak memory under load; raise it if you have the RAM.
    #[arg(long, env = "ARKW_MAX_CONCURRENT_READS", default_value_t = 128)]
    max_concurrent_reads: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    routes::set_read_limit(args.max_concurrent_reads);

    // Initial scan before binding, so the first request already sees the books.
    let lib: library::LibraryHandle = Arc::new(ArcSwap::from_pointee(library::Library::default()));
    watch::rescan(&args.zim_dir, args.index_dir.as_deref(), &lib, "startup").await;
    tracing::info!(books = lib.load().len(), dir = %args.zim_dir.display(), "library ready");
    watch::spawn(
        args.zim_dir.clone(),
        lib.clone(),
        Duration::from_secs(args.rescan_secs.max(1)),
        args.index_dir.map(indexes::Copier::new),
    );

    let app = routes::router(routes::AppState { lib });
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    tracing::info!(addr = %args.listen, "listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Resolve on SIGINT or SIGTERM (podman stop sends SIGTERM).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}
