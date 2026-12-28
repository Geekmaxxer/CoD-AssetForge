use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{AfError, AfResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub completed: usize,
    pub total: usize,
    pub label: String,
    pub failed: bool,
}

/// Configure Rayon's global thread pool.
/// If the global pool has already been initialized in the current process, returns `Ok(())`.
pub fn configure_thread_pool(num_threads: Option<usize>) -> AfResult<()> {
    let mut builder = rayon::ThreadPoolBuilder::new();
    if let Some(n) = num_threads {
        if n == 0 {
            return Err(AfError::invalid_input(
                "thread pool count must be greater than 0",
            ));
        }
        builder = builder.num_threads(n);
    }
    match builder.build_global() {
        Ok(()) => Ok(()),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("already been initialized") {
                Ok(())
            } else {
                Err(AfError::invalid_input(format!(
                    "failed to configure Rayon global thread pool: {msg}"
                )))
            }
        }
    }
}

/// Build an isolated Rayon thread pool with an explicit thread count (useful for benchmarks).
pub fn build_thread_pool(num_threads: usize) -> AfResult<rayon::ThreadPool> {
    if num_threads == 0 {
        return Err(AfError::invalid_input(
            "thread pool count must be greater than 0",
        ));
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(num_threads)
        .build()
        .map_err(|e| AfError::invalid_input(format!("failed to build Rayon thread pool: {e}")))
}

/// Execute `work_fn` across `items` in parallel via Rayon while preserving input order
/// and reporting completion progress through `progress_fn`.
pub fn par_map_with_progress<T, R, L, F, P>(
    items: &[T],
    label_fn: L,
    work_fn: F,
    progress_fn: P,
) -> Vec<AfResult<R>>
where
    T: Sync,
    R: Send,
    L: Fn(&T) -> String + Sync,
    F: Fn(&T) -> AfResult<R> + Sync,
    P: Fn(ProgressEvent) + Sync,
{
    let total = items.len();
    let completed = AtomicUsize::new(0);

    items
        .par_iter()
        .map(|item| {
            let label = label_fn(item);
            let res = work_fn(item);
            let done = completed.fetch_add(1, Ordering::AcqRel) + 1;
            progress_fn(ProgressEvent {
                completed: done,
                total,
                label,
                failed: res.is_err(),
            });
            res
        })
        .collect()
}
