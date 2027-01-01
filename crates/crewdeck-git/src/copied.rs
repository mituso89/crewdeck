use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crewdeck_types::TaskId;
use sha2::{Digest, Sha256};

use crate::process::{self, Place, argv};
use crate::second_target::PREPARED_PREFIX;
use crate::task_branch::{LOCAL_PREFIX, branch_ref};
use crate::{
    Error, Git, REMOTE_HEADS_PREFIX, Result, TaskWorktree, is_secret_file_name, stdout_line,
};

const COPIED_PREFIX: &str = "refs/crewdeck/copied/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkMark {
    pub task_id: TaskId,
    pub mark: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedCommits {
    None { base: String, head: String },
    Bundle { base: String, head: String },
    Secret { file: String },
}

fn task_of(reference: &str) -> Option<TaskId> {
    reference
        .strip_prefix(&branch_ref(LOCAL_PREFIX))
        .or_else(|| reference.strip_prefix(PREPARED_PREFIX))?
        .split('/')
        .next()?
        .parse()
        .ok()
}

fn without_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let Some((user, host)) = authority.rsplit_once('@') else {
        return url.to_owned();
    };
    let user = match scheme {
        "ssh" | "git+ssh" => user.split(':').next().unwrap_or_default(),
        _ => "",
    };
    let at = if user.is_empty() { "" } else { "@" };
    format!("{scheme}://{user}{at}{host}{path}")
}

impl Git {
    pub async fn origin_to_clone(&self) -> Result<Option<String>> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", "remote.origin.url"])
            .await?;
        if !output.status.success() {
            return Ok(None);
        }
        let url = stdout_line(output)?;
        Ok((!url.is_empty()).then(|| without_password(&url)))
    }

    pub async fn work_marks(&self) -> Result<Vec<WorkMark>> {
        let listed = self
            .run(
                &self.repo,
                argv![
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    branch_ref(LOCAL_PREFIX),
                    PREPARED_PREFIX,
                ],
            )
            .await?;
        let mut works: BTreeMap<TaskId, Sha256> = BTreeMap::new();
        for line in String::from_utf8_lossy(&listed.stdout).lines() {
            if let Some(task_id) = line.split(' ').next().and_then(task_of) {
                let work = works.entry(task_id).or_default();
                work.update(line.as_bytes());
                work.update(b"\n");
            }
        }
        Ok(works
            .into_iter()
            .map(|(task_id, work)| WorkMark {
                task_id,
                mark: work
                    .finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            })
            .collect())
    }

    pub async fn bundle_work(&self, task_id: TaskId, file: &Path) -> Result<CopiedCommits> {
        let worktree = self.open_worktree(task_id).await?;
        let branch = branch_ref(&worktree.local_branch());
        let head = self.rev_parse(&self.repo, &branch).await?;
        let base = worktree.base;
        let mut known = argv![
            "--not",
            format!("--glob={REMOTE_HEADS_PREFIX}*"),
            "--glob=refs/remotes/origin/*",
        ];
        if self.origin_to_clone().await?.is_none()
            && let Some(start) = self.commit_of(&self.base_ref(&base).await?).await?
        {
            known.push(start.into());
        }
        let refs = [
            format!(
                "--glob={}",
                branch_ref(&format!("{LOCAL_PREFIX}{task_id}/*"))
            ),
            format!("--glob={PREPARED_PREFIX}{task_id}/*"),
        ];
        let mut touched = argv![
            "log",
            "--no-show-signature",
            "--root",
            "-c",
            "--name-only",
            "--diff-filter=d",
            "--format=",
            "-z",
        ];
        touched.extend(refs.iter().map(Into::into));
        touched.extend(known.iter().cloned());
        let touched = self.run(&self.repo, touched).await?;
        let secret = touched
            .stdout
            .split(|byte| *byte == 0)
            .map(|name| crate::git_path(name.trim_ascii()))
            .find(|path| is_secret_file_name(path));
        if let Some(path) = secret {
            return Ok(CopiedCommits::Secret {
                file: path.to_string_lossy().into_owned(),
            });
        }
        let mut count = argv!["rev-list", "--max-count=1"];
        count.extend(refs.iter().map(Into::into));
        count.extend(known.iter().cloned());
        if self.run(&self.repo, count).await?.stdout.is_empty() {
            return Ok(CopiedCommits::None { base, head });
        }
        let mut bundle = argv!["bundle", "create", "--quiet", file.to_path_buf()];
        bundle.extend(refs.iter().map(Into::into));
        bundle.extend(known);
        self.run(&self.repo, bundle).await?;
        Ok(CopiedCommits::Bundle { base, head })
    }

    pub async fn restore_work(
        &self,
        task_id: TaskId,
        base: &str,
        head: &str,
        bundle: Option<&Path>,
    ) -> Result<TaskWorktree> {
        if let Ok(worktree) = self.open_worktree(task_id).await {
            return Ok(worktree);
        }
        if !self.copied_work_fits(head, bundle).await? {
            return Err(Error::CopiedWorkDoesNotFit);
        }
        if let Some(bundle) = bundle {
            self.take_bundle(task_id, bundle).await?;
        }
        let _writing = self.lock_writes().await?;
        self.validate_base_name(base).await?;
        self.take_base_from_origin(base).await?;
        self.validate_base(base).await?;
        let start = self
            .rev_parse(&self.repo, &self.base_ref(base).await?)
            .await?;
        self.refuse_filters_of(&[&start, head]).await?;
        let worktree = self
            .create_worktree_at(task_id, base, start, Some(head.to_owned()))
            .await?;
        self.forget_copied(task_id).await?;
        Ok(worktree)
    }

    pub async fn copied_work_fits(&self, head: &str, bundle: Option<&Path>) -> Result<bool> {
        let Some(bundle) = bundle else {
            return self.has_commit(head).await;
        };
        let verified = self
            .execute(
                &self.repo,
                argv!["bundle", "verify", "--quiet", bundle.to_path_buf()],
            )
            .await?;
        Ok(verified.status.success())
    }

    pub async fn fetch_for_copied_work(&self) {
        let _ = self.fetch_remote_heads().await;
    }

    async fn take_bundle(&self, task_id: TaskId, bundle: &Path) -> Result<()> {
        self.run(
            &self.repo,
            argv![
                "-c",
                "protocol.file.allow=always",
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--recurse-submodules=no",
                "--refmap=",
                bundle.to_path_buf(),
                format!(
                    "+{}:{COPIED_PREFIX}{task_id}/*",
                    branch_ref(&format!("{LOCAL_PREFIX}{task_id}/*"))
                ),
                format!("+{PREPARED_PREFIX}{task_id}/*:{PREPARED_PREFIX}{task_id}/*"),
            ],
        )
        .await?;
        Ok(())
    }

    async fn has_commit(&self, commit: &str) -> Result<bool> {
        let output = self
            .execute(
                &self.repo,
                argv!["cat-file", "-e", format!("{commit}^{{commit}}")],
            )
            .await?;
        Ok(output.status.success())
    }

    async fn take_base_from_origin(&self, base: &str) -> Result<()> {
        if self.commit_of(&self.base_ref(base).await?).await?.is_some() {
            return Ok(());
        }
        let there = format!("refs/remotes/origin/{base}");
        if let Some(commit) = self.commit_of(&there).await? {
            self.run(
                &self.repo,
                argv!["update-ref", branch_ref(base), commit, ""],
            )
            .await?;
        }
        Ok(())
    }

    async fn forget_copied(&self, task_id: TaskId) -> Result<()> {
        let listed = self
            .run(
                &self.repo,
                argv![
                    "for-each-ref",
                    "--format=%(refname)",
                    format!("{COPIED_PREFIX}{task_id}/"),
                ],
            )
            .await?;
        for reference in String::from_utf8_lossy(&listed.stdout).lines() {
            self.run(&self.repo, argv!["update-ref", "-d", reference.to_owned()])
                .await?;
        }
        Ok(())
    }
}

pub async fn clone_repository(origin: &str, folder: &Path) -> Result<PathBuf> {
    let in_use = std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_some());
    if in_use {
        return Err(Error::CloneFolderInUse(folder.to_path_buf()));
    }
    let parent = folder
        .parent()
        .filter(|parent| parent.is_dir())
        .ok_or_else(|| Error::ProjectFolderMissing(folder.to_path_buf()))?;
    let place = Place::trusted(parent).ended_as_a_group();
    process::run_network(
        &place,
        argv![
            "clone",
            "--quiet",
            "--",
            origin.to_owned(),
            folder.to_path_buf(),
        ],
        Some(process::MISSING_FILES_TIMEOUT),
    )
    .await?;
    crate::repo_root(folder).await
}

#[cfg(test)]
mod tests {
    use super::without_password;

    #[test]
    fn an_address_to_clone_has_no_password() {
        for (url, expected) in [
            (
                "https://me:secret@host.test/a/b.git",
                "https://host.test/a/b.git",
            ),
            ("https://token@host.test/a", "https://host.test/a"),
            (
                "ssh://git:pw@host.test:2222/a",
                "ssh://git@host.test:2222/a",
            ),
            ("git@host.test:a/b.git", "git@host.test:a/b.git"),
            ("https://host.test/a@b", "https://host.test/a@b"),
            ("/srv/git/a.git", "/srv/git/a.git"),
        ] {
            assert_eq!(without_password(url), expected);
        }
    }
}
