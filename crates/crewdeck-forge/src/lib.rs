mod azure;
mod card;
mod connection;
mod ending;
mod error;
mod gh;
mod gitlab;
mod host;
mod markdown;
mod moving;
mod pr;
mod process;
mod share;
mod text;
mod tickets;
mod together;
mod two_targets;
mod web;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, PoisonError};
use std::time::Duration;

use crewdeck_git::{Git, TaskWorktree};
use crewdeck_store::{AssistantAction, OpenedPullRequest, PullRequestCardDetails, Store, Writer};
use crewdeck_types::{
    Card, CardId, CodeHostKind, CommitIntoTarget, Keys, Project, RequiredChecks, SecretText, Task,
    TaskEvent, TaskEventKind, TaskId, crash_point, second_target_events, unsettled_move,
    unsettled_pull_request_merge,
};
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

use card::{CardDraft, FirstWork, MergeCardRecord, PullRequestRecord};
use connection::Connections;
use ending::{Ended, Standing, TaskWork};
use host::{CodeHost, MergeReply, NewPullRequest};

pub use card::{address_html, shown_target};
pub use connection::{CODE_HOST_ADDRESS_MAX_CHARS, code_host_address};
pub use ending::{Ending, EndingKind};
pub use error::{Error, GH_SIGN_IN_COMMAND, Result};
pub use host::HostWords;
pub use moving::{DirectLook, MoveStep};
pub use pr::{
    CheckResult, CheckState, MergeAnswer, MergeReadiness, PullRequest, PullRequestState,
    ReviewDecision,
};
pub use text::short_public_line;
pub use tickets::{CommentStep, TicketAnswer, TicketOutcome, Tickets, azure_project_address};
pub use together::{JointMerge, OfferedMerge, offered_merge};
pub use two_targets::FirstPullRequest;

pub const MERGE_OPTION_ID: &str = "merge";
pub const CHECK_AGAIN_OPTION_ID: &str = crewdeck_types::CHECK_AGAIN_OPTION;
pub const DISCARD_OPTION_ID: &str = "discard";
pub const FINISH_OPTION_ID: &str = "finish";

const READ_ATTEMPTS: u32 = 4;
const CREATE_ATTEMPTS: u32 = 10;
const READ_ATTEMPTS_AFTER_A_MERGE: u32 = 20;
const READ_DELAY: Duration = Duration::from_secs(1);

type TaskLocks = LazyLock<std::sync::Mutex<HashMap<TaskId, Arc<Mutex<()>>>>>;

static TASK_DEPARTURES: TaskLocks = LazyLock::new(Default::default);

async fn lock_departure(task_id: TaskId) -> OwnedMutexGuard<()> {
    let lock = Arc::clone(
        TASK_DEPARTURES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(task_id)
            .or_default(),
    );
    lock.lock_owned().await
}

#[derive(Debug, Clone)]
pub struct Forge {
    store: Arc<Store>,
    worktrees_dir: PathBuf,
    gh: gh::Gh,
    connections: Connections,
    gitlab: gitlab::GitLab,
    azure: azure::AzureDevOps,
    #[cfg(test)]
    scripted: Option<Arc<dyn CodeHost>>,
    read_delay: Duration,
    on_second_target: bool,
    sharing: Arc<Mutex<()>>,
    creating: Arc<watch::Sender<Option<CardId>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeCardOutcome {
    Waiting {
        card: Card,
        posted: bool,
        problem: Option<String>,
        ended: bool,
    },
    Answered(Card),
    Finish(Ending),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged { url: String, head: String },
    Discard { url: String },
    Ended,
    CheckedAgain,
    Refused { reason: String },
    MergedElsewhere { reason: String },
    Unclear { reason: String },
}

struct TaskState {
    task: Task,
    project: Project,
    events: Vec<TaskEvent>,
    cards: Vec<Card>,
    review_html: Option<String>,
    record: Option<PullRequestRecord>,
    is_on_second_target: bool,
    first_work: Option<FirstWork>,
    words: HostWords,
}

impl TaskState {
    fn record(&self) -> Result<PullRequestRecord> {
        self.record
            .clone()
            .ok_or(Error::NoPullRequest(self.task.id))
    }

    fn commit_for<'a>(&'a self, record: &'a PullRequestRecord, task_head: &'a str) -> &'a str {
        match &self.first_work {
            Some(first) if task_head != record.task_head && task_head == first.head => {
                &first.into_second
            }
            _ => record.commit_for(task_head),
        }
    }
}

impl Forge {
    #[must_use]
    pub fn new(store: Arc<Store>, worktrees_dir: impl Into<PathBuf>) -> Self {
        let worktrees_dir: PathBuf = worktrees_dir.into();
        let gh = gh::Gh::new(worktrees_dir.clone());
        let connections = Connections::new(Arc::clone(&store));
        Self {
            gitlab: gitlab::GitLab::new(connections.clone()),
            azure: azure::AzureDevOps::new(connections.clone()),
            connections,
            #[cfg(test)]
            scripted: None,
            store,
            gh,
            worktrees_dir,
            read_delay: READ_DELAY,
            on_second_target: false,
            sharing: Arc::default(),
            creating: Arc::new(watch::Sender::new(None)),
        }
    }

    #[must_use]
    pub fn with_gh_search_path(mut self, search_path: impl Into<OsString>) -> Self {
        self.gh.search_path = Some(search_path.into());
        self
    }

    #[must_use]
    pub async fn with_found_gh(self, lookup: impl Future<Output = Option<OsString>>) -> Self {
        if self.gh.search_path.is_some() {
            return self;
        }
        match lookup.await {
            Some(search_path) => self.with_gh_search_path(search_path),
            None => self,
        }
    }

    #[must_use]
    pub fn with_gh_timeout(mut self, timeout: Duration) -> Self {
        self.gh.timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_keys(mut self, keys: Keys) -> Self {
        self.connections.keys = keys;
        self.gitlab.connections = self.connections.clone();
        self.azure.connections = self.connections.clone();
        self
    }

    #[must_use]
    pub fn with_answer_timeout(mut self, timeout: Duration) -> Self {
        self.gitlab.timeout = timeout;
        self.azure.timeout = timeout;
        self
    }

    fn host_of(&self, url: &str) -> &dyn CodeHost {
        #[cfg(test)]
        if let Some(scripted) = &self.scripted {
            return scripted.as_ref();
        }
        if gitlab::is_request_url(url) {
            &self.gitlab
        } else if azure::is_request_url(url) {
            &self.azure
        } else {
            &self.gh
        }
    }

    async fn host_of_origin(&self, git: &Git) -> Result<(&dyn CodeHost, String)> {
        let no_origin = |source| Error::NoGitHubOrigin { source };
        let origin = git.origin_address().await.map_err(no_origin)?;
        if origin.host != "github.com" {
            let (kind, repo) = self.connections.project_at(&origin).await?;
            return Ok(match kind {
                CodeHostKind::GitLab => (&self.gitlab, repo),
                CodeHostKind::AzureDevOps => (&self.azure, repo),
            });
        }
        let repo = git.remote_repo_id().await.map_err(no_origin)?;
        #[cfg(test)]
        if let Some(scripted) = &self.scripted {
            return Ok((scripted.as_ref(), repo));
        }
        Ok((&self.gh, repo))
    }

    #[must_use]
    pub fn with_read_delay(mut self, delay: Duration) -> Self {
        self.read_delay = delay;
        self
    }

    pub async fn open_pr(&self, task_id: TaskId, reviewed_head: &str) -> Result<PullRequest> {
        self.open(task_id, reviewed_head, None).await
    }

    pub async fn open_first_pr(
        &self,
        task_id: TaskId,
        reviewed_head: &str,
        first: &FirstPullRequest,
    ) -> Result<PullRequest> {
        self.open(task_id, reviewed_head, Some(first)).await
    }

    async fn open(
        &self,
        task_id: TaskId,
        reviewed_head: &str,
        first: Option<&FirstPullRequest>,
    ) -> Result<PullRequest> {
        let _departing = lock_departure(task_id).await;
        let state = self.state(task_id).await?;
        ensure_task_is_here(&state)?;
        let git = self.git(&state.project);
        let dir = git.repo().to_path_buf();
        let recorded = state.record.clone();
        if let Some(recorded) = &recorded {
            let status = self
                .host_of(&recorded.url)
                .read(&dir, &recorded.url)
                .await?;
            if status.state != PullRequestState::Open {
                return Ok(status);
            }
            if recorded.head == reviewed_head {
                if first.is_some() {
                    self.writer()
                        .keep_task_pull_request(
                            task_id,
                            OpenedPullRequest {
                                target: status.base.clone(),
                                branch: status.branch.clone(),
                                head: recorded.head.clone(),
                                task_head: recorded.head.clone(),
                                draft: status.readiness.draft,
                                url: recorded.url.clone(),
                                number: status.number,
                            },
                        )
                        .await?;
                }
                return Ok(status);
            }
        }
        let (host, repo) = self.host_of_origin(&git).await?;
        let (worktree, head) = self.committed_head(&git, task_id).await?;
        if head != reviewed_head {
            return Err(Error::Worktree(crewdeck_git::Error::HeadMoved {
                expected: reviewed_head.to_owned(),
                actual: head,
            }));
        }
        self.store.before_leaving().await?;
        git.push_task_branch(&worktree, &head)
            .await
            .map_err(|error| Error::from_origin_on(error, host.words()))?;
        crash_point("forge.open.after-push");
        let url = match recorded {
            Some(recorded) => recorded.url,
            None => {
                self.find_or_create(host, &repo, &state, &worktree, &head, first)
                    .await?
            }
        };
        crash_point("forge.open.after-create");
        let status = self.view_at(&dir, &url, &head).await?;
        if first.is_some() {
            self.writer()
                .record_task_pull_request_opened(
                    task_id,
                    OpenedPullRequest {
                        target: worktree.base,
                        branch: worktree.branch,
                        task_head: head.clone(),
                        head,
                        draft: status.readiness.draft,
                        url: status.url.clone(),
                        number: status.number,
                    },
                )
                .await?;
        } else {
            self.writer()
                .record_pull_request_opened(
                    task_id,
                    status.url.clone(),
                    head,
                    status.number,
                    worktree.branch,
                )
                .await?;
        }
        Ok(status)
    }

    pub async fn merge_card(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<MergeCardOutcome> {
        let state = self.state(task_id).await?;
        let record = state.record()?;
        let standing = match Ended::known(&state) {
            Some(ended) => Ok(Standing::Ended(ended)),
            None => self
                .settled_status(
                    &PathBuf::from(&state.project.repo_path),
                    &record.url,
                    READ_ATTEMPTS,
                )
                .await
                .map(Standing::new),
        };
        let state = self.settle_failed(state, &record, &standing).await?;
        let (standing, work) = self.checked_work(&state, &record, standing).await;
        self.ensure_card(&state, &record, standing, work, action)
            .await
    }

    pub async fn ended_card(
        &self,
        task_id: TaskId,
        cleanup_failure: Option<String>,
        action: Option<AssistantAction>,
    ) -> Result<Option<MergeCardOutcome>> {
        let state = self.state(task_id).await?;
        let record = state.record()?;
        let standing = match self.standing(&state, &record.url).await {
            Ok(Standing::Open(_)) => return Ok(None),
            Ok(ended) => ended,
            Err(error) => Standing::Ended(Ended::agreed(&state).ok_or(error)?),
        };
        let mut work = self.task_work(&state, &record).await;
        work.blocked = cleanup_failure.or(work.blocked);
        self.ensure_card(&state, &record, Ok(standing), work, action)
            .await
            .map(Some)
    }

    pub async fn refresh(&self, task_id: TaskId) -> Result<Option<MergeCardOutcome>> {
        let state = self.state(task_id).await?;
        let Some((open, shown)) = card::open_merge_card(&state.events, &state.cards) else {
            return Ok(None);
        };
        let record = state.record()?;
        let standing = Ok(self.standing(&state, &record.url).await?);
        let state = self.settle_failed(state, &record, &standing).await?;
        let (standing, work) = self.checked_work(&state, &record, standing).await;
        let standing = standing?;
        if let Standing::Open(status) = &standing
            && status.is_undecided()
            && shown.ended.is_none()
            && work.blocked.is_none()
            && shown.task_head.as_ref() == Some(&work.head)
            && status.head == shown.head
            && shown.base.as_deref() == Some(status.base.as_str())
            && shown.checks == Some(status.check_lines())
            && open.body_html.contains(&work.checks.html())
        {
            return Ok(Some(MergeCardOutcome::Waiting {
                card: open,
                posted: false,
                problem: None,
                ended: false,
            }));
        }
        self.ensure_card(&state, &record, Ok(standing), work, None)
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

    pub async fn unfinished_discard(&self, task_id: TaskId) -> Result<Option<CardId>> {
        let state = self.state(task_id).await?;
        Ok(card::unfinished_discard(&state.events, &state.cards))
    }

    pub async fn merge_answered(&self, card_id: CardId) -> Result<MergeOutcome> {
        let (card, record) = self.answered_card(card_id).await?;
        let Some(answer) = card::decision_answer(&card) else {
            return Err(Error::MergeCardUnanswered(card_id));
        };
        match answer {
            MERGE_OPTION_ID => self.merge(&card, &record, None).await,
            CHECK_AGAIN_OPTION_ID => self.repost(card.task_id, MergeOutcome::CheckedAgain).await,
            DISCARD_OPTION_ID => {
                let state = self.state(card.task_id).await?;
                if !card::was_discarded(&state.events, card_id)
                    && matches!(
                        self.standing(&state, &record.url).await,
                        Ok(Standing::Ended(_))
                    )
                {
                    return Ok(MergeOutcome::Ended);
                }
                Ok(MergeOutcome::Discard { url: record.url })
            }
            FINISH_OPTION_ID => Ok(MergeOutcome::Ended),
            other => Err(Error::UnexpectedAnswer {
                card_id,
                answer: other.to_owned(),
            }),
        }
    }

    async fn merge(
        &self,
        card: &Card,
        record: &MergeCardRecord,
        joint: Option<&JointMerge>,
    ) -> Result<MergeOutcome> {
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
        let attempts = joint.map_or(READ_ATTEMPTS, JointMerge::read_attempts);
        let status = match self.settled_status(&dir, &record.url, attempts).await {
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
        if status.state == PullRequestState::Merged {
            return self.merged_elsewhere(card.task_id, &status).await;
        }
        if let Some(reason) = self.press_problem(&state, record, &status, joint).await? {
            return self
                .refuse(card, record, Some(status.head.clone()), reason)
                .await;
        }
        self.writer()
            .record_pull_request_merge_sent(
                card.task_id,
                card.id,
                record.url.clone(),
                record.head.clone(),
            )
            .await?;
        crash_point("forge.merge.after-intent");
        if let Err(stays) = self.store.before_leaving().await {
            return self
                .refuse(card, record, None, format!("Nothing was merged. {stays}"))
                .await;
        }
        let host = self.host_of(&record.url);
        let mut sent = host.merge(&dir, &record.url, &record.head).await;
        if let Some(joint) = joint {
            for _ in 1..READ_ATTEMPTS {
                if !matches!(&sent, MergeReply::Refused(error) if error.says_target_just_moved()) {
                    break;
                }
                tokio::time::sleep(self.read_delay).await;
                if let Some(reason) = self.joint_problem(&state, joint).await? {
                    return self.refuse(card, record, None, reason).await;
                }
                sent = host.merge(&dir, &record.url, &record.head).await;
            }
        }
        crash_point("forge.merge.after-send");
        self.settle_sent(card, record, Some(sent)).await
    }

    async fn settle_sent(
        &self,
        card: &Card,
        record: &MergeCardRecord,
        sent: Option<MergeReply>,
    ) -> Result<MergeOutcome> {
        let project = self.state(card.task_id).await?.project;
        let dir = PathBuf::from(&project.repo_path);
        let refused = match &sent {
            Some(MergeReply::Refused(error)) => Some(card::sentence(error)),
            _ => None,
        };
        let attempts = if refused.is_some() { 1 } else { READ_ATTEMPTS };
        let mut last = None;
        for attempt in 0..attempts {
            if attempt > 0 {
                tokio::time::sleep(self.read_delay).await;
            }
            last = Some(self.host_of(&record.url).read(&dir, &record.url).await);
            match &last {
                Some(Ok(status))
                    if status.state == PullRequestState::Merged && status.head == record.head =>
                {
                    return self.merged(card.task_id, record).await;
                }
                Some(Ok(status)) if status.head != record.head || status.merge_failed => break,
                _ => {}
            }
        }
        if let Some(Ok(status)) = &last
            && status.state == PullRequestState::Merged
        {
            return self.merged_elsewhere(card.task_id, status).await;
        }
        let failed = match &last {
            Some(Ok(status)) if status.head == record.head => status.failed_merge(),
            _ => None,
        };
        let host = self.host_of(&record.url);
        if let Some(reason) = refused.or(failed) {
            let reason = refused_reason(host.words(), &reason);
            return self.refuse(card, record, None, reason).await;
        }
        if let Some(Ok(status)) = &last
            && status.head != record.head
            && !(host.merges_in_background() && status.state == PullRequestState::Open)
        {
            let reason = moved_reason(status, &record.head);
            return self
                .refuse(card, record, Some(status.head.clone()), reason)
                .await;
        }
        if matches!(sent, Some(MergeReply::Accepted)) {
            self.writer()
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
                reason: card::unsettled_reason(&state, &record.url, &record.head),
            },
        )
        .await
    }

    async fn settle_failed(
        &self,
        state: TaskState,
        record: &PullRequestRecord,
        standing: &Result<Standing>,
    ) -> Result<TaskState> {
        let Ok(Standing::Open(status)) = standing else {
            return Ok(state);
        };
        if status.head != record.head {
            return Ok(state);
        }
        let sent = unsettled_pull_request_merge(&state.events, &record.url, &record.head);
        let (Some(card_id), Some(reason)) = (sent, status.failed_merge()) else {
            return Ok(state);
        };
        let task_id = state.task.id;
        self.writer()
            .record_pull_request_merge_refused(
                task_id,
                card_id,
                record.url.clone(),
                record.head.clone(),
                None,
                refused_reason(status.words, &reason),
            )
            .await?;
        self.state(task_id).await
    }

    async fn press_problem(
        &self,
        state: &TaskState,
        shown: &MergeCardRecord,
        status: &PullRequest,
        joint: Option<&JointMerge>,
    ) -> Result<Option<String>> {
        if status.head != shown.head {
            return Ok(Some(moved_reason(status, &shown.head)));
        }
        if shown.base.as_deref() != Some(status.base.as_str()) {
            return Ok(Some(format!(
                "Nothing was merged. The {}'s target branch is now {}, which is not what the card showed.",
                status.words.request, status.base
            )));
        }
        let record = state.record()?;
        let mut work = self.task_work(state, &record).await;
        if joint.is_none() {
            match self
                .checks_into(state, &status.base, state.commit_for(&record, &work.head))
                .await
            {
                Ok(checks) => work.checks = checks,
                Err(error) => {
                    return Ok(Some(format!(
                        "Nothing was merged. {}",
                        card::sentence(&error)
                    )));
                }
            }
        }
        work.stands_on_target = self.stands_on_target(state, &record, status).await;
        if let Some(problem) = card::merge_problem(state, &record, status, &work, self.now_ms()) {
            return Ok(Some(format!("Nothing was merged. {}", problem.text)));
        }
        if shown.checks != Some(status.check_lines()) {
            return Ok(Some(
                "Nothing was merged. The checks changed after the card was shown.".to_owned(),
            ));
        }
        match joint {
            Some(joint) => self.joint_problem(state, joint).await,
            None => Ok(None),
        }
    }

    async fn refuse(
        &self,
        card: &Card,
        record: &MergeCardRecord,
        actual_head: Option<String>,
        reason: String,
    ) -> Result<MergeOutcome> {
        self.writer()
            .record_pull_request_merge_refused(
                card.task_id,
                card.id,
                record.url.clone(),
                record.head.clone(),
                actual_head,
                reason.clone(),
            )
            .await?;
        crash_point("forge.merge.after-refusal");
        self.repost(card.task_id, MergeOutcome::Refused { reason })
            .await
    }

    async fn repost(&self, task_id: TaskId, outcome: MergeOutcome) -> Result<MergeOutcome> {
        Ok(match self.merge_card(task_id, None).await? {
            MergeCardOutcome::Finish(ending) => MergeOutcome::Merged {
                url: ending.url,
                head: ending.head,
            },
            MergeCardOutcome::Waiting { ended: true, .. }
                if outcome != MergeOutcome::CheckedAgain =>
            {
                MergeOutcome::Ended
            }
            MergeCardOutcome::Waiting { .. } | MergeCardOutcome::Answered(_) => outcome,
        })
    }

    async fn merged_elsewhere(
        &self,
        task_id: TaskId,
        status: &PullRequest,
    ) -> Result<MergeOutcome> {
        let HostWords { host, request, .. } = status.words;
        let reason = format!(
            "The {request} was merged on {host} at commit {}, not at the commit the card showed.",
            card::short_head(&status.head)
        );
        self.repost(task_id, MergeOutcome::MergedElsewhere { reason })
            .await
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
            self.writer()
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
        standing: Result<Standing>,
        work: TaskWork,
        action: Option<AssistantAction>,
    ) -> Result<MergeCardOutcome> {
        let task_id = state.task.id;
        let mut draft = match &standing {
            Ok(Standing::Ended(ended)) => {
                let reviewed = self.review_html(task_id, &work.head).await?.is_some();
                let ending = Ending::new(state, record, ended, &work, reviewed);
                if ending.is_own_merge()
                    || (self.on_second_target && ending.kind != EndingKind::Closed)
                {
                    self.record_merged_once(task_id, &ending.url, &ending.head)
                        .await?;
                }
                if self.on_second_target {
                    return Ok(MergeCardOutcome::Finish(ending));
                }
                if (ending.kind == EndingKind::Merged || ending.pressed) && work.blocked.is_none() {
                    return Ok(MergeCardOutcome::Finish(ending));
                }
                CardDraft::ended(state, &ending, ended, &work)
            }
            Ok(Standing::Open(status)) => {
                CardDraft::open(state, record, Ok(status), &work, self.now_ms())
            }
            Err(error) => CardDraft::open(state, record, Err(error), &work, self.now_ms()),
        };
        let ended = draft.details.ended.is_some();
        if !ended {
            draft.details.base_head = self
                .change_start(state, &draft.details, standing.is_ok())
                .await;
        }
        let open = card::open_merge_card(&state.events, &state.cards);
        if let Some((open, shown)) = &open
            && draft.matches(open, shown)
        {
            return Ok(MergeCardOutcome::Waiting {
                card: open.clone(),
                posted: false,
                problem: draft.problem,
                ended,
            });
        }
        if let Some((open, _)) = open {
            let replaced = self
                .writer()
                .replace_open_pull_request_merge_card(
                    open.id,
                    draft.title,
                    draft.body,
                    draft.shape,
                    draft.details,
                    format!(
                        "the {} changed after this card was shown",
                        state.words.request
                    ),
                )
                .await?;
            return Ok(match replaced {
                Some(card) => MergeCardOutcome::Waiting {
                    card,
                    posted: false,
                    problem: draft.problem,
                    ended,
                },
                None => MergeCardOutcome::Answered(open),
            });
        }
        if let Some(answered) = card::answer_in_progress(&state.events, &state.cards)
            && (!ended || card::was_discarded(&state.events, answered.id))
        {
            return Ok(MergeCardOutcome::Answered(answered));
        }
        let card = self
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
            ended,
        })
    }

    async fn change_start(
        &self,
        state: &TaskState,
        details: &PullRequestCardDetails,
        refresh: bool,
    ) -> Option<String> {
        match self
            .git(&state.project)
            .change_start_on_origin(&details.base, &details.head, refresh)
            .await
        {
            Ok(start) => start,
            Err(error) => {
                tracing::warn!(%error, task_id = %state.task.id, "the start of a pull request's change could not be read");
                card::shown_change_start(&state.events, &details.base, &details.head)
            }
        }
    }

    async fn find_or_create(
        &self,
        host: &dyn CodeHost,
        repo: &str,
        state: &TaskState,
        worktree: &TaskWorktree,
        head: &str,
        first: Option<&FirstPullRequest>,
    ) -> Result<String> {
        let git = self.git(&state.project);
        let dir = git.repo();
        let only_into = first.map(|_| worktree.base.as_str());
        if let Some(url) = host.find(dir, repo, &worktree.branch, only_into).await? {
            return Ok(url);
        }
        let base_head = git.require_base_head(&worktree.base).await?;
        let summary = git.change_summary(worktree, &base_head, head).await?;
        let mut body = text::pull_request_body(
            host.words().request,
            &state.project.task_key(state.task.number),
            summary.subjects.len(),
            summary.files.len(),
        );
        if first.is_some()
            && let Some(template) = self.template(&git, &worktree.base, host.template()).await
        {
            body = format!("{}\n\n{body}", template.trim_end());
        }
        let new = NewPullRequest {
            base: &worktree.base,
            branch: &worktree.branch,
            title: &text::pull_request_title(&state.task.title),
            body: &body,
            draft: first.is_some_and(|first| first.draft),
            label: first.and_then(|first| first.label.as_deref()),
            assignee: first.and_then(|first| first.assignee.as_deref()),
        };
        self.create(host, dir, repo, new, only_into).await
    }

    async fn create(
        &self,
        host: &dyn CodeHost,
        dir: &std::path::Path,
        repo: &str,
        new: NewPullRequest<'_>,
        only_into: Option<&str>,
    ) -> Result<String> {
        let mut attempt = 1;
        loop {
            let error = match host.create(dir, repo, new).await {
                Ok(url) => return Ok(url),
                Err(error) => error,
            };
            let try_again =
                attempt < CREATE_ATTEMPTS && matches!(error, Error::BranchNotShown { .. });
            if try_again {
                tokio::time::sleep(self.read_delay).await;
            }
            if let Ok(Some(url)) = host.find(dir, repo, new.branch, only_into).await {
                return Ok(url);
            }
            if !try_again {
                return Err(error);
            }
            attempt += 1;
        }
    }

    async fn view_at(&self, dir: &std::path::Path, url: &str, head: &str) -> Result<PullRequest> {
        let host = self.host_of(url);
        let mut status = host.read(dir, url).await?;
        for _ in 1..READ_ATTEMPTS {
            if status.head == head {
                break;
            }
            tokio::time::sleep(self.read_delay).await;
            status = host.read(dir, url).await?;
        }
        Ok(status)
    }

    async fn standing(&self, state: &TaskState, url: &str) -> Result<Standing> {
        if let Some(ended) = Ended::known(state) {
            return Ok(Standing::Ended(ended));
        }
        let dir = PathBuf::from(&state.project.repo_path);
        self.host_of(url).read(&dir, url).await.map(Standing::new)
    }

    async fn checked_work(
        &self,
        state: &TaskState,
        record: &PullRequestRecord,
        standing: Result<Standing>,
    ) -> (Result<Standing>, TaskWork) {
        let mut work = self.task_work(state, record).await;
        if let Ok(Standing::Open(status)) = &standing {
            match self
                .checks_into(state, &status.base, state.commit_for(record, &work.head))
                .await
            {
                Ok(checks) => work.checks = checks,
                Err(error) => return (Err(error), work),
            }
            work.stands_on_target = self.stands_on_target(state, record, status).await;
        }
        (standing, work)
    }

    async fn checks_into(
        &self,
        state: &TaskState,
        base: &str,
        head: &str,
    ) -> Result<RequiredChecks> {
        let project_id = state.project.id;
        if !self
            .read_store(move |reader| reader.has_required_checks(project_id))
            .await?
        {
            return Ok(RequiredChecks::default());
        }
        let base_head = self
            .git(&state.project)
            .target_on_origin(base)
            .await
            .map_err(|error| Error::from_origin_on(error, state.words))?;
        let change = CommitIntoTarget {
            project_id,
            base: base.to_owned(),
            base_head,
            head: head.to_owned(),
        };
        self.read_store(move |reader| reader.required_checks(&change))
            .await
    }

    async fn task_work(&self, state: &TaskState, record: &PullRequestRecord) -> TaskWork {
        let git = self.git(&state.project);
        let task_id = state.task.id;
        let expected = if self.on_second_target {
            record.task_head.clone()
        } else {
            card::agreed_finish(&state.events, &state.cards)
                .and_then(|shown| shown.task_head)
                .or_else(|| card::recorded_merge(&state.events).map(str::to_owned))
                .or_else(|| {
                    card::latest_merge_card(&state.events).and_then(|(_, shown)| shown.task_head)
                })
                .unwrap_or_else(|| record.head.clone())
        };
        let head = match git.validate_discard(task_id, &expected).await {
            Ok(()) => expected,
            Err(error) => match error.moved_head() {
                Some(actual) => actual.to_owned(),
                None => {
                    return TaskWork {
                        head: expected,
                        blocked: Some(error.to_string()),
                        untested: None,
                        checks: RequiredChecks::default(),
                        stands_on_target: None,
                    };
                }
            },
        };
        let blocked = match has_uncommitted_changes(&git, task_id).await {
            Ok(false) => None,
            Ok(true) => Some("the task worktree has uncommitted changes".to_owned()),
            Err(error) => Some(error.to_string()),
        };
        TaskWork {
            untested: self.untested(state, &head).await,
            head,
            blocked,
            checks: RequiredChecks::default(),
            stands_on_target: None,
        }
    }

    fn now_ms(&self) -> i64 {
        self.store.clock().now_ms()
    }

    async fn settled_status(
        &self,
        dir: &std::path::Path,
        url: &str,
        attempts: u32,
    ) -> Result<PullRequest> {
        let host = self.host_of(url);
        let mut status = host.read(dir, url).await?;
        for _ in 1..attempts {
            if !status.is_undecided() {
                break;
            }
            tokio::time::sleep(self.read_delay).await;
            status = host.read(dir, url).await?;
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
        let on_second_target = self.on_second_target;
        let found = self
            .read_store(move |reader| {
                let Some(card) = reader.card(card_id)? else {
                    return Ok(None);
                };
                let mut events = reader.events(card.task_id)?;
                if on_second_target {
                    events = second_target_events(&events);
                }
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

    fn writer(&self) -> Writer {
        let writer = self.store.writer();
        if self.on_second_target {
            writer.on_second_target()
        } else {
            writer
        }
    }

    async fn state(&self, task_id: TaskId) -> Result<TaskState> {
        let on_second_target = self.on_second_target;
        let (task, project, events, cards, requests, first_work) = self
            .read_store(move |reader| {
                let task =
                    reader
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
                let mut events = reader.events(task_id)?;
                let mut requests = Vec::new();
                let mut first_work = None;
                if on_second_target {
                    requests = reader.task_pull_requests(task_id)?;
                    let of_second = second_target_events(&events);
                    first_work = card::first_work(&events, &of_second, &requests);
                    events = of_second;
                }
                Ok((
                    task,
                    project,
                    events,
                    reader.cards(task_id)?,
                    requests,
                    first_work,
                ))
            })
            .await?;
        let record = card::latest_pull_request(&events).map(|record| {
            let task_head = requests
                .into_iter()
                .find(|request| request.url.as_ref() == Some(&record.url))
                .map_or_else(|| record.head.clone(), |request| request.task_head);
            PullRequestRecord {
                task_head,
                ..record
            }
        });
        let mut state = TaskState {
            words: record.as_ref().map_or(HostWords::GITHUB, |record| {
                self.host_of(&record.url).words()
            }),
            review_html: None,
            task,
            project,
            events,
            cards,
            record,
            is_on_second_target: on_second_target,
            first_work,
        };
        if let Some(record) = &state.record {
            let is_own_change = record.task_head != record.head
                && self
                    .git(&state.project)
                    .is_own_change_for_second(task_id, &record.head)
                    .await?;
            let reviewed = if is_own_change {
                &record.task_head
            } else {
                &record.head
            };
            state.review_html = self.review_html(task_id, reviewed).await?;
        }
        Ok(state)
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

pub async fn check_code_host_token(
    kind: CodeHostKind,
    address: &str,
    token: &SecretText,
) -> Result<()> {
    match kind {
        CodeHostKind::GitLab => gitlab::account(address, token, web::ANSWER_TIMEOUT)
            .await
            .map(drop),
        CodeHostKind::AzureDevOps => azure::check_token(address, token, web::ANSWER_TIMEOUT).await,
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

async fn has_uncommitted_changes(git: &Git, task_id: TaskId) -> crewdeck_git::Result<bool> {
    let worktree = match git.open_worktree(task_id).await {
        Ok(worktree) => worktree,
        Err(crewdeck_git::Error::NotFound(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(!git.inspect(&worktree).await?.dirty_files.is_empty())
}

fn refused_reason(words: HostWords, reason: &str) -> String {
    format!(
        "{} refused the merge, and nothing was merged. {reason}",
        words.host
    )
}

fn ensure_task_is_here(state: &TaskState) -> Result<()> {
    if unsettled_move(&state.events).is_some() {
        return Err(crewdeck_store::Error::TaskMoving(state.task.id).into());
    }
    let moved_away = |event: &TaskEvent| matches!(event.kind, TaskEventKind::MovedAway { .. });
    if state.events.iter().any(moved_away) {
        return Err(crewdeck_store::Error::Invalid(
            "the task already moved to another computer".to_owned(),
        )
        .into());
    }
    Ok(())
}

fn moved_reason(status: &PullRequest, expected: &str) -> String {
    format!(
        "Nothing was merged. The {} moved from commit {} to {} after the card was shown.",
        status.words.request,
        card::short_head(expected),
        card::short_head(&status.head)
    )
}
