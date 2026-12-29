use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError};

use crewdeck_types::ProjectId;
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::filters::WorkIn;
use crate::process::argv;
use crate::{Error, Git, RepoLocks, Result, remove_folder};

static CHECK_FOLDERS: RepoLocks = LazyLock::new(Default::default);

#[derive(Debug)]
pub struct CheckFolder {
    path: PathBuf,
    _use: OwnedMutexGuard<()>,
}

impl CheckFolder {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn folder_use(path: &Path) -> Arc<Mutex<()>> {
    Arc::clone(
        CHECK_FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(path.to_path_buf())
            .or_default(),
    )
}

impl Git {
    fn check_folder_path(&self, project_id: ProjectId) -> PathBuf {
        self.worktrees().join("checks").join(project_id.to_string())
    }

    pub async fn open_check_folder(
        &self,
        project_id: ProjectId,
        head: &str,
    ) -> Result<CheckFolder> {
        let path = self.check_folder_path(project_id);
        let in_use = folder_use(&path).lock_owned().await;
        let _writing = self.lock_writes().await?;
        self.run(
            &self.repo,
            argv!["rev-parse", "--verify", format!("{head}^{{commit}}")],
        )
        .await?;
        self.fetch_missing_files_of(&[head]).await?;
        self.put_in_check_folder(&path, head)
            .await
            .work_in(|| "nothing was checked".to_owned())?;
        Ok(CheckFolder { path, _use: in_use })
    }

    async fn put_in_check_folder(&self, path: &Path, head: &str) -> Result<()> {
        if std::fs::symlink_metadata(path).is_ok() {
            match self.renew_check_folder(path, head).await {
                Err(error) if !matches!(error, Error::FilterNotRun { .. }) => {
                    self.drop_check_folder(path).await?;
                }
                renewed => return renewed,
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        self.run(
            &self.repo,
            argv![
                "worktree",
                "add",
                "--force",
                "--force",
                "--no-checkout",
                "--detach",
                path,
                head.to_owned(),
            ],
        )
        .await?;
        self.check_out_exactly(path, head).await
    }

    async fn renew_check_folder(&self, path: &Path, head: &str) -> Result<()> {
        self.check_out_exactly(path, head).await?;
        self.run(path, argv!["clean", "-ffd", "-q"]).await?;
        Ok(())
    }

    async fn check_out_exactly(&self, path: &Path, head: &str) -> Result<()> {
        self.run(
            path,
            argv!["checkout", "-f", "-q", "--detach", head.to_owned()],
        )
        .await?;
        Ok(())
    }

    pub async fn remove_check_folder(&self, project_id: ProjectId) -> Result<bool> {
        let path = self.check_folder_path(project_id);
        let _use = folder_use(&path)
            .try_lock_owned()
            .map_err(|_in_use| Error::CheckFolderInUse)?;
        if std::fs::symlink_metadata(&path).is_err() {
            return Ok(false);
        }
        match self.lock_writes().await {
            Ok(_writing) => self.drop_check_folder(&path).await?,
            Err(_repository_gone) => remove_folder(&path).await?,
        }
        Ok(true)
    }

    async fn drop_check_folder(&self, path: &Path) -> Result<()> {
        if self.remove_task_folder(path).await.is_ok() {
            return Ok(());
        }
        if std::fs::symlink_metadata(path).is_ok() {
            remove_folder(path).await?;
        }
        self.execute(
            &self.repo,
            argv!["worktree", "remove", "--force", "--force", path],
        )
        .await?;
        Ok(())
    }
}
