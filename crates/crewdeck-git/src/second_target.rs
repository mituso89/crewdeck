use crewdeck_types::TaskId;

use crate::batch::Winner;
use crate::process::argv;
use crate::task_branch::branch_ref;
use crate::{Error, Git, REMOTE_HEADS_PREFIX, Result, stdout_line};

const SHARED_PREFIX: &str = "crewdeck/second/";
pub(crate) const PREPARED_PREFIX: &str = "refs/crewdeck/second/";
const SOLVED_NAME: &str = "second-";
const NOTHING_DELIVERED: &str = "new";
const DELIVER_AGAIN: &str = "again-";
const ID_CHARS: usize = 12;

#[derive(Debug, Clone, Copy)]
pub struct SecondTarget<'a> {
    pub task_id: TaskId,
    pub first: &'a str,
    pub second: &'a str,
    pub head: &'a str,
    pub delivered: Option<Delivered<'a>>,
    pub on_own_branch: bool,
    pub refused: Option<&'a str>,
    pub message: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct Delivered<'a> {
    pub task_head: &'a str,
    pub commit: &'a str,
    pub tester_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondWork {
    NothingNew,
    NothingToAdd(SecondCommit),
    Ready(SecondCommit),
    Conflict(SecondFix),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondCommit {
    pub target: String,
    pub head: String,
    pub made: SecondCommitMade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondCommitMade {
    TaskBranch,
    OwnChange,
    ByCrewmate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondFix {
    pub target: String,
    pub own_change: String,
    pub branch: String,
    pub task_branch: String,
    pub files: Vec<String>,
}

struct OwnChange {
    start: String,
    unclear: Vec<String>,
    after: String,
}

impl Git {
    #[must_use]
    pub fn second_branch_name(task_id: TaskId) -> String {
        format!("{SHARED_PREFIX}{task_id}")
    }

    pub async fn has_new_work_for_second(&self, wanted: &SecondTarget<'_>) -> Result<bool> {
        let (first, target) = self.both_targets(wanted).await?;
        Ok(self.own_change(wanted, &first, &target).await?.is_some())
    }

    pub async fn second_work(&self, wanted: &SecondTarget<'_>) -> Result<SecondWork> {
        let (first, target) = self.both_targets(wanted).await?;
        let Some(own) = self.own_change(wanted, &first, &target).await? else {
            return Ok(SecondWork::NothingNew);
        };
        let solved = self.solved(wanted, &own.after, &target).await?;
        let adds_nothing = match &solved {
            Some(solved) => self.already_has(&target, None, solved).await?,
            None => {
                own.unclear.is_empty()
                    && self
                        .already_has(&target, Some(&own.start), wanted.head)
                        .await?
            }
        };
        let ready = |head: String, made| {
            let commit = SecondCommit {
                target: target.clone(),
                head,
                made,
            };
            if adds_nothing {
                SecondWork::NothingToAdd(commit)
            } else {
                SecondWork::Ready(commit)
            }
        };
        if let Some(solved) = solved {
            return Ok(ready(solved, SecondCommitMade::ByCrewmate));
        }
        let prepared_ref = prepared_ref(wanted, &own.after);
        if let Some(prepared) = self.commit_of(&prepared_ref).await?
            && self.still_fits(wanted, &prepared, &target).await?
            && !self.must_move(wanted, &prepared, &target).await?
        {
            let made = if prepared == wanted.head {
                SecondCommitMade::TaskBranch
            } else {
                SecondCommitMade::OwnChange
            };
            return Ok(ready(prepared, made));
        }
        if wanted.delivered.is_none()
            && !wanted.on_own_branch
            && self.fits(&target, wanted.head).await?
            && !self.must_move(wanted, wanted.head, &target).await?
        {
            self.point(&prepared_ref, wanted.head).await?;
            return Ok(ready(wanted.head.to_owned(), SecondCommitMade::TaskBranch));
        }
        if !own.unclear.is_empty() {
            return self
                .fix(wanted, &target, own)
                .await
                .map(SecondWork::Conflict);
        }
        let tree = match self
            .merge_from(Some(&own.start), &target, wanted.head)
            .await?
        {
            Ok(tree) => tree,
            Err(unclear) => {
                return self
                    .fix(wanted, &target, OwnChange { unclear, ..own })
                    .await
                    .map(SecondWork::Conflict);
            }
        };
        let commit = self
            .own_commit(wanted, &tree, &target, &[&target, wanted.head])
            .await?;
        self.point(&own_ref(wanted.task_id, &commit), &commit)
            .await?;
        self.point(&prepared_ref, &commit).await?;
        Ok(ready(commit, SecondCommitMade::OwnChange))
    }

    pub async fn push_second_branch(&self, task_id: TaskId, commit: &str) -> Result<()> {
        let branch = Self::second_branch_name(task_id);
        let _fetching = self.fetch_remote_heads().await?;
        let remote = self
            .commit_of(&format!("{REMOTE_HEADS_PREFIX}{branch}"))
            .await?;
        if remote.as_deref() == Some(commit) {
            return Ok(());
        }
        if let Some(remote) = &remote
            && !self.ref_exists(&sent_ref(task_id, remote)).await?
        {
            return Err(Error::SecondBranchChanged { branch });
        }
        self.point(&sent_ref(task_id, commit), commit).await?;
        let reference = branch_ref(&branch);
        self.run_transfer(argv![
            "push",
            "--quiet",
            "--no-follow-tags",
            "--recurse-submodules=no",
            format!(
                "--force-with-lease={reference}:{}",
                remote.unwrap_or_default()
            ),
            "origin",
            format!("{commit}:{reference}"),
        ])
        .await?;
        Ok(())
    }

    pub async fn is_own_change_for_second(&self, task_id: TaskId, commit: &str) -> Result<bool> {
        self.ref_exists(&own_ref(task_id, commit)).await
    }

    pub async fn stands_on_target(&self, target: &str, commit: &str) -> Result<bool> {
        let target = self.target_from_origin(target).await?;
        self.is_ancestor(&self.repo, &target, commit).await
    }

    pub async fn forget_second_target(&self, task_id: TaskId) -> Result<()> {
        let mut unused = self
            .refs_under(&format!("{PREPARED_PREFIX}{task_id}/"))
            .await?;
        unused.extend(
            self.refs_under(&branch_ref(&solved_folder(task_id)))
                .await?,
        );
        if unused.is_empty() {
            return Ok(());
        }
        let _writing = self.lock_writes().await?;
        for reference in unused {
            self.run(&self.repo, argv!["update-ref", "-d", reference])
                .await?;
        }
        Ok(())
    }

    async fn both_targets(&self, wanted: &SecondTarget<'_>) -> Result<(String, String)> {
        Ok((
            self.target_from_origin(wanted.first).await?,
            self.target_from_origin(wanted.second).await?,
        ))
    }

    async fn own_change(
        &self,
        wanted: &SecondTarget<'_>,
        first: &str,
        target: &str,
    ) -> Result<Option<OwnChange>> {
        let start = self.fork_of(first, wanted.head).await?;
        let whole = |start, after| OwnChange {
            start,
            unclear: Vec::new(),
            after,
        };
        let Some(delivered) = wanted.delivered else {
            return Ok(Some(whole(start, NOTHING_DELIVERED.to_owned())));
        };
        let earlier_start = self.fork_of(first, delivered.task_head).await?;
        let is_gone = self.is_gone(target, &earlier_start, delivered).await?;
        let merged = self
            .merge_from(Some(&earlier_start), &start, delivered.task_head)
            .await?;
        let same = match &merged {
            Ok(tree) => *tree == self.tree_id(wanted.head).await?,
            Err(_) => false,
        };
        if same && (delivered.tester_confirmed || !is_gone) {
            return Ok(None);
        }
        if is_gone {
            let after = format!("{DELIVER_AGAIN}{}", short(delivered.commit));
            return Ok(Some(whole(start, after)));
        }
        let after = short(delivered.task_head).to_owned();
        Ok(Some(match merged {
            Ok(tree) => {
                let dated_by = [start.as_str(), delivered.task_head];
                whole(
                    self.own_commit(wanted, &tree, &start, &dated_by).await?,
                    after,
                )
            }
            Err(unclear) => OwnChange {
                start,
                unclear,
                after,
            },
        }))
    }

    async fn is_gone(
        &self,
        target: &str,
        earlier_start: &str,
        delivered: Delivered<'_>,
    ) -> Result<bool> {
        let Delivered {
            task_head, commit, ..
        } = delivered;
        let made_apart = if commit == task_head {
            None
        } else {
            self.start_of_delivered(target, commit).await?
        };
        let (start, brought) = match &made_apart {
            Some(start) => (start.as_str(), commit),
            None => (earlier_start, task_head),
        };
        let earlier = (earlier_start, task_head);
        if !self.lacks(target, (start, brought), earlier).await? {
            return Ok(false);
        }
        match self.with_names_in(target, start, brought).await? {
            Some(renamed) => self.lacks(target, (start, &renamed), earlier).await,
            None => Ok(true),
        }
    }

    async fn lacks(
        &self,
        target: &str,
        (start, brought): (&str, &str),
        (earlier_start, task_head): (&str, &str),
    ) -> Result<bool> {
        let mut again = self.merge_from(Some(start), target, brought).await?;
        if again.is_err() {
            again = match self.merge_won_by_ours(start, target, brought).await? {
                Some(settled) => settled,
                None => {
                    self.merge_from(Some(earlier_start), target, task_head)
                        .await?
                }
            };
        }
        Ok(match again {
            Ok(tree) => tree != self.tree_id(target).await?,
            Err(_) => false,
        })
    }

    async fn start_of_delivered(&self, target: &str, commit: &str) -> Result<Option<String>> {
        if !self.is_ancestor(&self.repo, commit, target).await? {
            return self.fork_of(target, commit).await.map(Some);
        }
        let merges = self
            .run(
                &self.repo,
                argv![
                    "rev-list",
                    "--ancestry-path",
                    "--merges",
                    "--parents",
                    format!("{commit}..{target}"),
                    "--",
                ],
            )
            .await?;
        let merges = String::from_utf8_lossy(&merges.stdout).into_owned();
        let before = merges.lines().rev().find_map(|line| {
            let mut commits = line.split(' ').skip(1);
            let before = commits.next()?;
            commits.any(|merged| merged == commit).then_some(before)
        });
        match before {
            Some(before) => self.fork_of(before, commit).await.map(Some),
            None => Ok(None),
        }
    }

    async fn already_has(&self, ours: &str, start: Option<&str>, theirs: &str) -> Result<bool> {
        Ok(match self.merge_from(start, ours, theirs).await? {
            Ok(tree) => tree == self.tree_id(ours).await?,
            Err(_) => false,
        })
    }

    async fn fix(
        &self,
        wanted: &SecondTarget<'_>,
        target: &str,
        own: OwnChange,
    ) -> Result<SecondFix> {
        let OwnChange {
            start,
            unclear,
            after,
        } = own;
        let tree = self.tree_id(wanted.head).await?;
        Ok(SecondFix {
            target: target.to_owned(),
            own_change: self
                .own_commit(wanted, &tree, &start, &[&start, wanted.head])
                .await?,
            branch: format!("{}{}", solved_prefix(wanted, &after), short(target)),
            task_branch: Self::local_branch_name(wanted.task_id),
            files: unclear,
        })
    }

    async fn solved(
        &self,
        wanted: &SecondTarget<'_>,
        after: &str,
        target: &str,
    ) -> Result<Option<String>> {
        let prefix = branch_ref(&solved_prefix(wanted, after));
        for reference in self.refs_under(&prefix).await? {
            let Some(solved) = self.commit_of(&reference).await? else {
                continue;
            };
            let Some(asked) = self.commit_of(&reference[prefix.len()..]).await? else {
                continue;
            };
            if self.is_ancestor(&self.repo, &asked, target).await?
                && self.adds_only_own_commits(&asked, &solved).await?
                && self.fits(target, &solved).await?
            {
                if self.must_move(wanted, &solved, target).await? {
                    let reference = format!("{prefix}{}", short(target));
                    return self
                        .move_solution(wanted, &solved, target, &reference)
                        .await;
                }
                return Ok(Some(solved));
            }
        }
        Ok(None)
    }

    async fn move_solution(
        &self,
        wanted: &SecondTarget<'_>,
        solved: &str,
        target: &str,
        reference: &str,
    ) -> Result<Option<String>> {
        let Ok(tree) = self.merge_from(None, target, solved).await? else {
            return Ok(None);
        };
        let newer = self.commit_date(solved).await? + 1;
        let date = newer.max(self.commit_date(target).await?);
        let author = self.merge_author().await?;
        let moved = self
            .join_commit(&author, date, &tree, &[target], wanted.message)
            .await?;
        self.point(reference, &moved).await?;
        Ok(Some(moved))
    }

    async fn must_move(
        &self,
        wanted: &SecondTarget<'_>,
        commit: &str,
        target: &str,
    ) -> Result<bool> {
        Ok(wanted.refused == Some(commit) && !self.is_ancestor(&self.repo, target, commit).await?)
    }

    async fn adds_only_own_commits(&self, target: &str, solved: &str) -> Result<bool> {
        if !self.is_ancestor(&self.repo, target, solved).await? {
            return Ok(false);
        }
        let merges = self
            .run(
                &self.repo,
                argv![
                    "rev-list",
                    "--min-parents=2",
                    "--max-count=1",
                    format!("{target}..{solved}"),
                    "--",
                ],
            )
            .await?;
        Ok(merges.stdout.is_empty())
    }

    async fn still_fits(
        &self,
        wanted: &SecondTarget<'_>,
        prepared: &str,
        target: &str,
    ) -> Result<bool> {
        if prepared == wanted.head {
            return Ok(!wanted.on_own_branch
                && wanted.delivered.is_none()
                && self.fits(target, prepared).await?);
        }
        let made_for = self.rev_parse(&self.repo, &format!("{prepared}^")).await?;
        Ok(self.is_ancestor(&self.repo, &made_for, target).await?
            && self.fits(target, prepared).await?)
    }

    async fn fits(&self, target: &str, head: &str) -> Result<bool> {
        Ok(self.merge_from(None, target, head).await?.is_ok())
    }

    async fn merge_from(
        &self,
        start: Option<&str>,
        ours: &str,
        theirs: &str,
    ) -> Result<Result<String, Vec<String>>> {
        let commits = [Some(ours), Some(theirs), start];
        self.fetch_missing_files_of(&commits.into_iter().flatten().collect::<Vec<_>>())
            .await?;
        match self.merged_tree(ours, start, ours, theirs, None).await {
            Err(Error::JoiningUnsupported) => Err(Error::SecondTargetUnsupported),
            merged => merged,
        }
    }

    async fn merge_won_by_ours(
        &self,
        start: &str,
        ours: &str,
        theirs: &str,
    ) -> Result<Option<Result<String, Vec<String>>>> {
        match self
            .merged_tree(ours, Some(start), ours, theirs, Some(Winner::Ours))
            .await
        {
            Err(Error::JoiningUnsupported) => Ok(None),
            merged => merged.map(Some),
        }
    }

    async fn own_commit(
        &self,
        wanted: &SecondTarget<'_>,
        tree: &str,
        parent: &str,
        dated_by: &[&str],
    ) -> Result<String> {
        let mut date = 0;
        for commit in dated_by {
            date = date.max(self.commit_date(commit).await?);
        }
        let author = self.merge_author().await?;
        self.join_commit(&author, date, tree, &[parent], wanted.message)
            .await
    }

    async fn fork_of(&self, target: &str, head: &str) -> Result<String> {
        stdout_line(
            self.run(
                &self.repo,
                argv!["merge-base", target.to_owned(), head.to_owned()],
            )
            .await?,
        )
    }

    async fn tree_id(&self, commit: &str) -> Result<String> {
        self.rev_parse(&self.repo, &format!("{commit}^{{tree}}"))
            .await
    }

    async fn point(&self, reference: &str, commit: &str) -> Result<()> {
        let _writing = self.lock_writes().await?;
        self.run(
            &self.repo,
            argv!["update-ref", reference.to_owned(), commit.to_owned()],
        )
        .await?;
        Ok(())
    }

    async fn refs_under(&self, prefix: &str) -> Result<Vec<String>> {
        let output = self
            .run(
                &self.repo,
                argv![
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname)",
                    format!("{prefix}**"),
                ],
            )
            .await?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect())
    }
}

fn short(commit: &str) -> &str {
    commit.get(..ID_CHARS).unwrap_or(commit)
}

fn prepared_ref(wanted: &SecondTarget<'_>, after: &str) -> String {
    let SecondTarget { task_id, head, .. } = wanted;
    format!("{PREPARED_PREFIX}{task_id}/for/{head}/{after}")
}

fn own_ref(task_id: TaskId, commit: &str) -> String {
    format!("{PREPARED_PREFIX}{task_id}/own/{commit}")
}

fn sent_ref(task_id: TaskId, commit: &str) -> String {
    format!("{PREPARED_PREFIX}{task_id}/sent/{commit}")
}

pub(crate) fn solved_folder(task_id: TaskId) -> String {
    let own_branch = Git::local_branch_name(task_id);
    let folder = own_branch
        .rsplit_once('/')
        .map_or(own_branch.as_str(), |(folder, _)| folder);
    format!("{folder}/{SOLVED_NAME}")
}

fn solved_prefix(wanted: &SecondTarget<'_>, after: &str) -> String {
    format!(
        "{}{}-{after}-",
        solved_folder(wanted.task_id),
        short(wanted.head)
    )
}
