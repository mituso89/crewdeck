mod card;
mod error;
mod gh;
mod pr;
mod process;
mod text;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_git::{Git, TaskWorktree};
use crewdeck_store::{AssistantAction, Store};
use crewdeck_types::{
    Card, CardId, CareLevel, Project, Task, TaskEvent, TaskId, crash_point,
    unsettled_pull_request_merge,
};

use card::{CardDraft, MergeCardRecord, PullRequestRecord};

pub use card::address_html;
pub use error::{Error, GH_SIGN_IN_COMMAND, Result};
pub use pr::{
    CheckResult, CheckState, MergeRules, MergeState, Mergeable, PullRequest, PullRequestState,
    ReviewDecision,
};

pub const MERGE_OPTION_ID: &str = "merge";
pub const CHECK_AGAIN_OPTION_ID: &str = "check-again";
pub const DISCARD_OPTION_ID: &str = "discard";

const READ_ATTEMPTS: u32 = 4;
const READ_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct Forge {
    store: Arc<Store>,
    worktrees_dir: PathBuf,
    gh: gh::Gh,
    read_delay: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeCardOutcome {
    Waiting {
        card: Card,
        posted: bool,
        problem: Option<String>,
    },
    Answered(Card),
    Merged {
        url: String,
        head: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged { url: String, head: String },
    Discard { url: String },
    CheckedAgain,
    Refused { reason: String },
    Unclear { reason: String },
}

struct TaskState {
    task: Task,
    project: Project,
    events: Vec<TaskEvent>,
    cards: Vec<Card>,
    review_html: Option<String>,
}

impl Forge {
    #[must_use]
    pub fn new(store: Arc<Store>, worktrees_dir: impl Into<PathBuf>) -> Self {
        Self {
            store,
            worktrees_dir: worktrees_dir.into(),
            gh: gh::Gh::default(),
            read_delay: READ_DELAY,
        }
    }

    #[must_use]
    pub fn with_gh_search_path(mut self, search_path: impl Into<OsString>) -> Self {
        self.gh.search_path = Some(search_path.into());
        self
    }

    #[must_use]
    pub fn with_gh_timeout(mut self, timeout: Duration) -> Self {
        self.gh.timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_read_delay(mut self, delay: Duration) -> Self {
        self.read_delay = delay;
        self
    }

    pub async fn open_pr(&self, task_id: TaskId, reviewed_head: &str) -> Result<PullRequest> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let dir = git.repo().to_path_buf();
        let recorded = card::latest_pull_request(&state.events);
        if let Some(recorded) = &recorded {
            let status = self.gh.view(&dir, &recorded.url).await?;
            if status.state != PullRequestState::Open || recorded.head == reviewed_head {
                return Ok(status);
            }
        }
        let repo = git
            .remote_repo_id()
            .await
            .map_err(|source| Error::NoGitHubOrigin { source })?;
        let (worktree, head) = self.committed_head(&git, task_id).await?;
        if head != reviewed_head {
            return Err(Error::Worktree(crewdeck_git::Error::HeadMoved {
                expected: reviewed_head.to_owned(),
                actual: head,
            }));
        }
        git.push_task_branch(&worktree, &head)
            .await
            .map_err(Error::from_push)?;
        crash_point("forge.open.after-push");
        let url = match recorded {
            Some(recorded) => recorded.url,
            None => {
                self.find_or_create(&state, &git, &worktree, &repo, &head)
                    .await?
            }
        };
        crash_point("forge.open.after-create");
        let status = self.view_at(&dir, &url, &head).await?;
        self.store
            .writer()
            .record_pull_request_opened(
                task_id,
                status.url.clone(),
                head,
                status.number,
                worktree.branch,
            )
            .await?;
        Ok(status)
    }

    pub async fn merge_card(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<MergeCardOutcome> {
        let state = self.state(task_id).await?;
        let record =
            card::latest_pull_request(&state.events).ok_or(Error::NoPullRequest(task_id))?;
        let status = self.settled_view(&state, &record).await;
        self.ensure_card(&state, &record, status, action).await
    }

    pub async fn refresh(&self, task_id: TaskId) -> Result<Option<MergeCardOutcome>> {
        let state = self.state(task_id).await?;
        let Some((open, shown)) = card::open_merge_card(&state.events, &state.cards) else {
            return Ok(None);
        };
        let record =
            card::latest_pull_request(&state.events).ok_or(Error::NoPullRequest(task_id))?;
        let dir = PathBuf::from(&state.project.repo_path);
        let status = self.gh.view(&dir, &record.url).await?;
        if status.is_undecided()
            && status.head == shown.head
            && shown.base.as_deref() == Some(status.base.as_str())
            && shown.checks == Some(status.check_lines())
        {
            return Ok(Some(MergeCardOutcome::Waiting {
                card: open,
                posted: false,
                problem: None,
            }));
        }
        self.ensure_card(&state, &record, Ok(status), None)
            .await
            .map(Some)
    }

    pub async fn is_merge_card(&self, card_id: CardId) -> Result<bool> {
        match self.answered_card(card_id).await {
            Ok(_) => Ok(true),
            Err(Error::NotMergeCard(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn merge_answered(&self, card_id: CardId) -> Result<MergeOutcome> {
        let (card, record) = self.answered_card(card_id).await?;
        let Some(answer) = card::decision_answer(&card) else {
            return Err(Error::MergeCardUnanswered(card_id));
        };
        match answer {
            MERGE_OPTION_ID => self.merge(&card, &record).await,
            CHECK_AGAIN_OPTION_ID => self.repost(card.task_id, MergeOutcome::CheckedAgain).await,
            DISCARD_OPTION_ID => Ok(MergeOutcome::Discard { url: record.url }),
            other => Err(Error::UnexpectedAnswer {
                card_id,
                answer: other.to_owned(),
            }),
        }
    }

    async fn merge(&self, card: &Card, record: &MergeCardRecord) -> Result<MergeOutcome> {
        let state = self.state(card.task_id).await?;
        if card::has_merged(&state.events, &record.url, &record.head) {
            return Ok(MergeOutcome::Merged {
                url: record.url.clone(),
                head: record.head.clone(),
            });
        }
        if let Some(reason) = card::refusal_reason(&state.events, card.id) {
            return self
                .repost(card.task_id, MergeOutcome::Refused { reason })
                .await;
        }
        if unsettled_pull_request_merge(&state.events, &record.url, &record.head).is_some() {
            return self.settle_sent(card, record, None).await;
        }
        let dir = PathBuf::from(&state.project.repo_path);
        let status = match self.settled_status(&dir, &record.url).await {
            Ok(status) => status,
            Err(error) => {
                return self
                    .refuse(
                        card,
                        record,
                        None,
                        format!("Nothing was merged. {}", card::sentence(&error)),
                    )
                    .await;
            }
        };
        if status.state == PullRequestState::Merged && status.head == record.head {
            return self.merged(card.task_id, record).await;
        }
        if let Some(reason) = self.press_problem(&state, record, &status).await {
            return self
                .refuse(card, record, Some(status.head.clone()), reason)
                .await;
        }
        self.store
            .writer()
            .record_pull_request_merge_sent(
                card.task_id,
                card.id,
                record.url.clone(),
                record.head.clone(),
            )
            .await?;
        crash_point("forge.merge.after-intent");
        let sent = self.gh.merge(&dir, &record.url, &record.head).await;
        crash_point("forge.merge.after-send");
        self.settle_sent(card, record, Some(sent)).await
    }

    async fn settle_sent(
        &self,
        card: &Card,
        record: &MergeCardRecord,
        sent: Option<Result<()>>,
    ) -> Result<MergeOutcome> {
        let project = self.state(card.task_id).await?.project;
        let dir = PathBuf::from(&project.repo_path);
        let refused = match &sent {
            Some(Err(error)) if error.proves_merge_was_not_applied() => Some(card::sentence(error)),
            _ => None,
        };
        let attempts = if refused.is_some() { 1 } else { READ_ATTEMPTS };
        let mut last = None;
        for attempt in 0..attempts {
            if attempt > 0 {
                tokio::time::sleep(self.read_delay).await;
            }
            last = Some(self.gh.view(&dir, &record.url).await);
            match &last {
                Some(Ok(status))
                    if status.state == PullRequestState::Merged && status.head == record.head =>
                {
                    return self.merged(card.task_id, record).await;
                }
                Some(Ok(status)) if status.head != record.head => break,
                _ => {}
            }
        }
        if let Some(reason) = refused {
            return self
                .refuse(
                    card,
                    record,
                    None,
                    format!("GitHub refused the merge, and nothing was merged. {reason}"),
                )
                .await;
        }
        if let Some(Ok(status)) = &last
            && status.head != record.head
        {
            let reason = moved_reason(&record.head, &status.head);
            return self
                .refuse(card, record, Some(status.head.clone()), reason)
                .await;
        }
        if matches!(sent, Some(Ok(()))) {
            self.store
                .writer()
                .record_pull_request_merge_accepted(
                    card.task_id,
                    card.id,
                    record.url.clone(),
                    record.head.clone(),
                )
                .await?;
        }
        let state = self.state(card.task_id).await?;
        self.repost(
            card.task_id,
            MergeOutcome::Unclear {
                reason: card::unsettled_reason(&state.events, &record.url, &record.head),
            },
        )
        .await
    }

    async fn press_problem(
        &self,
        state: &TaskState,
        record: &MergeCardRecord,
        status: &PullRequest,
    ) -> Option<String> {
        if status.head != record.head {
            return Some(moved_reason(&record.head, &status.head));
        }
        if record.base.as_deref() != Some(status.base.as_str()) {
            return Some(format!(
                "Nothing was merged. The pull request's target branch is now {}, which is not what the card showed.",
                status.base
            ));
        }
        if let Some(problem) = status.readiness_problem() {
            return Some(format!("Nothing was merged. {problem}"));
        }
        if record.checks != Some(status.check_lines()) {
            return Some(
                "Nothing was merged. The checks changed after the card was shown.".to_owned(),
            );
        }
        if state.project.care == CareLevel::Default && !self.is_reviewed(state, &record.head).await
        {
            return Some(format!(
                "Nothing was merged. Commit {} has no matching review.",
                card::short_head(&record.head)
            ));
        }
        let git = self.git(&state.project);
        match self.committed_head(&git, state.task.id).await {
            Ok((_, head)) if head == record.head => None,
            Ok((_, head)) => Some(format!(
                "Nothing was merged. The task branch on this computer is now at {}, which is not in the pull request.",
                card::short_head(&head)
            )),
            Err(error) => Some(format!("Nothing was merged. {}", card::sentence(&error))),
        }
    }

    async fn is_reviewed(&self, state: &TaskState, head: &str) -> bool {
        matches!(self.review_html(state.task.id, head).await, Ok(Some(_)))
    }

    async fn refuse(
        &self,
        card: &Card,
        record: &MergeCardRecord,
        actual_head: Option<String>,
        reason: String,
    ) -> Result<MergeOutcome> {
        self.store
            .writer()
            .record_pull_request_merge_refused(
                card.task_id,
                card.id,
                record.url.clone(),
                record.head.clone(),
                actual_head,
                reason.clone(),
            )
            .await?;
        self.repost(card.task_id, MergeOutcome::Refused { reason })
            .await
    }

    async fn repost(&self, task_id: TaskId, outcome: MergeOutcome) -> Result<MergeOutcome> {
        Ok(match self.merge_card(task_id, None).await? {
            MergeCardOutcome::Merged { url, head } => MergeOutcome::Merged { url, head },
            MergeCardOutcome::Waiting { .. } | MergeCardOutcome::Answered(_) => outcome,
        })
    }

    async fn merged(&self, task_id: TaskId, record: &MergeCardRecord) -> Result<MergeOutcome> {
        self.record_merged_once(task_id, &record.url, &record.head)
            .await?;
        Ok(MergeOutcome::Merged {
            url: record.url.clone(),
            head: record.head.clone(),
        })
    }

    async fn record_merged_once(&self, task_id: TaskId, url: &str, head: &str) -> Result<()> {
        let state = self.state(task_id).await?;
        if !card::has_merged(&state.events, url, head) {
            self.store
                .writer()
                .record_pull_request_merged(task_id, url.to_owned(), head.to_owned())
                .await?;
        }
        crash_point("forge.merge.after-record");
        Ok(())
    }

    async fn ensure_card(
        &self,
        state: &TaskState,
        record: &PullRequestRecord,
        status: Result<PullRequest>,
        action: Option<AssistantAction>,
    ) -> Result<MergeCardOutcome> {
        let task_id = state.task.id;
        if let Ok(status) = &status
            && status.state == PullRequestState::Merged
            && status.head == record.head
        {
            self.record_merged_once(task_id, &record.url, &record.head)
                .await?;
            return Ok(MergeCardOutcome::Merged {
                url: record.url.clone(),
                head: record.head.clone(),
            });
        }
        let draft = CardDraft::new(state, record, status.as_ref());
        let open = card::open_merge_card(&state.events, &state.cards);
        if let Some((open, shown)) = &open
            && draft.matches(open, shown)
        {
            return Ok(MergeCardOutcome::Waiting {
                card: open.clone(),
                posted: false,
                problem: draft.problem,
            });
        }
        if let Some((open, _)) = open {
            let replaced = self
                .store
                .writer()
                .replace_open_pull_request_merge_card(
                    open.id,
                    draft.title,
                    draft.body,
                    draft.shape,
                    draft.details,
                    "the pull request changed after this card was shown",
                )
                .await?;
            return Ok(match replaced {
                Some(card) => MergeCardOutcome::Waiting {
                    card,
                    posted: false,
                    problem: draft.problem,
                },
                None => MergeCardOutcome::Answered(open),
            });
        }
        if let Some(answered) = card::answer_in_progress(&state.events, &state.cards) {
            return Ok(MergeCardOutcome::Answered(answered));
        }
        let card = self
            .store
            .writer()
            .emit_pull_request_merge_card(
                task_id,
                draft.title,
                draft.body,
                draft.shape,
                draft.details,
                action,
            )
            .await?;
        Ok(MergeCardOutcome::Waiting {
            card,
            posted: true,
            problem: draft.problem,
        })
    }

    async fn find_or_create(
        &self,
        state: &TaskState,
        git: &Git,
        worktree: &TaskWorktree,
        repo: &str,
        head: &str,
    ) -> Result<String> {
        let dir = git.repo();
        if let Some(url) = self.find_open(git, repo, &worktree.branch).await? {
            return Ok(url);
        }
        let base_head = git.require_base_head(&worktree.base).await?;
        let summary = git.change_summary(worktree, &base_head, head).await?;
        let created = self
            .gh
            .create(
                dir,
                repo,
                &worktree.base,
                &worktree.branch,
                &text::pull_request_title(&state.task.title),
                &text::pull_request_body(
                    &state.project.task_key(state.task.number),
                    summary.subjects.len(),
                    summary.files.len(),
                ),
            )
            .await;
        match created {
            Ok(url) => Ok(url),
            Err(error) => match self.find_open(git, repo, &worktree.branch).await {
                Ok(Some(url)) => Ok(url),
                _ => Err(error),
            },
        }
    }

    async fn find_open(&self, git: &Git, repo: &str, branch: &str) -> Result<Option<String>> {
        Ok(self
            .gh
            .list_open(git.repo(), repo, branch)
            .await?
            .into_iter()
            .find(|pr| !pr.is_cross_repository)
            .map(|pr| pr.url))
    }

    async fn view_at(&self, dir: &std::path::Path, url: &str, head: &str) -> Result<PullRequest> {
        let mut status = self.gh.view(dir, url).await?;
        for _ in 1..READ_ATTEMPTS {
            if status.head == head {
                break;
            }
            tokio::time::sleep(self.read_delay).await;
            status = self.gh.view(dir, url).await?;
        }
        Ok(status)
    }

    async fn settled_view(
        &self,
        state: &TaskState,
        record: &PullRequestRecord,
    ) -> Result<PullRequest> {
        self.settled_status(&PathBuf::from(&state.project.repo_path), &record.url)
            .await
    }

    async fn settled_status(&self, dir: &std::path::Path, url: &str) -> Result<PullRequest> {
        let mut status = self.gh.view(dir, url).await?;
        for _ in 1..READ_ATTEMPTS {
            if !status.is_undecided() {
                break;
            }
            tokio::time::sleep(self.read_delay).await;
            status = self.gh.view(dir, url).await?;
        }
        Ok(status)
    }

    async fn committed_head(&self, git: &Git, task_id: TaskId) -> Result<(TaskWorktree, String)> {
        let worktree = git.open_worktree(task_id).await?;
        let inspection = git.inspect(&worktree).await?;
        if !inspection.dirty_files.is_empty() {
            return Err(Error::WorktreeDirty {
                task_id,
                files: inspection.dirty_files,
            });
        }
        if inspection.ahead_of_base == 0 {
            return Err(Error::NoCommitsAheadOfBase {
                task_id,
                branch: inspection.branch,
                base: inspection.base,
            });
        }
        Ok((worktree, inspection.head))
    }

    async fn answered_card(&self, card_id: CardId) -> Result<(Card, MergeCardRecord)> {
        let found = self
            .read_store(move |reader| {
                let Some(card) = reader.card(card_id)? else {
                    return Ok(None);
                };
                let events = reader.events(card.task_id)?;
                Ok(card::merge_card_record(&events, card_id).map(|record| (card, record)))
            })
            .await?;
        found.ok_or(Error::NotMergeCard(card_id))
    }

    async fn review_html(&self, task_id: TaskId, head: &str) -> Result<Option<String>> {
        let head = head.to_owned();
        self.read_store(move |reader| review_html_at(&reader, task_id, &head))
            .await
    }

    async fn state(&self, task_id: TaskId) -> Result<TaskState> {
        self.read_store(move |reader| {
            let task = reader
                .task(task_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "task",
                    id: task_id.to_string(),
                })?;
            let project = reader.project(task.project_id)?.ok_or_else(|| {
                crewdeck_store::Error::NotFound {
                    kind: "project",
                    id: task.project_id.to_string(),
                }
            })?;
            let events = reader.events(task_id)?;
            let review_html = match card::latest_pull_request(&events) {
                Some(record) => review_html_at(&reader, task_id, &record.head)?,
                None => None,
            };
            Ok(TaskState {
                task,
                project,
                events,
                cards: reader.cards(task_id)?,
                review_html,
            })
        })
        .await
    }

    fn git(&self, project: &Project) -> Git {
        Git::new(
            PathBuf::from(&project.repo_path),
            self.worktrees_dir.clone(),
        )
    }

    async fn read_store<T, F>(&self, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(crewdeck_store::Reader) -> crewdeck_store::Result<T> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        Ok(tokio::task::spawn_blocking(move || read(store.reader()?)).await??)
    }
}

fn review_html_at(
    reader: &crewdeck_store::Reader,
    task_id: TaskId,
    head: &str,
) -> crewdeck_store::Result<Option<String>> {
    let events = reader.events(task_id)?;
    let sessions = reader.sessions(task_id)?;
    let model_identities = reader.session_model_identities(task_id)?;
    Ok(
        crewdeck_types::verified_review_at(&events, &sessions, &model_identities, head)
            .map(|(reviewer, review)| review.summary_html(reviewer.agent)),
    )
}

fn moved_reason(expected: &str, actual: &str) -> String {
    format!(
        "Nothing was merged. The pull request moved from commit {} to {} after the card was shown.",
        card::short_head(expected),
        card::short_head(actual)
    )
}
