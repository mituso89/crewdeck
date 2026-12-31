use std::collections::BTreeSet;
use std::ffi::OsStr;

use crate::filters::{WorkIn, in_task_folder};
use crate::process::argv;
use crate::{
    Error, Git, KEPT_AUTHOR, KEPT_EMAIL, LandReport, Result, TaskWorktree, git_path, stdout_line,
};

const BATCH_PREFIX: &str = "refs/crewdeck/batches/";
const GIT_USAGE_ERROR: i32 = 129;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Winner {
    Ours,
    Theirs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joining {
    pub head: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinOutcome {
    Joined,
    Conflicts(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combined {
    pub head: String,
    pub outcomes: Vec<JoinOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

impl Combined {
    fn joined(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| **outcome == JoinOutcome::Joined)
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinAs {
    MergeCommits,
    SquashedCommits,
}

pub(crate) struct Author {
    name: String,
    email: String,
}

impl Git {
    pub async fn combine(&self, base_head: &str, tasks: &[Joining]) -> Result<Combined> {
        self.combine_as(JoinAs::MergeCommits, base_head, tasks)
            .await
    }

    pub async fn combine_squashed(&self, base_head: &str, tasks: &[Joining]) -> Result<Combined> {
        self.combine_as(JoinAs::SquashedCommits, base_head, tasks)
            .await
    }

    async fn combine_as(
        &self,
        join_as: JoinAs,
        base_head: &str,
        tasks: &[Joining],
    ) -> Result<Combined> {
        let author = self.merge_author().await?;
        let mut combined = self
            .join_in_order(join_as, &author, base_head, tasks)
            .await?;
        let mut dropped = Vec::new();
        while combined.joined() < 2 && tasks.len() - dropped.len() > 2 {
            let rest = self
                .join_in_order(join_as, &author, base_head, &tasks[dropped.len() + 1..])
                .await?;
            dropped.push(std::mem::replace(&mut combined, rest).outcomes);
        }
        for against_dropped in dropped.into_iter().rev() {
            let files = conflicts_with_joined(&against_dropped[1..], &combined.outcomes);
            combined.outcomes.insert(0, JoinOutcome::Conflicts(files));
        }
        Ok(combined)
    }

    async fn join_in_order(
        &self,
        join_as: JoinAs,
        author: &Author,
        base_head: &str,
        tasks: &[Joining],
    ) -> Result<Combined> {
        let mut tip = base_head.to_owned();
        let mut date = self.commit_date(base_head).await?;
        let mut outcomes = Vec::with_capacity(tasks.len());
        for task in tasks {
            self.fetch_missing_files_of(&[base_head, &task.head])
                .await?;
            match self
                .merged_tree(base_head, None, &tip, &task.head, None)
                .await?
            {
                Ok(tree) => {
                    date = date.max(self.commit_date(&task.head).await?);
                    let parents: &[&str] = match join_as {
                        JoinAs::MergeCommits => &[&tip, &task.head],
                        JoinAs::SquashedCommits => &[&tip],
                    };
                    tip = self
                        .join_commit(author, date, &tree, parents, &task.message)
                        .await?;
                    outcomes.push(JoinOutcome::Joined);
                }
                Err(files) => outcomes.push(JoinOutcome::Conflicts(files)),
            }
        }
        Ok(Combined {
            head: tip,
            outcomes,
        })
    }

    pub(crate) async fn merged_tree(
        &self,
        base_head: &str,
        start: Option<&str>,
        ours: &str,
        theirs: &str,
        winner: Option<Winner>,
    ) -> Result<Result<String, Vec<String>>> {
        let mut args = argv![
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
        ];
        args.extend(start.map(|start| format!("--merge-base={start}").into()));
        args.extend(winner.map(|winner| {
            match winner {
                Winner::Ours => "--strategy-option=ours",
                Winner::Theirs => "--strategy-option=theirs",
            }
            .into()
        }));
        args.extend(argv![ours.to_owned(), theirs.to_owned()]);
        let merged = self
            .guarded([ours, theirs])
            .await?
            .execute_with_rules_of(base_head, args)
            .await?;
        let mut fields = merged
            .stdout
            .split(|byte| *byte == 0)
            .filter(|field| !field.is_empty());
        match merged.status.code() {
            Some(0) => {
                let tree = fields
                    .next()
                    .map(|field| String::from_utf8_lossy(field).into_owned())
                    .ok_or_else(|| {
                        Error::MalformedOutput("git merge-tree named no tree".to_owned())
                    })?;
                Ok(Ok(tree))
            }
            Some(1) => Ok(Err(fields
                .skip(1)
                .map(|field| git_path(field).to_string_lossy().into_owned())
                .collect())),
            Some(GIT_USAGE_ERROR) => Err(Error::JoiningUnsupported),
            _ => Err(merged.failure()),
        }
    }

    pub(crate) async fn join_commit(
        &self,
        author: &Author,
        date: i64,
        tree: &str,
        parents: &[&str],
        message: &str,
    ) -> Result<String> {
        let date = format!("{date} +0000");
        let mut args = argv!["commit-tree", "--no-gpg-sign"];
        for parent in parents {
            args.extend(argv!["-p", (*parent).to_owned()]);
        }
        args.extend(argv!["-m", message.to_owned(), tree.to_owned()]);
        let environment = [
            ("GIT_AUTHOR_NAME", OsStr::new(&author.name)),
            ("GIT_AUTHOR_EMAIL", OsStr::new(&author.email)),
            ("GIT_AUTHOR_DATE", OsStr::new(&date)),
            ("GIT_COMMITTER_NAME", OsStr::new(&author.name)),
            ("GIT_COMMITTER_EMAIL", OsStr::new(&author.email)),
            ("GIT_COMMITTER_DATE", OsStr::new(&date)),
        ];
        stdout_line(self.run_with_env(&self.repo, args, &environment).await?)
    }

    pub(crate) async fn merge_author(&self) -> Result<Author> {
        let name = self.configured_text("user.name").await?;
        let email = self.configured_text("user.email").await?;
        Ok(match (name, email) {
            (Some(name), Some(email)) => Author { name, email },
            _ => Author {
                name: KEPT_AUTHOR.to_owned(),
                email: KEPT_EMAIL.to_owned(),
            },
        })
    }

    async fn configured_text(&self, key: &str) -> Result<Option<String>> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", key.to_owned()])
            .await?;
        match output.status.code() {
            Some(0) => Ok(Some(stdout_line(output)?).filter(|value| !value.trim().is_empty())),
            Some(1) => Ok(None),
            _ => Err(output.failure()),
        }
    }

    pub(crate) async fn commit_date(&self, commit: &str) -> Result<i64> {
        let output = self
            .guarded([commit, commit])
            .await?
            .run(argv!["log", "-1", "--format=%ct", commit.to_owned(), "--"])
            .await?;
        let text = stdout_line(output)?;
        text.parse().map_err(|error| {
            Error::MalformedOutput(format!("invalid commit date `{text}`: {error}"))
        })
    }

    pub async fn commits(&self, base_head: &str, head: &str) -> Result<Vec<Commit>> {
        let log = self
            .guarded([base_head, head])
            .await?
            .run(argv![
                "log",
                "--reverse",
                "--format=%H %s",
                "-z",
                format!("{base_head}..{head}"),
                "--"
            ])
            .await?;
        Ok(log
            .stdout
            .split(|byte| *byte == 0)
            .filter(|field| !field.is_empty())
            .map(|field| {
                let line = String::from_utf8_lossy(field);
                let (id, subject) = line.split_once(' ').unwrap_or((&line, ""));
                Commit {
                    id: id.to_owned(),
                    subject: subject.to_owned(),
                }
            })
            .collect())
    }

    pub async fn check_landable(&self, worktree: &TaskWorktree, head: &str) -> Result<()> {
        self.ensure_no_submodules(worktree).await?;
        self.refuse_filters_in(&worktree.path, &[head])
            .await
            .work_in(|| in_task_folder(worktree.task_id, &worktree.path))
    }

    pub async fn land_batch(
        &self,
        tasks: &[(TaskWorktree, String)],
        head: &str,
        base_head: &str,
    ) -> Result<LandReport> {
        let _writing = self.lock_writes().await?;
        let Some((first, _)) = tasks.first() else {
            return Err(Error::Invalid("a batch needs a task to land".to_owned()));
        };
        for (worktree, expected) in tasks {
            if worktree.base != first.base {
                return Err(Error::Invalid(
                    "the tasks of a batch must have one target branch".to_owned(),
                ));
            }
            self.verify(worktree).await?;
            let actual = self.rev_parse(&worktree.path, "HEAD").await?;
            if actual != *expected {
                return Err(Error::HeadMoved {
                    expected: expected.clone(),
                    actual,
                });
            }
            if !self.is_ancestor(&self.repo, expected, head).await? {
                return Err(Error::Invalid(format!(
                    "the combined commit {head} does not contain the task commit {expected}"
                )));
            }
            self.check_landable(worktree, expected).await?;
        }
        self.validate_base(&first.base).await?;
        self.land_verified(first, head, base_head)
            .await
            .work_in(|| in_task_folder(first.task_id, &first.path))
    }

    pub async fn has_same_files(&self, one: &str, other: &str) -> Result<bool> {
        let tree = |commit: &str| format!("{commit}^{{tree}}");
        Ok(self.rev_parse(&self.repo, &tree(one)).await?
            == self.rev_parse(&self.repo, &tree(other)).await?)
    }

    pub async fn builds_on(&self, commit: &str, older: &str) -> Result<bool> {
        self.is_ancestor(&self.repo, older, commit).await
    }

    pub async fn keep_batch(&self, head: &str) -> Result<()> {
        let _writing = self.lock_writes().await?;
        self.run(
            &self.repo,
            argv![
                "update-ref",
                format!("{BATCH_PREFIX}{head}"),
                head.to_owned()
            ],
        )
        .await?;
        Ok(())
    }

    pub async fn release_batch(&self, head: &str) -> Result<()> {
        let _writing = self.lock_writes().await?;
        self.run(
            &self.repo,
            argv!["update-ref", "-d", format!("{BATCH_PREFIX}{head}")],
        )
        .await?;
        Ok(())
    }
}

fn conflicts_with_joined(against_dropped: &[JoinOutcome], outcomes: &[JoinOutcome]) -> Vec<String> {
    against_dropped
        .iter()
        .zip(outcomes)
        .filter_map(|pair| match pair {
            (JoinOutcome::Conflicts(files), JoinOutcome::Joined) => Some(files),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
