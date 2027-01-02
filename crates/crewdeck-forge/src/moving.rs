mod direct;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

pub use direct::DirectLook;

use crewdeck_git::{Claim, Delivery, DiscardUncommitted, Git, MovingWork};
use crewdeck_store::{AttachmentFile, NewMovedTask, check_attachment};
use crewdeck_types::{
    AgentSession, AgentSessionId, CardPurpose, FileLeftOut, InboxMessage, InboxMessageBody,
    MovePreview, MoveResult, MoveStart, MoveTarget, MoveView, MovedAnswer, MovedFile, MovedHere,
    MovedTask, MovedTasks, MovedTasksProblem, Project, ProjectId, RepoVisibility, SavedStart,
    SessionRole, TASK_MAX_BYTES, Task, TaskEventKind, TaskId, TaskState, ThroughGithub,
    WorkerLocation, attachment_name, builder_session, crash_point, moved_here, unsettled_move,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::card::{escape_html, latest_pull_request};
use crate::host::HostWords;
use crate::text::{has_private_key, has_token, shorten, without_private_text};
use crate::{Error, Forge, Result, TaskState as TaskFacts, lock_departure};

const FORMAT: u32 = 1;
const DETAILS_LIMIT: usize = 1_000_000;
const FILE_LIMIT: usize = 64;
const TITLE_LIMIT: usize = 500;
const KEY_LIMIT: usize = 40;
const NAMED_FILES: usize = 5;
const REPORT_LIMIT: usize = 8_000;
const CUT_START: &str = "...(start of this message cut)\n";
const LINE_PART: u64 = 1024 * 1024;
const PART_OVERLAP: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveStep {
    Locked { found: String },
    AlreadySent,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    format: u32,
    key: String,
    title: String,
    brief: String,
    report: Option<String>,
    answers: Vec<MovedAnswer>,
    base: String,
    fork: String,
    head: String,
    tree: String,
    repo: String,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct DetailsFormat {
    format: u32,
}

struct Carried {
    report: Option<String>,
    answers: Vec<MovedAnswer>,
    files: Vec<(MovedFile, Vec<u8>)>,
    left_out: Vec<FileLeftOut>,
}

struct Built {
    preview: MovePreview,
    fork: String,
    start: MoveStart,
}

enum Way {
    Github {
        repo: String,
    },
    Computer {
        origin: String,
        to: Option<MoveTarget>,
    },
}

impl Way {
    async fn of(git: &Git, to: Option<&MoveTarget>) -> Result<Self> {
        match to {
            Some(to) => Self::to_computer(git, Some(to.clone())).await,
            None => Ok(Self::Github {
                repo: github_repo(git).await?,
            }),
        }
    }
}

struct Destination {
    repo: String,
    computer: Option<String>,
    receipt: String,
}

struct Arrived {
    commit: String,
    start: String,
    sent_at_ms: i64,
    details: Details,
    file_sizes: Vec<u64>,
}

impl Arrived {
    fn version(&self, from_task_id: TaskId) -> MovedHere {
        let details = &self.details;
        MovedHere {
            saved: SavedStart {
                from_task_id,
                base: details.base.clone(),
                head: details.head.clone(),
                start: self.start.clone(),
            },
            key: details.key.clone(),
            report: details.report.clone(),
            answers: details.answers.clone(),
            carried_as: None,
        }
    }
}

impl Forge {
    pub async fn move_view(&self, task_id: TaskId) -> Result<MoveView> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let repo = github_repo(&git).await?;
        if self.earlier_move_arrived(&state, &git).await? {
            return Ok(MoveView::Sent { repo });
        }
        let built = self.build_move(&state, &git, Way::Github { repo }).await?;
        Ok(MoveView::Ready {
            preview: Box::new(built.preview),
        })
    }

    pub async fn lock_for_move(&self, task_id: TaskId, confirmed: bool) -> Result<MoveStep> {
        let _departing = lock_departure(task_id).await;
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let repo = github_repo(&git).await?;
        if self.earlier_move_arrived(&state, &git).await? {
            return Ok(MoveStep::AlreadySent);
        }
        if !confirmed {
            return Err(Error::MoveChanged);
        }
        self.store.before_leaving().await?;
        let built = self.build_move(&state, &git, Way::Github { repo }).await?;
        self.store.writer().start_move(task_id, built.start).await?;
        crash_point("forge.move.after-lock");
        Ok(MoveStep::Locked {
            found: built.preview.version,
        })
    }

    async fn earlier_move_arrived(&self, state: &TaskFacts, git: &Git) -> Result<bool> {
        let Some(start) = unsettled_move(&state.events) else {
            return Ok(false);
        };
        let task_id = state.task.id;
        if let Some(to) = &start.to {
            return Err(Error::MoveRefused(format!(
                "this task is on its way to {}; finish that move first, in the crewdeck window where it was started",
                to.name
            )));
        }
        match git
            .delivery(task_id, &start.commit)
            .await
            .map_err(Error::from_origin)?
        {
            Delivery::Arrived => Ok(true),
            Delivery::Missing => {
                self.unlock_move(task_id, "the earlier attempt never reached GitHub")
                    .await?;
                Ok(false)
            }
            Delivery::OtherVersion => Err(self.refuse_other_version(task_id).await?),
        }
    }

    async fn refuse_other_version(&self, task_id: TaskId) -> Result<Error> {
        self.unlock_move(task_id, "GitHub already holds an earlier version of it")
            .await?;
        Ok(Error::MoveRefused(format!(
            "GitHub already holds an earlier version of this task, from a move that did not finish, so this version was not sent and the task stays open here. Another computer may have opened the earlier version, so look there first. To send this version instead, run `git push origin --delete {}` in the project folder and move the task again",
            Git::moved_ref(task_id)
        )))
    }

    pub async fn unlock_move(&self, task_id: TaskId, reason: &str) -> Result<()> {
        self.store.writer().stop_move(task_id, reason).await?;
        Ok(())
    }

    pub async fn send_move(
        &self,
        task_id: TaskId,
        step: MoveStep,
        version: Option<&str>,
    ) -> Result<MoveResult> {
        if let MoveStep::Locked { found } = step {
            if let Some(built) = self.changed_since(task_id, &found, version).await? {
                return Ok(MoveResult::Changed {
                    preview: Box::new(built.preview),
                });
            }
            self.push_move(task_id).await?;
        }
        crash_point("forge.move.after-push");
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let repo = github_repo(&git).await?;
        let receipt = format!(
            "This task is waiting on GitHub, in {}. On the other computer, open the task board and press Moved tasks.",
            escape_html(&repo)
        );
        let destination = Destination {
            repo,
            computer: None,
            receipt,
        };
        let task = self.close_moved(&state, &git, destination).await?;
        Ok(MoveResult::Moved {
            task: Box::new(task),
        })
    }

    async fn changed_since(
        &self,
        task_id: TaskId,
        found: &str,
        version: Option<&str>,
    ) -> Result<Option<Built>> {
        let looked = self.look_again(task_id, found, version).await;
        let reason = match &looked {
            Ok(None) => return looked,
            Ok(Some(_)) => "the work changed after the last look at it",
            Err(_) => "the work could not be checked again",
        };
        self.unlock_move(task_id, reason).await?;
        looked
    }

    async fn close_moved(
        &self,
        state: &TaskFacts,
        git: &Git,
        destination: Destination,
    ) -> Result<Task> {
        let task_id = state.task.id;
        let start = unsettled_move(&state.events)
            .cloned()
            .ok_or(Error::MoveChanged)?;
        let kept_ref = Git::kept_ref(task_id);
        let left_behind = match git
            .discard_task(task_id, &start.head, DiscardUncommitted::Yes)
            .await
        {
            Ok(_) => None,
            Err(error) => {
                git.keep(task_id, &start.start).await?;
                let gone = matches!(
                    git.open_worktree(task_id).await,
                    Err(crewdeck_git::Error::NotFound(_))
                );
                (!gone).then(|| error.to_string())
            }
        };
        let project_id = state.project.id;
        let mut shared = self
            .read_store(move |reader| reader.open_merge_batches(project_id))
            .await?;
        shared.retain(|batch| batch.joins(task_id));
        let Destination {
            repo,
            computer,
            receipt,
        } = destination;
        let body = moved_receipt(&receipt, &kept_ref, left_behind.as_deref());
        let task = self
            .store
            .writer()
            .record_moved_away(
                task_id,
                repo,
                kept_ref,
                computer,
                format!("Moved: {}", state.task.title),
                body,
            )
            .await?;
        for batch in shared {
            if let Err(error) = git.release_batch(&batch.change.head).await {
                tracing::warn!(%error, batch_id = %batch.id, "the ref of a merge batch with a moved task could not be removed");
            }
        }
        Ok(task)
    }

    async fn look_again(
        &self,
        task_id: TaskId,
        found: &str,
        version: Option<&str>,
    ) -> Result<Option<Built>> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let to = unsettled_move(&state.events).and_then(|start| start.to.as_ref());
        let way = Way::of(&git, to).await?;
        let built = self.build_move(&state, &git, way).await?;
        if version != Some(built.preview.version.as_str()) {
            return Ok(Some(built));
        }
        if found != built.preview.version {
            self.store.writer().start_move(task_id, built.start).await?;
        }
        Ok(None)
    }

    async fn push_move(&self, task_id: TaskId) -> Result<()> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let start = unsettled_move(&state.events).ok_or(Error::MoveChanged)?;
        self.store.before_leaving().await?;
        let Err(error) = git.push_move(task_id, &start.commit).await else {
            return Ok(());
        };
        let error = Error::from_origin(error);
        match git.delivery(task_id, &start.commit).await {
            Ok(Delivery::Arrived) => Ok(()),
            Ok(Delivery::OtherVersion) => Err(self.refuse_other_version(task_id).await?),
            Ok(Delivery::Missing) => {
                self.unlock_move(task_id, "GitHub did not take the task")
                    .await?;
                Err(error)
            }
            Err(_) => Err(Error::MoveUnclear(Box::new(error))),
        }
    }

    async fn build_move(&self, state: &TaskFacts, git: &Git, way: Way) -> Result<Built> {
        let task = &state.task;
        let key = state.project.task_key(task.number);
        let task_id = task.id;
        let (sessions, messages) = self
            .read_store(move |reader| {
                Ok(reader
                    .task_record(task_id)?
                    .map(|record| (record.sessions, record.messages))
                    .unwrap_or_default())
            })
            .await?;
        if let Some(reason) = refusal(state, &sessions) {
            return Err(Error::MoveRefused(format!("{key} cannot move: {reason}")));
        }
        let (repo, github, to, words) = match way {
            Way::Github { repo } => {
                let github = self.through_github(git, task_id, &key, &repo).await?;
                (repo, Some(github), None, HostWords::GITHUB)
            }
            Way::Computer { origin, to } => (origin, None, to, direct::ORIGIN),
        };
        let work = git
            .moving_work(task_id)
            .await
            .map_err(|error| match error {
                crewdeck_git::Error::NotFound(_) => Error::MoveRefused(format!(
                    "{key} cannot move: no crewmate has started on it yet, so there is no work to send"
                )),
                error => Error::from_origin_on(error, words),
            })?;
        refuse_secrets(&key, git, &work).await?;
        if github.is_none() {
            direct::refuse_lfs_files(&key, git, &work).await?;
        }
        let carried = self.carried(state, &sessions, &messages).await?;
        let details = Details {
            format: FORMAT,
            title: one_line(&without_private_text(&task.title)),
            brief: without_private_text(&task.brief),
            report: carried.report,
            answers: carried.answers,
            base: work.base.clone(),
            fork: work.fork.clone(),
            head: work.head.clone(),
            tree: work.tree.clone(),
            repo,
            files: carried
                .files
                .iter()
                .map(|(file, _)| file.name.clone())
                .collect(),
            key,
        };
        let text = serde_json::to_vec_pretty(&details)
            .map_err(|error| Error::MalformedOutput(format!("moved task JSON: {error}")))?;
        if text.len() > DETAILS_LIMIT {
            return Err(Error::MoveRefused(format!(
                "{} cannot move: its brief, report and answers are too long together",
                details.key
            )));
        }
        let (attachments, contents): (Vec<_>, Vec<_>) = carried.files.into_iter().unzip();
        let written = git.write_move(&work.start, &text, &contents).await?;
        Ok(Built {
            fork: work.fork,
            start: MoveStart {
                base: work.base.clone(),
                head: work.head.clone(),
                start: work.start.clone(),
                commit: written.commit,
                to,
            },
            preview: MovePreview {
                version: written.tree,
                github,
                base: work.base,
                title: details.title,
                brief: details.brief,
                report: details.report,
                answers: details.answers,
                commits: work
                    .commits
                    .into_iter()
                    .map(|commit| commit.message)
                    .collect(),
                earlier_files: work
                    .pushed_files
                    .into_iter()
                    .filter(|name| work.files.binary_search(name).is_err())
                    .collect(),
                files: work.files,
                unfinished: work.start != work.head,
                attachments,
                left_out: carried.left_out,
                ignored_files: work.ignored_files,
            },
        })
    }

    async fn through_github(
        &self,
        git: &Git,
        task_id: TaskId,
        key: &str,
        repo: &str,
    ) -> Result<ThroughGithub> {
        let repository = self.gh.repository(git.repo(), repo).await.ok();
        if repository
            .as_ref()
            .is_some_and(|repository| repository.read_only)
        {
            return Err(Error::MoveRefused(format!(
                "{key} cannot move: your GitHub account may not push to {repo}"
            )));
        }
        Ok(ThroughGithub {
            repo: repo.to_owned(),
            visibility: repository.map_or(RepoVisibility::Unknown, |found| found.visibility),
            reference: Git::moved_ref(task_id),
        })
    }

    async fn carried(
        &self,
        state: &TaskFacts,
        sessions: &[AgentSession],
        messages: &[InboxMessage],
    ) -> Result<Carried> {
        let earlier = moved_here(&state.events);
        let cards = state
            .cards
            .iter()
            .filter(|card| card.purpose == CardPurpose::Decision)
            .map(|card| (card.id, card))
            .collect::<HashMap<_, _>>();
        let mut answers = earlier.map_or_else(Vec::new, |moved| moved.answers.clone());
        for event in &state.events {
            if let TaskEventKind::DecisionAnswered {
                card_id,
                label,
                note,
                ..
            } = &event.kind
                && let Some(card) = cards.get(card_id)
            {
                answers.push(MovedAnswer {
                    question: without_private_text(&card.title),
                    answer: without_private_text(label),
                    note: note.as_deref().map(without_private_text),
                });
            }
        }
        let report = last_report(
            sessions,
            messages,
            earlier.and_then(|moved| moved.report.as_deref()),
        );
        let (files, left_out) = self.carried_files(state.task.id).await?;
        Ok(Carried {
            report,
            answers,
            files,
            left_out,
        })
    }

    async fn carried_files(
        &self,
        task_id: TaskId,
    ) -> Result<(Vec<(MovedFile, Vec<u8>)>, Vec<FileLeftOut>)> {
        let stored = self
            .read_store(move |reader| {
                reader
                    .task_attachments(task_id)?
                    .into_iter()
                    .map(|file| Ok((reader.attachment_content(file.id)?, file)))
                    .collect::<crewdeck_store::Result<Vec<_>>>()
            })
            .await?;
        let mut files = Vec::new();
        let mut left_out = Vec::new();
        for (content, file) in stored {
            let reason = match &content {
                None => Some("crewdeck no longer has its content"),
                Some(_) if crewdeck_git::is_secret_file_name(Path::new(&file.name)) => {
                    Some("its name suggests that it holds secrets")
                }
                Some(content) if !file.media_type.is_picture() && holds_token(content) => {
                    Some("it seems to hold a key or token")
                }
                Some(_) if files.len() == FILE_LIMIT => Some("the task has too many files"),
                Some(_) => None,
            };
            let name = without_private_text(&file.name);
            match (reason, content) {
                (Some(reason), _) => left_out.push(FileLeftOut {
                    name,
                    reason: reason.to_owned(),
                }),
                (None, Some(content)) => files.push((
                    MovedFile {
                        name,
                        size_bytes: file.size_bytes,
                    },
                    content,
                )),
                (None, None) => {}
            }
        }
        Ok((files, left_out))
    }

    pub async fn moved_tasks(&self) -> Result<MovedTasks> {
        let projects = self.read_store(|reader| reader.projects()).await?;
        let mut asked = JoinSet::new();
        for (position, project) in projects.into_iter().enumerate() {
            let forge = self.clone();
            asked.spawn(async move { (position, forge.moved_tasks_of(&project).await) });
        }
        let mut answers = Vec::new();
        while let Some(answer) = asked.join_next().await {
            answers.push(answer?);
        }
        answers.sort_unstable_by_key(|(position, _)| *position);
        let mut all = MovedTasks::default();
        for (_, found) in answers {
            all.tasks.extend(found.tasks);
            all.problems.extend(found.problems);
        }
        Ok(all)
    }

    async fn moved_tasks_of(&self, project: &Project) -> MovedTasks {
        let mut found = MovedTasks::default();
        let mut problem = |message: String| {
            found.problems.push(MovedTasksProblem {
                project_id: project.id,
                message,
            });
        };
        let git = self.git(project);
        let repo = match git.moving_repo_id().await {
            Ok(repo) => repo,
            Err(
                crewdeck_git::Error::NoOriginRemote | crewdeck_git::Error::UnsupportedOrigin { .. },
            ) => return found,
            Err(error) => {
                problem(error.to_string());
                return found;
            }
        };
        let arrived = match git.arrived_tasks().await {
            Ok(arrived) => arrived,
            Err(error) => {
                problem(Error::from_origin(error).to_string());
                return found;
            }
        };
        let mut tasks = Vec::new();
        for task in arrived {
            let arrived = match read_arrived(&git, task.commit).await {
                Ok(arrived) => arrived,
                Err(error) => {
                    problem(error.to_string());
                    continue;
                }
            };
            let version = arrived.version(task.id);
            match self
                .read_store(move |reader| reader.task_opened_from(&version))
                .await
            {
                Ok(None) => tasks.push(shown(project.id, &repo, task.id, arrived)),
                Ok(Some(_)) => {}
                Err(error) => problem(error.to_string()),
            }
        }
        tasks.sort_by_key(|task| std::cmp::Reverse(task.sent_at_ms));
        found.tasks = tasks;
        found
    }

    pub async fn open_moved(&self, project_id: ProjectId, id: TaskId) -> Result<(Task, bool)> {
        let git = self.git(&self.project(project_id).await?);
        github_repo(&git).await?;
        let commit = git
            .arrived_tasks()
            .await
            .map_err(Error::from_origin)?
            .into_iter()
            .find(|task| task.id == id)
            .map(|task| task.commit)
            .ok_or_else(already_taken)?;
        let arrived = read_arrived(&git, commit).await?;
        let moved = arrived.version(id);
        let version = moved.clone();
        if let Some(task) = self
            .read_store(move |reader| reader.task_opened_from(&version))
            .await?
        {
            return Ok((task, false));
        }
        let files = arrived_files(&git, &arrived).await?;
        let Arrived {
            commit,
            start,
            details,
            ..
        } = arrived;
        self.store.before_leaving().await?;
        git.keep_arrived(id, &details.base, &details.fork, &details.head, &start)
            .await?;
        if git
            .claim_move(id, &commit)
            .await
            .map_err(Error::from_origin)?
            == Claim::Taken
        {
            return Err(already_taken());
        }
        crash_point("forge.open-moved.after-claim");
        let opened = self
            .store
            .writer()
            .open_moved_task(NewMovedTask {
                project_id,
                title: details.title,
                brief: details.brief,
                moved,
                files,
            })
            .await?;
        Ok(opened)
    }

    async fn project(&self, project_id: ProjectId) -> Result<Project> {
        self.read_store(move |reader| {
            reader
                .project(project_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                })
        })
        .await
    }
}

fn already_taken() -> Error {
    Error::MoveRefused(
        "this task is no longer waiting on GitHub; another computer opened it, or it was deleted there"
            .to_owned(),
    )
}

async fn github_repo(git: &Git) -> Result<String> {
    git.moving_repo_id().await.map_err(|error| match error {
        crewdeck_git::Error::NoOriginRemote | crewdeck_git::Error::UnsupportedOrigin { .. } => {
            Error::MoveRefused(
                "tasks move through GitHub, and this project's origin remote is not a repository on github.com"
                    .to_owned(),
            )
        }
        error @ crewdeck_git::Error::OriginPushesElsewhere { .. } => {
            Error::MoveRefused(error.to_string())
        }
        error => Error::Worktree(error),
    })
}

fn refusal(state: &TaskFacts, sessions: &[AgentSession]) -> Option<String> {
    if matches!(
        state.task.state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    ) {
        return Some(format!("it is already {}", state.task.state));
    }
    if let Some(record) = latest_pull_request(&state.events) {
        return Some(format!(
            "it already has the pull request {}; finish it there",
            record.url
        ));
    }
    builder_session(sessions)
        .is_some_and(|builder| builder.worker_location == WorkerLocation::Cloud)
        .then(|| {
            "its crewmate runs in Devin's cloud, so it does not depend on this computer".to_owned()
        })
}

async fn refuse_secrets(key: &str, git: &Git, work: &MovingWork) -> Result<()> {
    let mut found = work
        .pushed_files
        .iter()
        .filter(|name| crewdeck_git::is_secret_file_name(Path::new(name)))
        .cloned()
        .collect::<Vec<_>>();
    let patch = git.moving_patch(&work.start).await?;
    let with_tokens = tokio::task::spawn_blocking(move || files_with_tokens(patch))
        .await?
        .map_err(crewdeck_git::Error::from)?;
    found.extend(with_tokens);
    found.sort_unstable();
    found.dedup();
    if !found.is_empty() {
        return Err(Error::MoveRefused(format!(
            "{key} cannot move: crewdeck never sends secrets along with a task, and these files of its commits or unfinished edits look like they hold one: {}. Nothing was sent; have the crewmate take them out of the work and its commits, or finish the task on this computer",
            first_names(found)
        )));
    }
    let messages = work
        .commits
        .iter()
        .filter(|commit| holds_token(commit.message.as_bytes()))
        .map(|commit| commit.id.clone())
        .collect::<Vec<_>>();
    if !messages.is_empty() {
        return Err(Error::MoveRefused(format!(
            "{key} cannot move: crewdeck never sends secrets along with a task, and the messages of these commits look like they hold one: {}. Nothing was sent; have the crewmate write those commits again without it, or finish the task on this computer",
            first_names(messages)
        )));
    }
    Ok(())
}

fn first_names(mut found: Vec<String>) -> String {
    let more = found.len().saturating_sub(NAMED_FILES);
    found.truncate(NAMED_FILES);
    let more = if more == 0 {
        String::new()
    } else {
        format!(" and {more} more")
    };
    format!("{}{more}", found.join(", "))
}

fn files_with_tokens(patch: impl Read) -> std::io::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut commit = String::new();
    let mut parents = 1;
    let mut parents_without = HashMap::new();
    let mut file = String::new();
    let mut in_hunk = false;
    let mut counted = false;
    let mut adds = false;
    let mut starts_line = true;
    let mut kept = Vec::new();
    let mut reader = BufReader::new(patch);
    loop {
        let mut part = std::mem::take(&mut kept);
        if Read::take(&mut reader, LINE_PART).read_until(b'\n', &mut part)? == 0 {
            return Ok(found);
        }
        let ends_line = part.ends_with(b"\n");
        let text = String::from_utf8_lossy(&part);
        let line = text.trim_end();
        if starts_line {
            adds = in_hunk && !counted && line.starts_with('+');
            if let Some(ids) = line.strip_prefix("commit ") {
                in_hunk = false;
                if ids != commit {
                    ids.clone_into(&mut commit);
                    parents = ids.split(' ').skip(1).count().max(1);
                    parents_without.clear();
                }
            } else if line.starts_with("diff --") {
                in_hunk = false;
                counted = false;
            } else if line.starts_with("@@") {
                in_hunk = true;
            } else if !in_hunk && let Some(name) = line.strip_prefix("+++ ") {
                let name = name.trim_matches('"');
                file = name.strip_prefix("b/").unwrap_or(name).to_owned();
            }
        }
        if adds && holds_secret(line) {
            adds = false;
            counted = true;
            let without = parents_without.entry(file.clone()).or_insert(0);
            *without += 1;
            if *without == parents && !found.contains(&file) {
                found.push(file.clone());
            }
        }
        starts_line = ends_line;
        if !ends_line {
            kept = part.split_off(part.len().saturating_sub(PART_OVERLAP));
        }
    }
}

fn holds_token(content: &[u8]) -> bool {
    holds_secret(&String::from_utf8_lossy(content))
}

fn holds_secret(text: &str) -> bool {
    text.split_whitespace().any(has_token) || has_private_key(text)
}

fn last_report(
    sessions: &[AgentSession],
    messages: &[InboxMessage],
    earlier: Option<&str>,
) -> Option<String> {
    let from_builder = |id: AgentSessionId| {
        sessions
            .iter()
            .any(|session| session.id == id && session.role == SessionRole::Builder)
    };
    let mut status = None;
    let mut later = None;
    for message in messages {
        match &message.body {
            InboxMessageBody::StatusReported {
                session_id, reason, ..
            } if from_builder(*session_id) => {
                status = Some(reason.as_str());
                later = None;
            }
            InboxMessageBody::CrewReport { session_id, report } if from_builder(*session_id) => {
                later = Some(report.as_str());
            }
            _ => {}
        }
    }
    let first = status
        .map(|text| ("Last status report", text))
        .or_else(|| earlier.map(|text| ("Report from an earlier computer", text)))
        .map(|(name, text)| (name, without_private_text(text)));
    let later = later.map(without_private_text);
    match (first, later) {
        (Some((name, first)), Some(later)) if first.trim() != later.trim() => {
            let first = shorten(&first, REPORT_LIMIT / 2);
            let start = format!("{name}:\n{first}\n\nLater message:\n");
            let room = REPORT_LIMIT - start.chars().count();
            Some(format!("{start}{}", end_of(&later, room)))
        }
        (first, later) => first.map(|(_, text)| text).or(later),
    }
}

fn end_of(text: &str, limit: usize) -> String {
    let length = text.chars().count();
    if length <= limit {
        return text.to_owned();
    }
    let skipped = length + CUT_START.chars().count() - limit;
    CUT_START
        .chars()
        .chain(text.chars().skip(skipped))
        .collect()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

async fn read_arrived(git: &Git, commit: String) -> Result<Arrived> {
    let content = git.read_move(&commit, DETAILS_LIMIT).await?;
    let details = parse_details(&content.details, content.file_sizes.len())?;
    let total = content.file_sizes.iter().sum::<u64>();
    if usize::try_from(total).map_or(true, |total| total > TASK_MAX_BYTES) {
        return Err(unreadable("its files are too large"));
    }
    Ok(Arrived {
        commit,
        start: content.start,
        sent_at_ms: content.sent_at_ms,
        details,
        file_sizes: content.file_sizes,
    })
}

fn parse_details(text: &[u8], files: usize) -> Result<Details> {
    let format: DetailsFormat = serde_json::from_slice(text)
        .map_err(|error| unreadable(&format!("its description is damaged: {error}")))?;
    if format.format > FORMAT {
        return Err(unreadable(
            "it comes from a newer crewdeck; update crewdeck on this computer",
        ));
    }
    let details: Details = serde_json::from_slice(text)
        .map_err(|error| unreadable(&format!("its description is damaged: {error}")))?;
    let is_commit =
        |id: &str| matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let fits = |text: &str, limit: usize| {
        !text.trim().is_empty()
            && text.chars().count() <= limit
            && !text.chars().any(char::is_control)
    };
    if !is_commit(&details.fork)
        || !is_commit(&details.head)
        || !fits(&details.key, KEY_LIMIT)
        || details.files.len() != files
        || files > FILE_LIMIT
    {
        return Err(unreadable("its description does not fit its content"));
    }
    if !fits(&details.title, TITLE_LIMIT) {
        return Err(unreadable("its title is empty or too long"));
    }
    Ok(details)
}

async fn arrived_files(git: &Git, arrived: &Arrived) -> Result<Vec<AttachmentFile>> {
    let mut files = Vec::new();
    for (index, name) in arrived.details.files.iter().enumerate() {
        let content = git.read_moved_file(&arrived.commit, index).await?;
        check_attachment(name, &content).map_err(crewdeck_store::Error::from)?;
        files.push(AttachmentFile {
            name: name.clone(),
            content,
        });
    }
    Ok(files)
}

fn unreadable(reason: &str) -> Error {
    Error::Worktree(crewdeck_git::Error::MovedTaskUnreadable {
        reason: reason.to_owned(),
    })
}

fn shown(project_id: ProjectId, repo: &str, id: TaskId, arrived: Arrived) -> MovedTask {
    let details = arrived.details;
    MovedTask {
        id,
        project_id,
        repo: repo.to_owned(),
        base: details.base,
        sent_at_ms: arrived.sent_at_ms,
        key: details.key,
        title: details.title,
        brief: details.brief,
        report: details.report,
        answers: details.answers,
        unfinished: arrived.start != details.head,
        attachments: details
            .files
            .iter()
            .zip(arrived.file_sizes)
            .map(|(name, size)| MovedFile {
                name: attachment_name(name),
                size_bytes: i64::try_from(size).unwrap_or(i64::MAX),
            })
            .collect(),
    }
}

fn moved_receipt(receipt: &str, kept_ref: &str, left_behind: Option<&str>) -> String {
    let mut body = format!(
        "<p>{receipt}</p><p>The work is also kept here at <code>{}</code>.</p>",
        escape_html(kept_ref)
    );
    if let Some(problem) = left_behind {
        body.push_str(&format!(
            "<p>The task folder on this computer could not be removed: {}</p>",
            escape_html(problem)
        ));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::{files_with_tokens, parse_details};

    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

    #[test]
    fn only_added_lines_with_a_token_name_their_file() {
        let patch = format!(
            "commit c p\ndiff --git a/added.txt b/added.txt\n--- /dev/null\n+++ b/added.txt\n@@ -0,0 +1 @@\n+key={TOKEN}\n\
             diff --git a/removed.txt b/removed.txt\n--- a/removed.txt\n+++ b/removed.txt\n@@ -1 +0,0 @@\n-{TOKEN}\n"
        );

        assert_eq!(files_with_tokens(patch.as_bytes()).unwrap(), ["added.txt"]);
    }

    #[test]
    fn a_merge_names_only_files_with_a_token_that_no_parent_had() {
        let side = |file: &str, lines: &str| {
            format!(
                "commit m p1 p2\ndiff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n{lines}"
            )
        };
        let twice = format!("@@ -1 +1 @@\n+{TOKEN}\n@@ -9 +9 @@\n+{TOKEN}\n");
        let from_one_parent = side("known.txt", &twice) + &side("known.txt", "@@ -3 +3 @@\n+x\n");
        let new = side("new.txt", &twice) + &side("new.txt", &twice);

        assert_eq!(
            files_with_tokens(from_one_parent.as_bytes()).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(files_with_tokens(new.as_bytes()).unwrap(), ["new.txt"]);
    }

    #[test]
    fn a_token_deep_in_a_very_long_line_is_found() {
        let patch = format!(
            "diff --git a/long.txt b/long.txt\n+++ b/long.txt\n@@ -0,0 +1 @@\n+{} {TOKEN}\n",
            "x ".repeat(1024 * 1024)
        );

        assert_eq!(files_with_tokens(patch.as_bytes()).unwrap(), ["long.txt"]);
    }

    #[test]
    fn a_token_across_two_parts_of_a_long_line_is_found() {
        let start = "+".len() + "key ".len();
        let filler = "x ".repeat((1024 * 1024 - start - 10) / 2);
        let patch = format!(
            "diff --git a/long.txt b/long.txt\n+++ b/long.txt\n@@ -0,0 +1 @@\n+key {filler}{TOKEN}\n"
        );

        assert_eq!(files_with_tokens(patch.as_bytes()).unwrap(), ["long.txt"]);
    }

    fn details(change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut details = serde_json::json!({
            "format": 1, "key": "DE-1", "title": "Fix", "brief": "brief", "report": null,
            "answers": [], "base": "main", "fork": "a".repeat(40), "head": "b".repeat(40),
            "tree": "c".repeat(40), "repo": "acme/demo", "files": ["notes.txt"],
        });
        change(&mut details);
        serde_json::to_vec(&details).unwrap()
    }

    #[test]
    fn a_moved_task_that_breaks_the_format_is_refused() {
        assert!(parse_details(&details(|_| {}), 1).is_ok());
        for (name, broken) in [
            ("not json", b"nonsense".to_vec()),
            ("no title", details(|d| d["title"] = " ".into())),
            ("two lines", details(|d| d["title"] = "a\nb".into())),
            (
                "long title",
                details(|d| d["title"] = "a".repeat(501).into()),
            ),
            ("long key", details(|d| d["key"] = "a".repeat(41).into())),
            ("head", details(|d| d["head"] = "--upload-pack=x".into())),
            ("fork", details(|d| d["fork"] = "main".into())),
            ("files", details(|d| d["files"] = serde_json::json!([]))),
        ] {
            assert!(parse_details(&broken, 1).is_err(), "{name}");
        }
        let newer = parse_details(&details(|d| d["format"] = 2.into()), 1).unwrap_err();
        assert!(newer.to_string().contains("update crewdeck"), "{newer}");
    }
}
