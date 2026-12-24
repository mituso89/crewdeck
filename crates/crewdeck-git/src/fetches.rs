use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

const END_WAIT: Duration = Duration::from_secs(5);

static RUNNING: Mutex<Vec<Arc<Fetch>>> = Mutex::new(Vec::new());

struct Fetch {
    worktrees: PathBuf,
    stop: CancellationToken,
    ended: CancellationToken,
}

pub(crate) struct RunningFetch(Arc<Fetch>);

impl RunningFetch {
    pub(crate) fn of(worktrees: &Path) -> Self {
        let fetch = Arc::new(Fetch {
            worktrees: worktrees.to_path_buf(),
            stop: CancellationToken::new(),
            ended: CancellationToken::new(),
        });
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&fetch));
        Self(fetch)
    }

    pub(crate) async fn stopped(&self) {
        self.0.stop.cancelled().await;
    }
}

impl Drop for RunningFetch {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|fetch| !Arc::ptr_eq(fetch, &self.0));
        self.0.ended.cancel();
    }
}

fn stop(worktrees: &Path) -> Vec<Arc<Fetch>> {
    let mut fetches = RUNNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    fetches.retain(|fetch| fetch.worktrees == worktrees);
    for fetch in &fetches {
        fetch.stop.cancel();
    }
    fetches
}

pub fn stop_fetching_missing_files(worktrees: &Path) {
    stop(worktrees);
}

pub async fn end_fetching_missing_files(worktrees: &Path) {
    let fetches = stop(worktrees);
    let ended = async {
        for fetch in &fetches {
            fetch.ended.cancelled().await;
        }
    };
    let _ = tokio::time::timeout(END_WAIT, ended).await;
}
