use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::{Error, Result};

const END_WAIT: Duration = Duration::from_secs(5);

static FETCHES: Mutex<Fetches> = Mutex::new(Fetches {
    running: Vec::new(),
    closing: Vec::new(),
});

struct Fetches {
    running: Vec<Arc<Fetch>>,
    closing: Vec<PathBuf>,
}

struct Fetch {
    worktrees: PathBuf,
    stop: CancellationToken,
    ended: CancellationToken,
}

pub(crate) struct RunningFetch(Arc<Fetch>);

fn fetches() -> MutexGuard<'static, Fetches> {
    FETCHES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RunningFetch {
    pub(crate) fn start(worktrees: &Path) -> Result<Self> {
        let mut fetches = fetches();
        if fetches.closing.iter().any(|closing| closing == worktrees) {
            return Err(Error::MissingFilesStopped);
        }
        let fetch = Arc::new(Fetch {
            worktrees: worktrees.to_path_buf(),
            stop: CancellationToken::new(),
            ended: CancellationToken::new(),
        });
        fetches.running.push(Arc::clone(&fetch));
        Ok(Self(fetch))
    }

    pub(crate) async fn stopped(&self) {
        self.0.stop.cancelled().await;
    }
}

impl Drop for RunningFetch {
    fn drop(&mut self) {
        fetches()
            .running
            .retain(|fetch| !Arc::ptr_eq(fetch, &self.0));
        self.0.ended.cancel();
    }
}

fn close(worktrees: &Path) -> Vec<Arc<Fetch>> {
    let mut fetches = fetches();
    if !fetches.closing.iter().any(|closing| closing == worktrees) {
        fetches.closing.push(worktrees.to_path_buf());
    }
    let mut stopped = fetches.running.clone();
    drop(fetches);
    stopped.retain(|fetch| fetch.worktrees == worktrees);
    for fetch in &stopped {
        fetch.stop.cancel();
    }
    stopped
}

pub fn allow_fetching_missing_files(worktrees: &Path) {
    fetches().closing.retain(|closing| closing != worktrees);
}

pub fn stop_fetching_missing_files(worktrees: &Path) {
    close(worktrees);
}

pub async fn end_fetching_missing_files(worktrees: &Path) {
    let stopped = close(worktrees);
    let ended = async {
        for fetch in &stopped {
            fetch.ended.cancelled().await;
        }
    };
    let _ = tokio::time::timeout(END_WAIT, ended).await;
}
