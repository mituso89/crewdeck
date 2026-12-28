use std::ffi::OsString;
use std::io::{Seek, SeekFrom};
use std::path::Path;

use crewdeck_types::TaskId;
use sha2::{Digest, Sha256};
use tokio::sync::OwnedMutexGuard;

use crate::process::argv;
use crate::{
    Error, Git, REMOTE_HEADS_PREFIX, REPO_FETCHES, Result, SNAPSHOT_MESSAGE, git_path,
    parse_devin_repo_id, stdout_line,
};

const MOVED_PREFIX: &str = "refs/crewdeck/moved/";
const ARRIVED_PREFIX: &str = "refs/crewdeck/arrived/";
const OPENING_PREFIX: &str = "refs/crewdeck/opening/";
const CLAIMED_PREFIX: &str = "refs/crewdeck/claimed/";
const DETAILS_FILE: &str = "task.json";
const FILES_FOLDER: &str = "files/";
const MARKER_FILE: &str = "opened";
const MOVED_MESSAGE: &str = "crewdeck: a task on its way to another computer";
const MARKER_MESSAGE: &str = "crewdeck: this task was opened on another computer";
const LISTING_LIMIT: usize = 64 * 1024;
const MARKER_LIMIT: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovingCommit {
    pub id: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovingWork {
    pub base: String,
    pub fork: String,
    pub head: String,
    pub start: String,
    pub tree: String,
    pub commits: Vec<MovingCommit>,
    pub files: Vec<String>,
    pub pushed_files: Vec<String>,
    pub ignored_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenMove {
    pub commit: String,
    pub tree: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivedTask {
    pub id: TaskId,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedContent {
    pub start: String,
    pub sent_at_ms: i64,
    pub details: Vec<u8>,
    pub file_sizes: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    Ours,
    Taken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Missing,
    Arrived,
    OtherVersion,
}

impl Git {
    #[must_use]
    pub fn moved_ref(task_id: TaskId) -> String {
        format!("{MOVED_PREFIX}{task_id}")
    }

    pub async fn moving_repo_id(&self) -> Result<String> {
        let repo = self.remote_repo_id().await?;
        let configured = self
            .lines_of(argv!["config", "--get-all", "remote.origin.url"])
            .await?;
        let fetched = self.lines_of(argv!["remote", "get-url", "origin"]).await?;
        let pushed = self
            .lines_of(argv!["remote", "get-url", "--push", "--all", "origin"])
            .await?;
        let named =
            |url: &String| parse_devin_repo_id(url).map(|named| named.eq_ignore_ascii_case(&repo));
        let one_repo = configured.iter().all(|url| named(url) == Some(true))
            && fetched
                .iter()
                .chain(&pushed)
                .all(|url| named(url).unwrap_or_else(|| fetched.contains(url)));
        if !one_repo {
            return Err(Error::OriginPushesElsewhere { repo });
        }
        Ok(repo)
    }

    async fn lines_of(&self, args: Vec<OsString>) -> Result<Vec<String>> {
        let listed = self.run(&self.repo, args).await?;
        Ok(String::from_utf8_lossy(&listed.stdout)
            .lines()
            .map(str::to_owned)
            .collect())
    }

    pub async fn moving_work(&self, task_id: TaskId) -> Result<MovingWork> {
        let worktree = self.open_worktree(task_id).await?;
        let inspection = self.inspect(&worktree).await?;
        let head = inspection.head;
        let start = if inspection.dirty_files.is_empty() {
            head.clone()
        } else {
            let _writing = self.lock_writes().await?;
            self.snapshot(&worktree, &head).await?
        };
        let _fetching = self.fetch_remote_heads().await?;
        let base = worktree.base;
        let remote_base = self
            .commit_of(&format!("{REMOTE_HEADS_PREFIX}{base}"))
            .await?
            .ok_or_else(|| Error::BaseNotOnOrigin { base: base.clone() })?;
        if !self.starts_on(&base, &head, &remote_base).await? {
            return Err(Error::BaseAheadOfOrigin { base });
        }
        let fork = stdout_line(
            self.run(&self.repo, argv!["merge-base", remote_base, start.clone()])
                .await?,
        )?;
        let mut log = argv![
            "log",
            "--no-show-signature",
            "--encoding=UTF-8",
            "-z",
            "--format=%h %B",
        ];
        log.extend(not_on_origin(&head));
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
        touched.extend(not_on_origin(&start));
        let changed = argv![
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            fork.clone(),
            start.clone(),
            "--",
        ];
        Ok(MovingWork {
            tree: self.tree_of(&start).await?,
            commits: fields(&self.run(&self.repo, log).await?.stdout)
                .map(|commit| {
                    let commit = String::from_utf8_lossy(commit);
                    let (id, message) = commit.split_once(' ').unwrap_or((&commit, ""));
                    MovingCommit {
                        id: id.to_owned(),
                        message: message.trim_end().to_owned(),
                    }
                })
                .collect(),
            files: names(&self.run(&self.repo, changed).await?.stdout),
            pushed_files: names(&self.run(&self.repo, touched).await?.stdout),
            ignored_files: self.has_ignored_files(&worktree.path).await?,
            base,
            fork,
            head,
            start,
        })
    }

    pub async fn moving_patch(&self, start: &str) -> Result<std::fs::File> {
        let mut args = argv![
            "log",
            "--no-show-signature",
            "--root",
            "-p",
            "--diff-merges=separate",
            "--find-renames=50%",
            "--text",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--format=commit %H %P",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
        ];
        args.extend(not_on_origin(start));
        let mut patch = tempfile::tempfile_in(&self.worktrees)?;
        self.execute_to_file(&self.repo, args, patch.try_clone()?)
            .await?
            .require_success()?;
        patch.seek(SeekFrom::Start(0))?;
        Ok(patch)
    }

    pub async fn write_move(
        &self,
        start: &str,
        details: &[u8],
        files: &[Vec<u8>],
    ) -> Result<WrittenMove> {
        let mut entries = vec![(DETAILS_FILE.to_owned(), details)];
        entries.extend(
            files
                .iter()
                .enumerate()
                .map(|(index, content)| (moved_file(index), content.as_slice())),
        );
        let tree = self.write_files(&entries).await?;
        let commit = self
            .commit_tree(&self.repo, tree.clone(), &[start], MOVED_MESSAGE)
            .await?;
        Ok(WrittenMove { commit, tree })
    }

    pub async fn delivery(&self, task_id: TaskId, commit: &str) -> Result<Delivery> {
        match self.moved_tip(task_id).await? {
            None => return Ok(Delivery::Missing),
            Some(tip) if tip == commit => return Ok(Delivery::Arrived),
            Some(_) => {}
        }
        let id = task_id.to_string();
        let _fetching = self.fetch_moved(&id).await?;
        let tip = self
            .rev_parse(&self.repo, &format!("{ARRIVED_PREFIX}{id}"))
            .await?;
        Ok(if self.marks_opening_of(&tip, commit).await? {
            Delivery::Arrived
        } else {
            Delivery::OtherVersion
        })
    }

    async fn moved_tip(&self, task_id: TaskId) -> Result<Option<String>> {
        let listed = self
            .run_network(argv!["ls-remote", "origin", Self::moved_ref(task_id)])
            .await?;
        Ok(stdout_line(listed)?
            .split_whitespace()
            .next()
            .map(str::to_owned))
    }

    pub async fn push_move(&self, task_id: TaskId, commit: &str) -> Result<()> {
        self.replace_moved(task_id, "", commit).await
    }

    async fn replace_moved(&self, task_id: TaskId, expected: &str, commit: &str) -> Result<()> {
        let reference = Self::moved_ref(task_id);
        self.run_transfer(argv![
            "push",
            "--quiet",
            "--no-follow-tags",
            "--recurse-submodules=no",
            format!("--force-with-lease={reference}:{expected}"),
            "origin",
            format!("{commit}:{reference}"),
        ])
        .await?;
        Ok(())
    }

    async fn fetch_moved(&self, which: &str) -> Result<OwnedMutexGuard<()>> {
        let fetching = self.lock_repo(&REPO_FETCHES).await?;
        self.run_transfer(argv![
            "fetch",
            "--quiet",
            "--prune",
            "--no-tags",
            "--no-write-fetch-head",
            "--refmap=",
            "origin",
            format!("+{MOVED_PREFIX}{which}:{ARRIVED_PREFIX}{which}"),
        ])
        .await?;
        Ok(fetching)
    }

    pub async fn arrived_tasks(&self) -> Result<Vec<ArrivedTask>> {
        let fetching = self.fetch_moved("*").await?;
        let listed = self
            .run(
                &self.repo,
                argv![
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    ARRIVED_PREFIX,
                ],
            )
            .await?;
        drop(fetching);
        let mut arrived = Vec::new();
        for line in String::from_utf8_lossy(&listed.stdout).lines() {
            let Some((id, tip)) = line
                .strip_prefix(ARRIVED_PREFIX)
                .and_then(|rest| rest.split_once(' '))
                .and_then(|(id, tip)| Some((id.parse::<TaskId>().ok()?, tip)))
            else {
                continue;
            };
            let claimed = self.commit_of(&format!("{CLAIMED_PREFIX}{id}")).await?;
            let commit = if claimed.as_deref() == Some(tip) {
                self.commit_of(&format!("{OPENING_PREFIX}{id}")).await?
            } else if self.is_marker(tip).await? {
                None
            } else {
                Some(tip.to_owned())
            };
            arrived.extend(commit.map(|commit| ArrivedTask { id, commit }));
        }
        Ok(arrived)
    }

    pub async fn read_move(&self, commit: &str, details_limit: usize) -> Result<MovedContent> {
        let shown = self
            .run(
                &self.repo,
                argv!["show", "-s", "--format=%P%x00%ct", commit.to_owned()],
            )
            .await?;
        let shown = stdout_line(shown)?;
        let (start, seconds) = shown
            .split_once('\0')
            .filter(|(parent, _)| {
                !parent.is_empty() && parent.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(|| unreadable("it does not hang on one commit"))?;
        let start = start.to_owned();
        let sent_at_ms = seconds
            .parse::<i64>()
            .ok()
            .and_then(|seconds| seconds.checked_mul(1_000))
            .ok_or_else(|| unreadable("its time is not valid"))?;
        let mut details_size = None;
        let mut file_sizes = Vec::new();
        for (name, size) in self.moved_entries(commit).await? {
            if name == DETAILS_FILE {
                details_size = Some(size);
            } else if name == moved_file(file_sizes.len()) {
                file_sizes.push(size);
            } else {
                return Err(unreadable("it holds a file crewdeck does not know"));
            }
        }
        let limit = u64::try_from(details_limit).unwrap_or(u64::MAX);
        match details_size {
            None => return Err(unreadable("its description is missing")),
            Some(size) if size > limit => {
                return Err(unreadable("its description is too large"));
            }
            Some(_) => {}
        }
        Ok(MovedContent {
            start,
            sent_at_ms,
            details: self.moved_blob(commit, DETAILS_FILE).await?,
            file_sizes,
        })
    }

    async fn moved_entries(&self, commit: &str) -> Result<Vec<(String, u64)>> {
        let listing = self
            .execute_limited(
                &self.repo,
                argv!["ls-tree", "-r", "-l", "-z", commit.to_owned()],
                LISTING_LIMIT,
            )
            .await?
            .require_success()?;
        if listing.stdout_truncated {
            return Err(unreadable("it holds too many files"));
        }
        let mut entries = listing
            .stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let entry = String::from_utf8_lossy(entry).into_owned();
                let (facts, name) = entry.split_once('\t')?;
                let ["100644", "blob", _, size] = facts.split_whitespace().collect::<Vec<_>>()[..]
                else {
                    return None;
                };
                let index = name
                    .strip_prefix(FILES_FOLDER)
                    .map_or(Some(0), |index| index.parse::<usize>().ok()?.checked_add(1))?;
                Some((index, name.to_owned(), size.parse::<u64>().ok()?))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| unreadable("it holds a file crewdeck does not know"))?;
        entries.sort_unstable();
        Ok(entries
            .into_iter()
            .map(|(_, name, size)| (name, size))
            .collect())
    }

    pub async fn read_moved_file(&self, commit: &str, index: usize) -> Result<Vec<u8>> {
        self.moved_blob(commit, &moved_file(index)).await
    }

    async fn moved_blob(&self, commit: &str, name: &str) -> Result<Vec<u8>> {
        let output = self
            .run(
                &self.repo,
                argv!["cat-file", "blob", format!("{commit}:{name}")],
            )
            .await?;
        Ok(output.stdout)
    }

    pub async fn keep_arrived(
        &self,
        task_id: TaskId,
        base: &str,
        fork: &str,
        head: &str,
        start: &str,
    ) -> Result<()> {
        self.validate_base_name(base).await?;
        if self.commit_of(&self.base_ref(base).await?).await?.is_none() {
            return Err(Error::MovedTaskBaseMissing {
                base: base.to_owned(),
            });
        }
        let holds_together = start == head || {
            let (parents, subject) = self.parents_and_subject(start).await?;
            parents == [head] && subject == SNAPSHOT_MESSAGE
        };
        if !holds_together || !self.is_ancestor(&self.repo, fork, head).await? {
            return Err(unreadable("its commits do not fit together"));
        }
        if !self.base_contains(base, fork).await? {
            return Err(Error::BaseBehindMovedTask {
                base: base.to_owned(),
            });
        }
        self.keep(task_id, start).await?;
        Ok(())
    }

    pub async fn claim_move(&self, task_id: TaskId, commit: &str) -> Result<Claim> {
        let claimed = format!("{CLAIMED_PREFIX}{task_id}");
        let marker = {
            let _writing = self.lock_writes().await?;
            let marker = match self.commit_of(&claimed).await? {
                Some(marker) if self.marks_opening_of(&marker, commit).await? => marker,
                _ => self.write_marker(commit).await?,
            };
            for (reference, target) in [
                (format!("{OPENING_PREFIX}{task_id}"), commit),
                (claimed, marker.as_str()),
            ] {
                self.run(
                    &self.repo,
                    argv!["update-ref", reference, target.to_owned()],
                )
                .await?;
            }
            marker
        };
        let Err(error) = self.replace_moved(task_id, commit, &marker).await else {
            return Ok(Claim::Ours);
        };
        match self.moved_tip(task_id).await? {
            Some(tip) if tip == marker => Ok(Claim::Ours),
            Some(tip) if tip == commit => Err(error),
            _ => Ok(Claim::Taken),
        }
    }

    async fn write_marker(&self, opened: &str) -> Result<String> {
        let content = format!("{}\n{}\n", fingerprint(opened), TaskId::new());
        let tree = self
            .write_files(&[(MARKER_FILE.to_owned(), content.as_bytes())])
            .await?;
        self.commit_tree(&self.repo, tree, &[], MARKER_MESSAGE)
            .await
    }

    async fn is_marker(&self, tip: &str) -> Result<bool> {
        let output = self
            .execute(
                &self.repo,
                argv!["cat-file", "-e", format!("{tip}:{MARKER_FILE}")],
            )
            .await?;
        Ok(output.status.success())
    }

    async fn marks_opening_of(&self, marker: &str, commit: &str) -> Result<bool> {
        let shown = self
            .execute_limited(
                &self.repo,
                argv!["cat-file", "blob", format!("{marker}:{MARKER_FILE}")],
                MARKER_LIMIT,
            )
            .await?;
        if !shown.status.success()
            && let Some(detail) = shown.missing_data()
        {
            return Err(Error::GitDataMissing { detail });
        }
        let opened = String::from_utf8_lossy(&shown.stdout);
        Ok(shown.status.success() && opened.lines().next() == Some(fingerprint(commit).as_str()))
    }

    async fn tree_of(&self, commit: &str) -> Result<String> {
        self.rev_parse(&self.repo, &format!("{commit}^{{tree}}"))
            .await
    }

    async fn write_files(&self, files: &[(String, &[u8])]) -> Result<String> {
        std::fs::create_dir_all(&self.worktrees)?;
        let temporary = tempfile::Builder::new()
            .prefix("crewdeck-move-")
            .tempdir_in(&self.worktrees)?;
        let content_file = temporary.path().join("content");
        let index = temporary.path().join("index");
        let environment = [("GIT_INDEX_FILE", index.as_os_str())];
        for (name, content) in files {
            std::fs::write(&content_file, content)?;
            let blob = self.write_blob(&content_file).await?;
            self.run_with_env(
                &self.repo,
                argv![
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    format!("100644,{blob},{name}"),
                ],
                &environment,
            )
            .await?;
        }
        stdout_line(
            self.run_with_env(&self.repo, argv!["write-tree"], &environment)
                .await?,
        )
    }

    async fn write_blob(&self, content: &Path) -> Result<String> {
        stdout_line(
            self.run_with_input(
                &self.repo,
                argv!["hash-object", "-w", "--stdin"],
                content,
                &[],
            )
            .await?,
        )
    }
}

fn fingerprint(commit: &str) -> String {
    Sha256::digest(commit.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn not_on_origin(tip: &str) -> Vec<OsString> {
    argv![
        tip.to_owned(),
        "--not",
        format!("--glob={REMOTE_HEADS_PREFIX}*"),
        "--",
    ]
}

fn moved_file(index: usize) -> String {
    format!("{FILES_FOLDER}{index}")
}

fn unreadable(reason: &str) -> Error {
    Error::MovedTaskUnreadable {
        reason: reason.to_owned(),
    }
}

fn fields(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

fn names(bytes: &[u8]) -> Vec<String> {
    let mut names = fields(bytes)
        .map(|name| git_path(name).to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    names
}
