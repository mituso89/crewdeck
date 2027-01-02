use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crewdeck_types::{SavedStart, TaskId};
use sha2::{Digest, Sha256};

use crate::process::{self, Place, argv};
use crate::second_target::{PREPARED_PREFIX, solved_folder};
use crate::task_branch::{LOCAL_PREFIX, SHARED_PREFIX, branch_ref};
use crate::{
    Error, Git, KEPT_PREFIX, REMOTE_HEADS_PREFIX, Result, TaskArtifacts, TaskWorktree,
    is_secret_file_name, stdout_line,
};

const COPIED_PREFIX: &str = "refs/crewdeck/copied/";
const OWN_BRANCHES: &str = "crewdeck/";
const PLACES_OF_A_PART: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkMark {
    pub task_id: TaskId,
    pub mark: String,
    only_here: Option<Vec<u8>>,
}

impl WorkMark {
    #[must_use]
    pub fn names_the_same_commits(&self, mark: &str) -> bool {
        mark.get(..PLACES_OF_A_PART) == self.mark.get(..PLACES_OF_A_PART)
    }

    #[must_use]
    pub fn has_nothing_new_only_here(&self, before: &Self) -> bool {
        let (Some(now), Some(before)) = (&self.only_here, &before.only_here) else {
            return false;
        };
        let commits = |list| <[u8]>::split(list, |byte| *byte == b'\n');
        let before: HashSet<_> = commits(before).collect();
        commits(now).all(|commit| commit.is_empty() || before.contains(commit))
    }
}

#[derive(Debug, Default)]
struct WorkRefs {
    names: Sha256,
    commits: Vec<String>,
}

impl WorkRefs {
    fn add(&mut self, name: &str, commit: &str) {
        self.names.update(format!("{name} {commit}\n"));
        self.commits.push(commit.to_owned());
    }
}

fn part_of_a_mark(digest: Sha256) -> String {
    let mut part: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    part.truncate(PLACES_OF_A_PART);
    part
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedCommits {
    None { base: String, head: String },
    Bundle { base: String, head: String },
    Secret { file: String },
}

#[derive(Debug)]
pub struct RestoredWork {
    pub worktree: Option<TaskWorktree>,
    made: Option<MadeHere>,
}

#[derive(Debug)]
struct MadeHere {
    head: String,
    refs: Vec<ChangedRef>,
}

#[derive(Debug)]
struct ChangedRef {
    name: String,
    was: Option<String>,
    now: String,
}

fn task_of(reference: &str) -> Option<TaskId> {
    reference
        .strip_prefix(&branch_ref(LOCAL_PREFIX))
        .or_else(|| reference.strip_prefix(&branch_ref(SHARED_PREFIX)))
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

    pub async fn work_marks(&self, saved: &BTreeMap<TaskId, SavedStart>) -> Result<Vec<WorkMark>> {
        let mut list = argv![
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            branch_ref(LOCAL_PREFIX),
            branch_ref(SHARED_PREFIX),
            PREPARED_PREFIX,
        ];
        list.extend(
            saved
                .values()
                .map(|saved| Self::kept_ref(saved.from_task_id).into()),
        );
        let listed = self.run(&self.repo, list).await?;
        let listed = String::from_utf8_lossy(&listed.stdout);
        let refs: Vec<_> = listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .collect();
        let mut works: BTreeMap<TaskId, WorkRefs> = BTreeMap::new();
        for &(name, commit) in &refs {
            if let Some(task_id) = task_of(name) {
                let name = if name == branch_ref(&Self::branch_name(task_id)) {
                    branch_ref(&Self::local_branch_name(task_id))
                } else {
                    name.to_owned()
                };
                works.entry(task_id).or_default().add(&name, commit);
            }
        }
        for (task_id, saved) in saved {
            let kept = Self::kept_ref(saved.from_task_id);
            if !works.contains_key(task_id)
                && let Some((name, commit)) = refs.iter().find(|(name, _)| *name == kept)
            {
                works.entry(*task_id).or_default().add(name, commit);
            }
        }
        let mut marks = Vec::new();
        for (task_id, work) in works {
            let only_here = self
                .only_here(task_id, saved.get(&task_id), work.commits)
                .await
                .ok();
            let listed = Sha256::new_with_prefix(only_here.as_deref().unwrap_or_default());
            marks.push(WorkMark {
                task_id,
                mark: part_of_a_mark(work.names) + &part_of_a_mark(listed),
                only_here,
            });
        }
        Ok(marks)
    }

    async fn only_here(
        &self,
        task_id: TaskId,
        saved: Option<&SavedStart>,
        commits: Vec<String>,
    ) -> Result<Vec<u8>> {
        let base = match saved {
            Some(saved) => Some(saved.base.clone()),
            None => {
                let branch = self.local_base(&Self::branch_name(task_id)).await?;
                self.configured_base_if_present(&branch).await?
            }
        };
        let mut list = argv!["rev-list", "--topo-order"];
        list.extend(commits.into_iter().map(OsString::from));
        list.extend(self.known_elsewhere(task_id, base.as_deref()).await?);
        Ok(self.run(&self.repo, list).await?.stdout)
    }

    async fn known_elsewhere(&self, task_id: TaskId, base: Option<&str>) -> Result<Vec<OsString>> {
        let origin = if self.has_fetched_heads().await? {
            REMOTE_HEADS_PREFIX
        } else {
            "refs/remotes/origin/"
        };
        let mut known = argv![
            "--not",
            format!("--exclude={origin}{OWN_BRANCHES}*"),
            format!("--glob={origin}*"),
        ];
        if let Some(base) = base
            && self.origin_to_clone().await?.is_none()
            && let Some(target) = self.target_below(task_id, base).await?
            && let Some(start) = self.commit_of(&branch_ref(&target)).await?
        {
            known.push(start.into());
        }
        Ok(known)
    }

    pub async fn bundle_work(
        &self,
        task_id: TaskId,
        saved: Option<&SavedStart>,
        file: &Path,
    ) -> Result<CopiedCommits> {
        self.carry_if_needed(task_id).await?;
        let branch = Self::local_branch_name(task_id);
        let (refs, base, head) = match (self.commit_of(&branch_ref(&branch)).await?, saved) {
            (Some(head), _) => (
                vec![
                    format!(
                        "--glob={}",
                        branch_ref(&format!("{LOCAL_PREFIX}{task_id}/*"))
                    ),
                    format!("--glob={PREPARED_PREFIX}{task_id}/*"),
                ],
                self.configured_base(&branch, task_id).await?,
                head,
            ),
            (None, Some(saved)) => {
                self.saved_work(saved.from_task_id, &saved.head, Some(&saved.start))
                    .await?;
                let kept = Self::kept_ref(saved.from_task_id);
                let head = self.rev_parse(&self.repo, &kept).await?;
                (vec![kept], saved.base.clone(), head)
            }
            (None, None) => {
                return Err(Error::NotOwned {
                    task_id,
                    reason: "the task branch is missing or damaged".to_owned(),
                });
            }
        };
        let known = self.known_elsewhere(task_id, Some(&base)).await?;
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

    async fn has_fetched_heads(&self) -> Result<bool> {
        let fetched = self
            .run(
                &self.repo,
                argv!["for-each-ref", "--count=1", REMOTE_HEADS_PREFIX],
            )
            .await?;
        Ok(!fetched.stdout.is_empty())
    }

    pub async fn restore_work(
        &self,
        task_id: TaskId,
        base: &str,
        head: &str,
        bundle: Option<&Path>,
    ) -> Result<RestoredWork> {
        if let Ok(worktree) = self.open_worktree(task_id).await {
            return Ok(RestoredWork {
                worktree: Some(worktree),
                made: None,
            });
        }
        self.restore(task_id, None, base, head, bundle).await
    }

    pub async fn restore_saved(
        &self,
        task_id: TaskId,
        from_task_id: TaskId,
        base: &str,
        head: &str,
        bundle: Option<&Path>,
    ) -> Result<RestoredWork> {
        self.restore(task_id, Some(from_task_id), base, head, bundle)
            .await
    }

    async fn restore(
        &self,
        task_id: TaskId,
        saved_from: Option<TaskId>,
        base: &str,
        head: &str,
        bundle: Option<&Path>,
    ) -> Result<RestoredWork> {
        if !self.copied_work_fits(head, bundle).await? {
            return Err(Error::CopiedWorkDoesNotFit);
        }
        let _writing = self.lock_writes().await?;
        let before = self.refs_to_change(task_id, saved_from, base).await?;
        let restored = self
            .restore_at(task_id, saved_from, base, head, bundle)
            .await;
        let refs = self
            .refs_to_change(task_id, saved_from, base)
            .await?
            .into_iter()
            .filter(|(name, now)| before.get(name) != Some(now))
            .map(|(name, now)| ChangedRef {
                was: before.get(&name).cloned(),
                name,
                now,
            })
            .collect::<Vec<_>>();
        match restored {
            Ok(worktree) => Ok(RestoredWork {
                worktree,
                made: Some(MadeHere {
                    head: head.to_owned(),
                    refs,
                }),
            }),
            Err(error) => {
                if let Some(record) = self.creation_record(task_id).await? {
                    self.recover_partial_create(task_id, &record).await?;
                }
                self.forget_copied(task_id).await?;
                self.put_back(&refs).await?;
                Err(error)
            }
        }
    }

    async fn restore_at(
        &self,
        task_id: TaskId,
        saved_from: Option<TaskId>,
        base: &str,
        head: &str,
        bundle: Option<&Path>,
    ) -> Result<Option<TaskWorktree>> {
        if let Some(bundle) = bundle {
            self.take_bundle(task_id, bundle).await?;
        }
        self.validate_base_name(base).await?;
        self.take_base_from_origin(base).await?;
        self.validate_base(base).await?;
        if let Some(from_task_id) = saved_from {
            self.keep_head(from_task_id, head).await?;
            self.forget_copied(task_id).await?;
            return Ok(None);
        }
        let start = self
            .rev_parse(&self.repo, &self.base_ref(base).await?)
            .await?;
        self.refuse_filters_of(&[&start, head]).await?;
        self.forget_copied(task_id).await?;
        self.create_worktree_at(task_id, base, start, Some(head.to_owned()))
            .await
            .map(Some)
    }

    pub async fn undo_restore(&self, restored: &RestoredWork) -> Result<()> {
        let Some(made) = &restored.made else {
            return Ok(());
        };
        let _writing = self.lock_writes().await?;
        if let Some(worktree) = &restored.worktree {
            self.remove_task_folder(&worktree.path).await?;
            let artifacts = TaskArtifacts {
                worktree_exists: true,
                branch_exists: true,
                marker_exists: true,
                base_recorded: true,
            };
            self.remove_task_artifacts(worktree, &made.head, artifacts)
                .await?;
        }
        self.put_back(&made.refs).await
    }

    async fn refs_to_change(
        &self,
        task_id: TaskId,
        saved_from: Option<TaskId>,
        base: &str,
    ) -> Result<BTreeMap<String, String>> {
        let prepared = format!("{PREPARED_PREFIX}{task_id}/");
        let solved = branch_ref(&solved_folder(task_id));
        let mut exact = vec![branch_ref(base)];
        exact.extend(saved_from.map(Self::kept_ref));
        let mut list = argv![
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            prepared.clone(),
            branch_ref(&format!("{LOCAL_PREFIX}{task_id}/")),
        ];
        list.extend(exact.iter().map(Into::into));
        let listed = self.run(&self.repo, list).await?;
        Ok(String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| {
                name.starts_with(&prepared)
                    || name.starts_with(&solved)
                    || exact.iter().any(|exact| exact == name)
            })
            .map(|(name, commit)| (name.to_owned(), commit.to_owned()))
            .collect())
    }

    async fn put_back(&self, refs: &[ChangedRef]) -> Result<()> {
        for ChangedRef { name, was, now } in refs {
            let change = match was {
                Some(was) => argv!["update-ref", name.clone(), was.clone(), now.clone()],
                None => argv!["update-ref", "-d", name.clone(), now.clone()],
            };
            self.run(&self.repo, change).await?;
        }
        Ok(())
    }

    pub async fn copied_base_fits(&self, base: &str) -> Result<()> {
        self.validate_base_name(base).await?;
        match self.find_base(base).await? {
            Some(_) => Ok(()),
            None => Err(Error::BaseNotFound(base.to_owned())),
        }
    }

    async fn find_base(&self, base: &str) -> Result<Option<(String, String)>> {
        for reference in [
            self.base_ref(base).await?,
            format!("refs/remotes/origin/{base}"),
            format!("{REMOTE_HEADS_PREFIX}{base}"),
        ] {
            if let Some(commit) = self.commit_of(&reference).await? {
                return Ok(Some((reference, commit)));
            }
        }
        Ok(None)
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
        if !verified.status.success() {
            return Ok(false);
        }
        let heads = self
            .run(
                &self.repo,
                argv!["bundle", "list-heads", bundle.to_path_buf()],
            )
            .await?;
        let is_inside = String::from_utf8_lossy(&heads.stdout)
            .lines()
            .any(|line| line.split(' ').next() == Some(head));
        Ok(is_inside || self.has_commit(head).await?)
    }

    pub async fn fetch_for_copied_work(&self) -> Result<()> {
        self.fetch_remote_heads().await.map(drop)
    }

    async fn take_bundle(&self, task_id: TaskId, bundle: &Path) -> Result<()> {
        let solved = branch_ref(&solved_folder(task_id));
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
                format!("+{solved}*:{solved}*"),
                format!("+{KEPT_PREFIX}*:{COPIED_PREFIX}{task_id}/kept/*"),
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
        let here = self.base_ref(base).await?;
        if let Some((found, commit)) = self.find_base(base).await?
            && found != here
        {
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
