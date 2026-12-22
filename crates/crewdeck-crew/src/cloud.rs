use std::sync::Arc;
use std::time::Duration;

use crewdeck_git::{Git, RemoteBranch, RemoteStart, SyncOutcome, TaskWorktree};
use crewdeck_store::Store;
use crewdeck_types::{LocalMergeAction, TaskEventKind};

use crate::{Error, Result};

const FETCH_ATTEMPTS: u32 = 3;
const FETCH_RETRY_DELAY: Duration = Duration::from_millis(500);

pub(crate) struct CloudSync {
    pub(crate) git: Git,
    pub(crate) worktree: TaskWorktree,
}

impl CloudSync {
    pub(crate) async fn fetch(&self) -> Result<Option<String>> {
        let mut delay = FETCH_RETRY_DELAY;
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.git.fetch_task_branch(&self.worktree).await {
                Ok(head) => return Ok(head),
                Err(source)
                    if attempt >= FETCH_ATTEMPTS
                        || matches!(source, crewdeck_git::Error::NetworkTimeout { .. }) =>
                {
                    return Err(Error::CloudFetch {
                        branch: self.worktree.branch.clone(),
                        source,
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, attempt, "task branch fetch failed; retrying");
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2);
                }
            }
        }
    }

    pub(crate) async fn apply(&self, store: &Arc<Store>, head: &str) -> Result<SyncOutcome> {
        let bases = self.requested_rebase_bases(store).await?;
        self.git
            .apply_task_branch(&self.worktree, head, &bases)
            .await
            .map_err(|source| self.error(source))
    }

    pub(crate) async fn sync(&self, store: &Arc<Store>) -> Result<()> {
        let Some(head) = self.fetch().await? else {
            return Ok(());
        };
        match self.apply(store, &head).await? {
            SyncOutcome::Diverged { local } => Err(self.diverged(local)),
            SyncOutcome::Updated { .. } | SyncOutcome::Rebased { .. } | SyncOutcome::Unchanged => {
                Ok(())
            }
        }
    }

    pub(crate) async fn start(
        &self,
        store: &Arc<Store>,
        session_was_started: bool,
    ) -> Result<RemoteStart> {
        if session_was_started {
            self.sync(store).await?;
        } else {
            self.git
                .move_unstarted_worktree(&self.worktree)
                .await
                .map_err(|source| self.error(source))?;
        }
        let start = self
            .git
            .remote_start(&self.worktree)
            .await
            .map_err(|source| self.error(source))?;
        if start.branch == RemoteBranch::Diverged {
            return Err(self.diverged(start.commit));
        }
        if !start.commit_on_remote {
            let is_base_commit = self
                .git
                .base_contains(&self.worktree.base, &start.commit)
                .await
                .map_err(|source| self.error(source))?;
            return Err(if is_base_commit {
                Error::CloudBaseNotPushed {
                    base: self.worktree.base.clone(),
                }
            } else {
                Error::CloudBranchNotPushed {
                    branch: self.worktree.branch.clone(),
                }
            });
        }
        Ok(start)
    }

    async fn requested_rebase_bases(&self, store: &Arc<Store>) -> Result<Vec<String>> {
        let store = Arc::clone(store);
        let task_id = self.worktree.task_id;
        let events = tokio::task::spawn_blocking(move || store.reader()?.events(task_id)).await??;
        let mut bases = Vec::new();
        let mut land_refused = false;
        for event in events {
            match event.kind {
                TaskEventKind::LocalMergeCardPosted {
                    base_head: Some(base_head),
                    ..
                } => bases.push(base_head),
                TaskEventKind::LocalMergeRefused {
                    action: LocalMergeAction::Land,
                    ..
                } => land_refused = true,
                _ => {}
            }
        }
        if land_refused {
            let base_head = self
                .git
                .require_base_head(&self.worktree.base)
                .await
                .map_err(|source| self.error(source))?;
            bases.push(base_head);
        }
        Ok(bases)
    }

    fn error(&self, source: crewdeck_git::Error) -> Error {
        Error::Cloud {
            task_id: self.worktree.task_id,
            source,
        }
    }

    fn diverged(&self, local: String) -> Error {
        Error::CloudBranchDiverged {
            branch: self.worktree.branch.clone(),
            commit: local,
        }
    }
}
