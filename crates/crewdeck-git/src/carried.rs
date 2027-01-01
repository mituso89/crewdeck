use std::path::Path;

use crewdeck_types::TaskId;

use crate::process::argv;
use crate::{Error, Git, Result, stdout_line, without_credentials};

const CARRIED_PREFIX: &str = "refs/crewdeck/carried/";

fn carried_ref(task_id: TaskId) -> String {
    format!("{CARRIED_PREFIX}{task_id}")
}

fn require_commit_id(text: &str) -> Result<()> {
    if matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(Error::MovedTaskUnreadable {
        reason: "it does not name a commit".to_owned(),
    })
}

impl Git {
    pub async fn origin_shown(&self) -> Result<String> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", "remote.origin.url"])
            .await?;
        if !output.status.success() {
            return Err(Error::NoOriginRemote);
        }
        Ok(without_credentials(&stdout_line(output)?))
    }

    pub async fn knows_commit(&self, commit: &str) -> Result<bool> {
        require_commit_id(commit)?;
        let output = self
            .execute(
                &self.repo,
                argv!["cat-file", "-e", format!("{commit}^{{commit}}")],
            )
            .await?;
        Ok(output.status.success())
    }

    pub async fn refresh_from_origin(&self) -> Result<()> {
        self.fetch_remote_heads().await?;
        Ok(())
    }

    pub async fn base_fits_moved_work(&self, base: &str, fork: &str) -> Result<()> {
        self.validate_base_name(base).await?;
        if self.commit_of(&self.base_ref(base).await?).await?.is_none() {
            return Err(Error::MovedTaskBaseMissing {
                base: base.to_owned(),
            });
        }
        if !self.base_contains(base, fork).await? {
            return Err(Error::BaseBehindMovedTask {
                base: base.to_owned(),
            });
        }
        Ok(())
    }

    pub async fn pack_move(
        &self,
        task_id: TaskId,
        commit: &str,
        fork: &str,
        file: &Path,
    ) -> Result<()> {
        require_commit_id(commit)?;
        require_commit_id(fork)?;
        let reference = carried_ref(task_id);
        self.run(
            &self.repo,
            argv!["update-ref", reference.clone(), commit.to_owned()],
        )
        .await?;
        let packed = self
            .run(
                &self.repo,
                argv![
                    "bundle",
                    "create",
                    "--quiet",
                    file.to_path_buf(),
                    reference,
                    format!("^{fork}"),
                ],
            )
            .await;
        self.forget_carried(task_id).await?;
        packed.map(drop)
    }

    pub async fn unpack_move(&self, task_id: TaskId, commit: &str, file: &Path) -> Result<()> {
        require_commit_id(commit)?;
        let reference = carried_ref(task_id);
        let fetched = self
            .execute(
                &self.repo,
                argv![
                    "-c",
                    "protocol.file.allow=always",
                    "-c",
                    "fetch.fsckObjects=true",
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--recurse-submodules=no",
                    "--refmap=",
                    file.to_path_buf(),
                    format!("+{reference}:{reference}"),
                ],
            )
            .await?;
        if !fetched.status.success() {
            return Err(Error::MovedTaskUnreadable {
                reason: "its package is damaged or does not fit this repository".to_owned(),
            });
        }
        if self.commit_of(&reference).await?.as_deref() != Some(commit) {
            self.forget_carried(task_id).await?;
            return Err(Error::MovedTaskUnreadable {
                reason: "another commit arrived than the one that was sent".to_owned(),
            });
        }
        Ok(())
    }

    pub async fn forget_carried(&self, task_id: TaskId) -> Result<()> {
        self.run(&self.repo, argv!["update-ref", "-d", carried_ref(task_id)])
            .await?;
        Ok(())
    }
}
