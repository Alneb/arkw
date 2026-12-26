//! Many small reads at once.
//!
//! On a hard disk a read costs ~10 ms, nearly all of it moving the arm. Given
//! several at a time, the disk takes them in the shortest order; one after
//! another it cannot.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Reads at the same time, per book. Disks can reorder about 32 requests, and
/// several books are searched at once.
pub const AT_ONCE: usize = 8;

/// `f(0)..f(n - 1)`, in that order, worked out on up to [`AT_ONCE`] threads.
pub fn each<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if n <= 1 {
        return (0..n).map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                return done;
            }
            done.push((i, f(i)));
        }
    };
    let mut all: Vec<(usize, T)> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..AT_ONCE.min(n)).map(|_| s.spawn(work)).collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    });
    all.sort_unstable_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_the_order() {
        for n in [0, 1, 2, 100] {
            assert_eq!(
                super::each(n, |i| i * 2),
                (0..n).map(|i| i * 2).collect::<Vec<_>>()
            );
        }
    }
}
