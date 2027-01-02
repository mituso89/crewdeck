mod agent_config;
mod attachments;
mod briefing;
mod cloud;
mod driver;
mod error;
mod permissions;
mod read_scope;
mod ssh_commands;

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewdeck_acp::{
    AgentRuntime, AgentSession, BuiltInTools, CheckRequest, CloseOutcome, GitHubTokens,
    McpServerSpec, ModelOption, Placement, ShellReportSpec, StartRequest, SteerMode,
};
use crewdeck_git::{Git, RemoteBranch, RemoteStart, ReviewDiffGuard, TaskWorktree};
use crewdeck_inbox::Inbox;
use crewdeck_mcp::{GrantId, McpServer, SessionGrant};
use crewdeck_store::{AssistantAction, MessageContent, NewAgentSession, StaysHere, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, Attachment, AttachmentId, CardId, CardShape, DecisionOption,
    FinishMode, InboxMessage, InboxMessageId, InboxRecipient, Project, ReviewRequest,
    SessionModels, SessionRole, SessionState, Task, TaskEvent, TaskId, TaskState, WorkerLocation,
    built_with_model, picture_refusal, same_model, saved_start, unsettled_move,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use agent_config::project_configures_agent_approval;
use attachments::has_picture;
pub use attachments::{AttachmentReader, attachment_label, attachment_parts};
use cloud::CloudSync;
use driver::{Claim, DriverParts, LiveMap, LiveSession, Registry, Reservation, Reserve, Slot};
pub use error::{Error, Result, error_chain};
use permissions::{
    BuilderPermissions, CardPermissions, PERMISSION_ENDED_AT_STOP, PERMISSION_ENDED_WITH_CREWMATE,
    ReviewerPermissions, escape_html,
};
use read_scope::ReadScope;

const MCP_SERVER_NAME: &str = "crewdeck";
const SHUTDOWN_START_WAIT: Duration = Duration::from_secs(5);
const REVIEW_CLEANUP_QUIT_WAIT: Duration = Duration::from_secs(1);
const SESSION_LOAD_ATTEMPTS: u32 = 3;
const SESSION_LOAD_RETRY_DELAY: Duration = Duration::from_millis(100);
pub(crate) const MAX_DELIVERY_ATTEMPTS: u32 = 3;
const REVIEW_TIME_LIMIT: Duration = Duration::from_secs(30 * 60);
const REVIEWER_CLOSE_TIMEOUT: Duration = Duration::from_secs(15);
const REVIEW_TIMEOUT_REASON: &str =
    "the review crewmate did not finish within 30 minutes; it was stopped without a verdict";
const REVIEW_TIMEOUT_REPORT: &str =
    "The review crewmate did not finish within 30 minutes. crewdeck stopped it without a verdict.";

const CLOUD_RETRY_OPTION: &str = "retry";
const CLOUD_NEW_OPTION: &str = "newWorker";
const CLOUD_STOP_OPTION: &str = "stop";

#[derive(Debug)]
pub struct CrewRuntime<R> {
    pub runtime: R,
    pub builder_model: Option<String>,
}

#[derive(Debug)]
struct StoredCrewRuntime<R> {
    runtime: Arc<R>,
    builder_model: Option<String>,
}

#[derive(Debug)]
pub struct CrewRuntimes<R> {
    entries: HashMap<AgentKind, StoredCrewRuntime<R>>,
}

impl<R: AgentRuntime> CrewRuntimes<R> {
    pub fn new(entries: impl IntoIterator<Item = CrewRuntime<R>>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|entry| {
                    let agent = entry.runtime.profile().agent;
                    (
                        agent,
                        StoredCrewRuntime {
                            runtime: Arc::new(entry.runtime),
                            builder_model: entry.builder_model,
                        },
                    )
                })
                .collect(),
        }
    }

    fn get(&self, agent: AgentKind) -> Option<&StoredCrewRuntime<R>> {
        self.entries.get(&agent)
    }

    async fn dropped_agents_ended(&self) {
        for entry in self.entries.values() {
            entry.runtime.dropped_agents().ended().await;
        }
    }
}

#[derive(Debug)]
pub struct CrewConfig {
    pub worktrees_dir: PathBuf,
    pub state_dir: PathBuf,
    pub data_dir: PathBuf,
    pub taken_over_in: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub task_id: TaskId,
    pub base: String,
    pub mode: Option<String>,
    pub prompt: String,
    pub attachments: Vec<AttachmentId>,
}

pub type CrewRecovery = (AgentSessionId, TaskId, ResumeOutcome);

#[derive(Debug)]
pub struct ReviewSpawn {
    pub session_id: AgentSessionId,
    pub task_id: TaskId,
    pub reviewer_agent: AgentKind,
    pub request: ReviewRequest,
    pub prompt: String,
    pub diff_guard: ReviewDiffGuard,
}

#[derive(Debug)]
pub enum ResumeOutcome {
    Resumed(crewdeck_types::AgentSession),
    ClosedTaskFinished { task_id: TaskId, state: TaskState },
    Failed(Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudReloadAnswer {
    Reached,
    StillUnreachable { reason: String },
    ClosedForNewWorker,
    Stopped,
}

#[derive(Debug, Clone)]
pub enum CrewEvent {
    Session {
        session_id: AgentSessionId,
        event: crewdeck_acp::SessionEvent,
    },
    MessageDelivered {
        session_id: AgentSessionId,
        message_id: InboxMessageId,
    },
    TurnEnded {
        session_id: AgentSessionId,
        outcome: crewdeck_acp::TurnOutcome,
    },
    TurnFailed {
        session_id: AgentSessionId,
        error: String,
    },
    SessionDied {
        session_id: AgentSessionId,
        reason: String,
    },
    SessionResumed {
        session_id: AgentSessionId,
    },
}

pub struct CrewSupervisor<R: AgentRuntime> {
    inner: Arc<Inner<R>>,
}

impl<R: AgentRuntime> Clone for CrewSupervisor<R> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct Inner<R: AgentRuntime> {
    store: Arc<Store>,
    inbox: Inbox,
    mcp: Arc<McpServer>,
    runtimes: CrewRuntimes<R>,
    config: CrewConfig,
    events: broadcast::Sender<CrewEvent>,
    live: LiveMap<R::Session>,
    shutting_down: Arc<AtomicBool>,
    checks: TaskTracker,
    quit: CancellationToken,
}

impl<R> CrewSupervisor<R>
where
    R: AgentRuntime + 'static,
    R::Session: Clone + 'static,
{
    pub fn new(
        store: Arc<Store>,
        mcp: Arc<McpServer>,
        runtimes: CrewRuntimes<R>,
        config: CrewConfig,
    ) -> Self {
        let (events, _) = broadcast::channel(256);
        crewdeck_git::allow_fetching_missing_files(&config.worktrees_dir);
        Self {
            inner: Arc::new(Inner {
                inbox: Inbox::new(Arc::clone(&store)),
                store,
                mcp,
                runtimes,
                config,
                events,
                live: Arc::new(Registry::new()),
                shutting_down: Arc::new(AtomicBool::new(false)),
                checks: TaskTracker::new(),
                quit: CancellationToken::new(),
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CrewEvent> {
        self.inner.events.subscribe()
    }

    #[must_use]
    pub fn worktrees_dir(&self) -> &Path {
        &self.inner.config.worktrees_dir
    }

    fn runtime_entry(&self, agent: AgentKind) -> Result<&StoredCrewRuntime<R>> {
        self.inner
            .runtimes
            .get(agent)
            .ok_or(Error::NoRuntime { agent })
    }

    async fn record_agent_config_warning(&self, task_id: TaskId, worktree: &Path) -> Result<()> {
        if project_configures_agent_approval(worktree).await {
            self.inner
                .store
                .writer()
                .record_agent_self_approval_configured(task_id)
                .await?;
        }
        Ok(())
    }

    pub async fn spawn(&self, request: SpawnRequest) -> Result<crewdeck_types::AgentSession> {
        self.spawn_with_action(request, None).await
    }

    pub async fn spawn_with_action(
        &self,
        request: SpawnRequest,
        assistant_action: Option<AssistantAction>,
    ) -> Result<crewdeck_types::AgentSession> {
        if request.prompt.trim().is_empty() {
            return Err(
                crewdeck_store::Error::Invalid("prompt must not be empty".to_owned()).into(),
            );
        }
        let task_id = request.task_id;
        let (task, project) = self.task_and_project(task_id).await?;
        if is_finished(task.state) {
            return Err(Error::TaskFinished {
                task_id,
                state: task.state,
            });
        }
        let sessions = self.sessions_for_task(task_id).await?;
        let events = self.events_for_task(task_id).await?;
        if unsettled_move(&events).is_some() {
            return Err(crewdeck_store::Error::TaskMoving(task_id).into());
        }
        let saved = saved_start(&events);
        let (agent, worker_location) = project.next_builder(&sessions, saved);
        let crew_runtime = self.runtime_entry(agent)?;
        if let Some(existing) = sessions.iter().find(|session| {
            session.role == SessionRole::Builder
                && matches!(session.state, SessionState::Active | SessionState::Dead)
        }) {
            return Err(Error::TaskHasOpenSession {
                task_id,
                session_id: existing.id,
            });
        }
        let session_was_started = sessions
            .iter()
            .any(|session| session.role == SessionRole::Builder);
        let git = Git::new(
            PathBuf::from(&project.repo_path),
            self.inner.config.worktrees_dir.clone(),
        );
        let cloud = worker_location == WorkerLocation::Cloud;
        let sends_picture = has_picture(&self.attachments(&request.attachments).await?);
        if sends_picture && let Some(reason) = picture_refusal(agent, worker_location, None) {
            return Err(Error::PicturesRefused(reason));
        }
        let cloud_repo = if cloud {
            self.before_the_cloud(task_id).await?;
            match git.remote_repo_id().await {
                Ok(repo) => Some(repo),
                Err(source) => return Err(Error::Cloud { task_id, source }),
            }
        } else {
            None
        };
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(source) => {
                if session_was_started
                    || !matches!(
                        source,
                        crewdeck_git::Error::NotFound(_) | crewdeck_git::Error::NotOwned { .. }
                    )
                {
                    return Err(self.no_worktree(&git, task_id, source).await);
                }
                let created = match saved {
                    Some(saved) => git.create_worktree_from_saved(task_id, saved).await,
                    None => git.create_worktree(task_id, &request.base).await,
                };
                match created {
                    Ok(worktree) => worktree,
                    Err(crewdeck_git::Error::AlreadyExists(_)) => git
                        .open_worktree(task_id)
                        .await
                        .map_err(|source| Error::Worktree { task_id, source })?,
                    Err(source) => return Err(self.no_worktree(&git, task_id, source).await),
                }
            }
        };
        let worktree = if session_was_started || saved.is_some() {
            worktree
        } else {
            git.move_unstarted_worktree(&worktree, &request.base)
                .await
                .map_err(|source| Error::Worktree { task_id, source })?
        };
        let sync = CloudSync {
            git,
            worktree: worktree.clone(),
        };
        let mut prompt =
            briefing::with_directions(&self.inner.store, project.id, request.prompt).await?;
        if let Some(repo) = &cloud_repo {
            let start = sync.start(&self.inner.store, session_was_started).await?;
            prompt = format!("{}\n\n{prompt}", cloud_preamble(repo, &worktree, &start));
        } else if latest_builder_ran_in_cloud(&sessions) {
            sync.sync(&self.inner.store).await?;
        }
        let cloud_sync = cloud.then_some(sync);
        let worktree_path = canonical_worktree_path(&worktree.path);
        self.record_agent_config_warning(task_id, &worktree_path)
            .await?;
        let session_id = AgentSessionId::new();
        let reservation = match driver::reserve(&self.inner.live, session_id) {
            Reserve::Reserved(reservation) => reservation,
            Reserve::ShuttingDown => return Err(Error::ShuttingDown),
            Reserve::Live | Reserve::Starting => return Err(Error::SessionStarting(session_id)),
        };
        let grant = self
            .inner
            .mcp
            .register_session(task_id, session_id, SessionRole::Builder)
            .await?;
        let mode = request.mode.clone();
        let checkout = BuilderCheckout {
            repo: PathBuf::from(&project.repo_path),
            cwd: worktree_path.clone(),
            branch: worktree.local_branch(),
        };
        let mut start = self
            .start_request(
                session_id,
                BuilderStart {
                    checkout,
                    model: builder_model(&project, agent, crew_runtime),
                    mode: request.mode,
                    github_tokens: github_tokens(&project),
                },
                &grant,
                crew_runtime,
            )
            .await;
        if let Some(repo) = cloud_repo {
            start = in_cloud(start, repo);
        }
        let started = match crew_runtime.runtime.new_session(start).await {
            Ok(started) => started,
            Err(source) => {
                self.inner.mcp.revoke(grant.id);
                return Err(match source {
                    refusal @ crewdeck_acp::Error::ModelRefused {
                        agent: AgentKind::Claude,
                        ..
                    } => Error::BuilderModelRefused { refusal },
                    source => Error::Agent { session_id, source },
                });
            }
        };
        let model = started
            .model
            .clone()
            .map(|reported| exact_model(typed_model(&project, agent), &reported));
        if model.is_none() && !cloud {
            if let Err(close_error) = started.session.close().await {
                tracing::warn!(%close_error, session_id = %session_id, "agent cleanup after unknown model refusal failed");
            }
            self.inner.mcp.revoke(grant.id);
            return Err(Error::AgentModelUnknown { session_id });
        }
        let accepts_pictures = started.session.accepts_pictures();
        if !cloud {
            self.remember_picture_support(agent, accepts_pictures).await;
        }
        if sends_picture
            && let Some(reason) = picture_refusal(agent, worker_location, Some(accepts_pictures))
        {
            if let Err(close_error) = started.session.close().await {
                tracing::warn!(%close_error, session_id = %session_id, "agent cleanup after picture refusal failed");
            }
            self.inner.mcp.revoke(grant.id);
            return Err(Error::PicturesRefused(reason));
        }
        let start_texts = if session_was_started || saved.is_some() {
            Vec::new()
        } else {
            crewdeck_hooks::start_texts(
                &self.inner.store,
                &self.inner.config.data_dir,
                &project,
                &task,
                &self.inner.quit,
            )
            .await
        };
        crewdeck_types::crash_point("crew.spawn.before-record");
        let row = self
            .inner
            .store
            .writer()
            .record_session_with_action(
                NewAgentSession {
                    id: session_id,
                    task_id,
                    agent: crew_runtime.runtime.profile().agent,
                    model,
                    mode,
                    acp_session_id: started.session.acp_session_id().to_owned(),
                    worktree_path: Some(worktree_path.to_string_lossy().into_owned()),
                    role: SessionRole::Builder,
                    worker_location,
                },
                MessageContent {
                    text: prompt,
                    attachments: request.attachments,
                },
                start_texts,
                assistant_action,
            )
            .await;
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                if let Err(close_error) = started.session.close().await {
                    tracing::warn!(%close_error, session_id = %session_id, "agent cleanup after session record failure failed");
                }
                self.inner.mcp.revoke(grant.id);
                if let crewdeck_store::Error::OpenSessionExists {
                    session_id: existing,
                    ..
                } = error
                {
                    return Err(Error::TaskHasOpenSession {
                        task_id,
                        session_id: existing,
                    });
                }
                return Err(error.into());
            }
        };
        crewdeck_types::crash_point("crew.spawn.after-record");
        self.start_driver(
            reservation,
            started,
            &grant,
            Refusal::MarkDead(
                "the crew supervisor shut down before the session started".to_owned(),
            ),
            DriverSetup {
                role: SessionRole::Builder,
                steer: crew_runtime.runtime.profile().steer,
                cloud_sync,
            },
        )
        .await?;
        Ok(row)
    }

    pub async fn models(&self, agent: AgentKind) -> Result<Vec<ModelOption>> {
        let crew_runtime = self.runtime_entry(agent)?;
        let dir = create_controlled_state_dir("model-check", AgentSessionId::new()).await?;
        let request = CheckRequest {
            cwd: dir.clone(),
            state_dir: dir.clone(),
        };
        let runtime = Arc::clone(&crew_runtime.runtime);
        let quit = self.inner.quit.clone();
        let check = self.inner.checks.spawn(async move {
            let result = quit.run_until_cancelled(runtime.check(request)).await;
            if let Err(error) = tokio::fs::remove_dir_all(&dir).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, dir = %dir.display(), "model check state cleanup failed");
            }
            result
        });
        match tokio::time::timeout(Duration::from_secs(30), check).await {
            Ok(Ok(Some(Ok(report)))) => Ok(report.models),
            Ok(Ok(Some(Err(source)))) => Err(Error::ModelCheck { source }),
            Ok(Ok(None)) => Err(Error::ShuttingDown),
            Ok(Err(error)) => Err(Error::Join(error)),
            Err(_) => Err(Error::ModelCheckTimeout),
        }
    }

    pub async fn reconcile_reviewers_at_startup(&self) -> Result<()> {
        let store = Arc::clone(&self.inner.store);
        let rows = match tokio::task::spawn_blocking(move || store.reader()?.open_sessions()).await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(error)) => return Err(error.into()),
            Err(error) => return Err(error.into()),
        };
        for row in rows {
            if row.role != SessionRole::Reviewer
                || driver::lock(&self.inner.live)
                    .sessions
                    .contains_key(&row.id)
            {
                continue;
            }
            if let Err(error) = self.close_stored_reviewer_session(&row).await {
                tracing::warn!(%error, session_id = %row.id, "stored reviewer close during startup reconciliation failed");
            }
            if row.state == SessionState::Active {
                self.inner
                    .store
                    .writer()
                    .set_session_state(
                        row.id,
                        SessionState::Dead,
                        Some("the review crewmate cannot resume after a restart; settle the task as done again for a fresh review".to_owned()),
                    )
                    .await?;
            }
            if let Err(error) = self.remove_stored_review_checkout(&row).await {
                tracing::warn!(%error, session_id = %row.id, "review checkout cleanup during startup reconciliation failed");
            }
        }
        Ok(())
    }

    pub async fn spawn_reviewer(&self, spawn: ReviewSpawn) -> Result<crewdeck_types::AgentSession> {
        if spawn.prompt.trim().is_empty() {
            return Err(
                crewdeck_store::Error::Invalid("prompt must not be empty".to_owned()).into(),
            );
        }
        let session_id = spawn.session_id;
        let clock = self.inner.store.clock();
        let review_limit = i64::try_from(REVIEW_TIME_LIMIT.as_millis()).unwrap_or(i64::MAX);
        let review_deadline = clock.now_ms().saturating_add(review_limit);
        let reservation = match driver::reserve(&self.inner.live, session_id) {
            Reserve::Reserved(reservation) => reservation,
            Reserve::ShuttingDown => return Err(Error::ShuttingDown),
            Reserve::Live | Reserve::Starting => return Err(Error::SessionStarting(session_id)),
        };
        let cancellation = reservation.cancellation().child_token();
        let startup_cancellation = cancellation.clone();
        let crew = self.clone();
        let startup = tokio::spawn(async move {
            crew.spawn_reviewer_startup(spawn, reservation, startup_cancellation, review_deadline)
                .await
        });
        let cancel_on_drop = cancellation.drop_guard();
        let result = match startup.await {
            Ok(result) => result,
            Err(error) => Err(Error::Join(error)),
        };
        cancel_on_drop.disarm();
        result
    }

    async fn spawn_reviewer_startup(
        &self,
        spawn: ReviewSpawn,
        reservation: Reservation<R::Session>,
        cancellation: CancellationToken,
        review_deadline: i64,
    ) -> Result<crewdeck_types::AgentSession> {
        let ReviewSpawn {
            session_id,
            task_id,
            reviewer_agent: agent,
            mut request,
            prompt,
            diff_guard,
        } = spawn;
        if cancellation.is_cancelled() {
            self.remove_review_diff(session_id).await;
            return Err(Error::ShuttingDown);
        }
        let crew_runtime = match self.runtime_entry(agent) {
            Ok(runtime) => runtime,
            Err(error) => {
                self.remove_review_diff(session_id).await;
                return Err(error);
            }
        };
        let (task, project) = match self.task_and_project(task_id).await {
            Ok(found) => found,
            Err(error) => {
                self.remove_review_diff(session_id).await;
                return Err(error);
            }
        };
        let built_with = async {
            let store = Arc::clone(&self.inner.store);
            let head = request.head.clone();
            let read = move || store.reader()?.review_builders(task_id, &head);
            Ok::<_, Error>(tokio::task::spawn_blocking(read).await??)
        };
        let (sessions, models) = match built_with.await {
            Ok(found) => found,
            Err(error) => {
                self.remove_review_diff(session_id).await;
                return Err(error);
            }
        };
        let prompt = match briefing::with_directions(&self.inner.store, project.id, prompt).await {
            Ok(prompt) => prompt,
            Err(error) => {
                self.remove_review_diff(session_id).await;
                return Err(error);
            }
        };
        if is_finished(task.state) {
            self.remove_review_diff(session_id).await;
            return Err(Error::TaskFinished {
                task_id,
                state: task.state,
            });
        }
        let git = Git::new(
            PathBuf::from(&project.repo_path),
            self.inner.config.worktrees_dir.clone(),
        );
        let planned_checkout = self
            .inner
            .config
            .worktrees_dir
            .join("reviews")
            .join(session_id.to_string());
        if cancellation.is_cancelled() {
            self.cleanup_review_startup(task_id, session_id, &git, &planned_checkout, None)
                .await;
            return Err(Error::ShuttingDown);
        }
        if let Err(error) = self.close_dead_reviewers(task_id).await {
            self.cleanup_review_startup(task_id, session_id, &git, &planned_checkout, None)
                .await;
            return Err(error);
        }
        let diff_path = git
            .review_diff_path(&session_id.to_string())
            .map_err(|source| Error::Worktree { task_id, source })?;
        let checkout = match git
            .create_review_checkout(&session_id.to_string(), &request.head)
            .await
        {
            Ok(checkout) => checkout,
            Err(source) => {
                self.cleanup_review_startup(task_id, session_id, &git, &planned_checkout, None)
                    .await;
                return Err(Error::Worktree { task_id, source });
            }
        };
        if !diff_path.is_file() {
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, None)
                .await;
            return Err(Error::Worktree {
                task_id,
                source: crewdeck_git::Error::Invalid(
                    "the review diff artifact is missing".to_owned(),
                ),
            });
        }
        let state_dir = match create_controlled_state_dir("review", session_id).await {
            Ok(state_dir) => state_dir,
            Err(error) => {
                self.cleanup_review_startup(task_id, session_id, &git, &checkout, None)
                    .await;
                return Err(error);
            }
        };
        let grant = match self
            .inner
            .mcp
            .register_session(task_id, session_id, SessionRole::Reviewer)
            .await
        {
            Ok(grant) => grant,
            Err(error) => {
                self.cleanup_review_startup(task_id, session_id, &git, &checkout, None)
                    .await;
                return Err(error.into());
            }
        };
        let prompt = format!(
            "{prompt}\n\nThe checkout path is `{}`. Read and search files with absolute paths inside that folder.",
            checkout.display()
        );
        let start = self.reviewer_start_request(
            &checkout,
            &diff_path,
            &state_dir,
            request.reviewer_model.clone(),
            &grant,
            github_tokens(&project),
        );
        enum StartWait<T> {
            Finished(T),
            Cancelled,
        }
        let new_session = crew_runtime.runtime.new_session(start);
        tokio::pin!(new_session);
        let wait = tokio::select! {
            started = &mut new_session => StartWait::Finished(started),
            () = cancellation.cancelled() => StartWait::Cancelled,
        };
        let (started, interruption) = match wait {
            StartWait::Finished(started) => (started, None),
            StartWait::Cancelled => (new_session.await, Some(Error::ShuttingDown)),
        };
        let started = match started {
            Ok(started) => started,
            Err(source) => {
                self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                    .await;
                if let Some(error) = interruption {
                    return Err(error);
                }
                if matches!(&source, crewdeck_acp::Error::StartupTimeout) {
                    return Err(Error::ReviewStartupTimeout { session_id });
                }
                return Err(Error::Agent { session_id, source });
            }
        };
        if let Some(error) = interruption {
            if let Err(close_error) = self
                .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                .await
            {
                tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after interrupted startup failed");
            }
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                .await;
            return Err(error);
        }
        if cancellation.is_cancelled() {
            if let Err(close_error) = self
                .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                .await
            {
                tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after startup cancellation failed");
            }
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                .await;
            return Err(Error::ShuttingDown);
        }
        let Some(reviewer_model) = started.model.clone() else {
            if let Err(close_error) = self
                .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                .await
            {
                tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after unknown model refusal failed");
            }
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                .await;
            return Err(Error::AgentModelUnknown { session_id });
        };
        if built_with_model(&sessions, &models, &reviewer_model)
            || request
                .builder_model
                .as_deref()
                .is_some_and(|builder| same_model(builder, &reviewer_model))
        {
            if let Err(close_error) = self
                .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                .await
            {
                tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after same-model refusal failed");
            }
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                .await;
            return Err(Error::ReviewerModelIsBuilder {
                model: reviewer_model,
            });
        }
        request.reviewer_model = reviewer_model.clone();
        let content = match self.sent_task_attachments(task_id).await {
            Ok(attachments) => {
                review_content(prompt, attachments, started.session.accepts_pictures())
            }
            Err(error) => {
                if let Err(close_error) = self
                    .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                    .await
                {
                    tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after attachment read failure failed");
                }
                self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                    .await;
                return Err(error);
            }
        };
        let row = self
            .inner
            .store
            .writer()
            .record_review_session(
                NewAgentSession {
                    id: session_id,
                    task_id,
                    agent: crew_runtime.runtime.profile().agent,
                    model: Some(reviewer_model),
                    mode: None,
                    acp_session_id: started.session.acp_session_id().to_owned(),
                    worktree_path: Some(checkout.to_string_lossy().into_owned()),
                    role: SessionRole::Reviewer,
                    worker_location: WorkerLocation::Local,
                },
                request,
            )
            .await;
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                if let Err(close_error) = self
                    .close_untracked_reviewer_session(session_id, started.session, &checkout, agent)
                    .await
                {
                    tracing::warn!(%close_error, session_id = %session_id, "review agent cleanup after session record failure failed");
                }
                self.cleanup_review_startup(task_id, session_id, &git, &checkout, Some(grant.id))
                    .await;
                if let crewdeck_store::Error::OpenSessionExists {
                    session_id: existing,
                    ..
                } = error
                {
                    return Err(Error::TaskHasOpenSession {
                        task_id,
                        session_id: existing,
                    });
                }
                return Err(error.into());
            }
        };
        if let Err(error) = self
            .inner
            .inbox
            .post_user_text(InboxRecipient::CrewSession { session_id }, content)
            .await
        {
            let close_result = self
                .close_reviewer_agent_session(&row, Some(started.session))
                .await;
            self.inner.mcp.revoke(grant.id);
            let cleanup_result = self.remove_stored_review_checkout(&row).await;
            if close_result.is_err() || cleanup_result.is_err() {
                self.mark_dead(
                    session_id,
                    format!("the review crewmate startup could not be cleaned up: {error}"),
                    "This request ended when the crewmate was closed",
                )
                .await;
            } else if let Err(state_error) = self
                .mark_closed(
                    session_id,
                    format!("opening prompt could not be posted: {error}"),
                )
                .await
            {
                tracing::warn!(%state_error, session_id = %session_id, "reviewer startup failure state marker failed");
            }
            return Err(error.into());
        }
        let timeout_session = started.session.clone();
        if let Err(error) = self
            .start_driver(
                reservation,
                started,
                &grant,
                Refusal::MarkDead(
                    "the crew supervisor shut down before the review session started".to_owned(),
                ),
                DriverSetup {
                    role: SessionRole::Reviewer,
                    steer: crew_runtime.runtime.profile().steer,
                    cloud_sync: None,
                },
            )
            .await
        {
            self.cleanup_review_startup(task_id, session_id, &git, &checkout, None)
                .await;
            return Err(error);
        }
        self.start_review_timeout(session_id, timeout_session, review_deadline);
        diff_guard.disarm();
        Ok(row)
    }

    pub async fn steer(
        &self,
        session_id: AgentSessionId,
        text: impl Into<MessageContent>,
    ) -> Result<InboxMessage> {
        self.steer_with_action(session_id, text, None).await
    }

    pub async fn steer_with_action(
        &self,
        session_id: AgentSessionId,
        content: impl Into<MessageContent>,
        assistant_action: Option<AssistantAction>,
    ) -> Result<InboxMessage> {
        let content = content.into();
        let session = self.session_row(session_id).await?;
        if session.state == SessionState::Closed {
            return Err(Error::SessionClosed(session_id));
        }
        if has_picture(&self.attachments(&content.attachments).await?) {
            let live = match driver::lock(&self.inner.live).sessions.get(&session_id) {
                Some(Slot::Live(live)) => Some(live.session.accepts_pictures()),
                _ => None,
            };
            let accepts = match live {
                Some(accepts) => Some(accepts),
                None => self.picture_support(session.agent).await?,
            };
            if let Some(reason) = picture_refusal(session.agent, session.worker_location, accepts) {
                return Err(Error::PicturesRefused(reason));
            }
        }
        if session.worker_location == WorkerLocation::Cloud {
            self.before_the_cloud(session.task_id).await?;
        }
        Ok(self
            .inner
            .inbox
            .steer_crew_session_with_action(session_id, content, assistant_action)
            .await?)
    }

    async fn no_worktree(&self, git: &Git, task_id: TaskId, source: crewdeck_git::Error) -> Error {
        let commits_not_here = self.inner.config.taken_over_in.is_some()
            && match &source {
                crewdeck_git::Error::NotFound(_) => {
                    matches!(git.has_recorded_base(task_id).await, Ok(false))
                }
                crewdeck_git::Error::SavedWorkMissing { .. }
                | crewdeck_git::Error::SavedWorkChanged { .. } => true,
                _ => false,
            };
        if commits_not_here {
            Error::CommitsNotHere(task_id)
        } else {
            Error::Worktree { task_id, source }
        }
    }

    async fn before_the_cloud(&self, task_id: TaskId) -> Result<()> {
        match self.inner.store.before_leaving().await {
            Ok(()) => Ok(()),
            Err(stays) => Err(self.hold_back(task_id, stays).await),
        }
    }

    async fn hold_back(&self, task_id: TaskId, stays: StaysHere) -> Error {
        let store = &self.inner.store;
        let mut held = store.writer().hold_back_task(task_id, &stays).await;
        if store.may_leave().await.is_ok() {
            held = store.writer().let_tasks_go_on().await;
        }
        if let Err(error) = held {
            tracing::warn!(%error, %task_id, "the waiting task could not be marked");
        }
        Error::StaysHere(stays)
    }

    pub async fn interrupt(&self, session_id: AgentSessionId) -> Result<()> {
        let session = match driver::lock(&self.inner.live).sessions.get(&session_id) {
            Some(Slot::Live(live)) => Some(live.session.clone()),
            _ => None,
        };
        let Some(session) = session else {
            return Err(Error::SessionNotLive(session_id));
        };
        session
            .cancel()
            .await
            .map_err(|source| Error::Agent { session_id, source })
    }

    pub async fn stop_unfinished_review(
        &self,
        session_id: AgentSessionId,
        reason: String,
        report: Option<String>,
    ) -> Result<bool> {
        let claimed = self
            .inner
            .store
            .writer()
            .close_unfinished_review(session_id, reason.clone(), report)
            .await?;
        if !claimed {
            return Ok(false);
        }
        self.close_with_reason(session_id, reason).await?;
        Ok(true)
    }

    fn start_review_timeout(&self, session_id: AgentSessionId, session: R::Session, deadline: i64) {
        let clock = self.inner.store.clock();
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            tokio::select! {
                () = clock.sleep_until(deadline) => {}
                () = session.wait_closed() => return,
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let crew = CrewSupervisor { inner };
            if let Err(error) = crew
                .stop_unfinished_review(
                    session_id,
                    REVIEW_TIMEOUT_REASON.to_owned(),
                    Some(REVIEW_TIMEOUT_REPORT.to_owned()),
                )
                .await
            {
                tracing::warn!(%error, session_id = %session_id, "review timeout close failed");
            }
        });
    }

    pub async fn resume_all(&self) -> Result<Vec<(AgentSessionId, ResumeOutcome)>> {
        let store = Arc::clone(&self.inner.store);
        let rows = match tokio::task::spawn_blocking(move || store.reader()?.open_sessions()).await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(error)) => return Err(error.into()),
            Err(error) => return Err(error.into()),
        };
        let mut results = Vec::new();
        for row in rows {
            if driver::lock(&self.inner.live)
                .sessions
                .contains_key(&row.id)
            {
                continue;
            }
            let outcome = match self.recover(row.id).await {
                Ok(session) => ResumeOutcome::Resumed(session),
                Err(Error::SessionStarting(_)) => continue,
                Err(Error::TaskFinished { task_id, state }) => {
                    ResumeOutcome::ClosedTaskFinished { task_id, state }
                }
                Err(error) => ResumeOutcome::Failed(error),
            };
            results.push((row.id, outcome));
        }
        Ok(results)
    }

    pub async fn recover_after_restart(&self) -> Result<Vec<CrewRecovery>> {
        let store = Arc::clone(&self.inner.store);
        let rows = match tokio::task::spawn_blocking(move || store.reader()?.open_sessions()).await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(error)) => return Err(error.into()),
            Err(error) => return Err(error.into()),
        };
        let mut results = Vec::new();
        for row in rows {
            if row.state != SessionState::Active {
                if row.state == SessionState::Dead
                    && let Err(error) = self
                        .expire_permission_cards(row.id, PERMISSION_ENDED_AT_STOP)
                        .await
                {
                    tracing::warn!(%error, session_id = %row.id, "dead session permission sweep failed");
                }
                continue;
            }
            if driver::lock(&self.inner.live)
                .sessions
                .contains_key(&row.id)
            {
                continue;
            }
            if self.inner.runtimes.get(row.agent).is_none() {
                let reason = format!("crewdeck restarted without a {} crew runtime", row.agent);
                self.mark_dead(row.id, reason.clone(), PERMISSION_ENDED_AT_STOP)
                    .await;
                results.push((
                    row.id,
                    row.task_id,
                    ResumeOutcome::Failed(Error::WrongAgent {
                        session_id: row.id,
                        agent: row.agent,
                    }),
                ));
                continue;
            }
            let outcome = match self.recover_impl(row.id, true).await {
                Ok(session) => ResumeOutcome::Resumed(session),
                Err(Error::SessionStarting(_)) => continue,
                Err(Error::TaskFinished { task_id, state }) => {
                    ResumeOutcome::ClosedTaskFinished { task_id, state }
                }
                Err(error) => ResumeOutcome::Failed(error),
            };
            results.push((row.id, row.task_id, outcome));
        }
        Ok(results)
    }

    pub async fn recover(
        &self,
        session_id: AgentSessionId,
    ) -> Result<crewdeck_types::AgentSession> {
        self.recover_impl(session_id, false).await
    }

    async fn recover_impl(
        &self,
        session_id: AgentSessionId,
        restart: bool,
    ) -> Result<crewdeck_types::AgentSession> {
        let reservation = match driver::reserve(&self.inner.live, session_id) {
            Reserve::Reserved(reservation) => reservation,
            Reserve::Live => return self.session_row(session_id).await,
            Reserve::Starting => return Err(Error::SessionStarting(session_id)),
            Reserve::ShuttingDown => return Err(Error::ShuttingDown),
        };
        let mut row = self.session_row(session_id).await?;
        if row.state == SessionState::Closed {
            return Err(Error::SessionClosed(session_id));
        }
        let Some(crew_runtime) = self.inner.runtimes.get(row.agent) else {
            return Err(Error::WrongAgent {
                session_id,
                agent: row.agent,
            });
        };
        let permission_reason = if restart {
            PERMISSION_ENDED_AT_STOP
        } else {
            PERMISSION_ENDED_WITH_CREWMATE
        };
        if row.role == SessionRole::Reviewer {
            let reason = "the review crewmate cannot resume after a restart; settle the task as done again for a fresh review".to_owned();
            if let Err(error) = self.close_stored_reviewer_session(&row).await {
                tracing::warn!(%error, session_id = %row.id, "stored reviewer close during recovery refusal failed");
            }
            self.mark_dead(session_id, reason, permission_reason).await;
            if let Err(error) = self.remove_stored_review_checkout(&row).await {
                tracing::warn!(%error, session_id = %row.id, "review checkout cleanup during recovery refusal failed");
            }
            return Err(Error::ReviewerNotResumable(session_id));
        }
        let (task, project) = match self.task_and_project(row.task_id).await {
            Ok(pair) => pair,
            Err(error) => {
                self.mark_dead(
                    session_id,
                    death_reason(restart, error_chain(&error)),
                    permission_reason,
                )
                .await;
                return Err(error);
            }
        };
        if is_finished(task.state) {
            return Err(self.close_for_finished_task(&task, session_id).await);
        }
        if unsettled_move(&self.events_for_task(task.id).await?).is_some() {
            self.mark_closed(
                session_id,
                "the task is on its way to another computer".to_owned(),
            )
            .await?;
            return Err(crewdeck_store::Error::TaskMoving(task.id).into());
        }
        if row.worker_location == WorkerLocation::Cloud
            && let Err(stays) = self.inner.store.before_leaving().await
        {
            self.mark_dead(
                session_id,
                death_reason(restart, stays.to_string()),
                permission_reason,
            )
            .await;
            return Err(self.hold_back(task.id, stays).await);
        }
        let git = Git::new(
            PathBuf::from(&project.repo_path),
            self.inner.config.worktrees_dir.clone(),
        );
        let worktree = match git.open_worktree(row.task_id).await {
            Ok(worktree) => worktree,
            Err(source) => {
                let error = Error::Worktree {
                    task_id: row.task_id,
                    source,
                };
                self.mark_dead(
                    session_id,
                    death_reason(restart, error_chain(&error)),
                    permission_reason,
                )
                .await;
                return Err(error);
            }
        };
        let worktree_path = canonical_worktree_path(&worktree.path);
        let found = worktree_path.to_string_lossy().into_owned();
        let stored = row.worktree_path.as_deref().map(|path| {
            canonical_worktree_path(Path::new(path))
                .to_string_lossy()
                .into_owned()
        });
        if stored.as_deref() != Some(found.as_str()) {
            let error = Error::WorktreeMismatch {
                session_id,
                stored: row.worktree_path.clone().unwrap_or_default(),
                found,
            };
            self.mark_dead(
                session_id,
                death_reason(restart, error_chain(&error)),
                permission_reason,
            )
            .await;
            return Err(error);
        }
        self.record_agent_config_warning(row.task_id, &worktree_path)
            .await?;
        if let Err(error) = self
            .expire_permission_cards(session_id, permission_reason)
            .await
        {
            self.mark_dead(
                session_id,
                death_reason(restart, error_chain(&error)),
                permission_reason,
            )
            .await;
            return Err(error);
        }
        let recipient = InboxRecipient::CrewSession { session_id };
        let pending = self.inner.inbox.unacknowledged(&recipient).await?;
        if let Some(message) = pending
            .iter()
            .find(|message| message.delivery_attempts >= MAX_DELIVERY_ATTEMPTS)
        {
            let reason = delivery_limit_reason(message);
            self.mark_dead(session_id, reason.clone(), permission_reason)
                .await;
            return Err(Error::DeliveryExhausted(reason));
        }
        if self
            .session_models(row.task_id)
            .await?
            .was_refused(&session_id)
            && let Some(model) = builder_model(&project, row.agent, crew_runtime)
        {
            row = self
                .inner
                .store
                .writer()
                .update_session_settings(session_id, model, row.mode.clone())
                .await?;
        }
        let grant = match self
            .inner
            .mcp
            .register_session(row.task_id, session_id, row.role)
            .await
        {
            Ok(grant) => grant,
            Err(error) => {
                let error = Error::from(error);
                self.mark_dead(
                    session_id,
                    death_reason(restart, error_chain(&error)),
                    permission_reason,
                )
                .await;
                return Err(error);
            }
        };
        let (cloud_repo, cloud_sync) = match row.worker_location {
            WorkerLocation::Cloud => match git.remote_repo_id().await {
                Ok(repo) => (
                    Some(repo),
                    Some(CloudSync {
                        git: git.clone(),
                        worktree: worktree.clone(),
                    }),
                ),
                Err(source) => {
                    let error = Error::Cloud {
                        task_id: row.task_id,
                        source,
                    };
                    self.mark_dead(
                        session_id,
                        death_reason(restart, error_chain(&error)),
                        permission_reason,
                    )
                    .await;
                    return Err(error);
                }
            },
            WorkerLocation::Local => (None, None),
        };
        let checkout = BuilderCheckout {
            repo: PathBuf::from(&project.repo_path),
            cwd: worktree_path.clone(),
            branch: worktree.local_branch(),
        };
        let mut start = self
            .start_request(
                session_id,
                BuilderStart {
                    checkout: checkout.clone(),
                    model: Some(row.model.clone()),
                    mode: row.mode.clone(),
                    github_tokens: github_tokens(&project),
                },
                &grant,
                crew_runtime,
            )
            .await;
        if let Some(repo) = cloud_repo {
            start = in_cloud(start, repo);
        }
        let loaded = self
            .load_session_with_retries(start, row.acp_session_id.clone(), &crew_runtime.runtime)
            .await;
        let mut fresh = false;
        let started = match loaded {
            Err(source @ crewdeck_acp::Error::Rpc { .. })
                if row.state == SessionState::Active
                    && row.worker_location == WorkerLocation::Local =>
            {
                match self.finished_a_turn(session_id).await {
                    Ok(false) => {
                        fresh = true;
                        self.start_fresh(
                            session_id,
                            &row,
                            checkout,
                            &grant,
                            crew_runtime,
                            github_tokens(&project),
                        )
                        .await
                    }
                    Ok(true) => Err(Error::Agent { session_id, source }),
                    Err(error) => Err(error),
                }
            }
            other => other.map_err(|source| Error::Agent { session_id, source }),
        };
        let mut started = match started {
            Ok(started) => started,
            Err(error) => {
                self.inner.mcp.revoke(grant.id);
                let cause = match &error {
                    Error::Agent {
                        source:
                            refusal @ crewdeck_acp::Error::ModelRefused {
                                agent: AgentKind::Claude,
                                ..
                            },
                        ..
                    } => {
                        self.mark_model_refused(session_id).await;
                        error::builder_stopped_reason(refusal)
                    }
                    Error::Agent { source, .. } => source.to_string(),
                    other => other.to_string(),
                };
                let reason = if row.worker_location == WorkerLocation::Cloud {
                    match self.ask_about_cloud_session(session_id, &cause).await {
                        Ok(()) => {
                            format!("{cause}; crewdeck asked the user on a card what to do next")
                        }
                        Err(error) => {
                            tracing::warn!(%error, session_id = %session_id, "the cloud reload card could not be posted");
                            cause
                        }
                    }
                } else {
                    cause
                };
                self.mark_dead(session_id, death_reason(restart, reason), permission_reason)
                    .await;
                return Err(error);
            }
        };
        if !fresh {
            while started.events.try_recv().is_ok() {}
            if let Some(model) = started.model.clone()
                && let Err(error) = self
                    .inner
                    .store
                    .writer()
                    .record_loaded_model_identity(session_id, model)
                    .await
            {
                self.inner.mcp.revoke(grant.id);
                if let Err(detach_error) = started.session.detach().await {
                    tracing::warn!(%detach_error, session_id = %session_id, "agent cleanup after model identity record failure failed");
                }
                self.mark_dead(
                    session_id,
                    death_reason(restart, error.to_string()),
                    permission_reason,
                )
                .await;
                return Err(error.into());
            }
        }
        if row.worker_location == WorkerLocation::Local {
            self.remember_picture_support(row.agent, started.session.accepts_pictures())
                .await;
        }
        let mut result = row.clone();
        started
            .session
            .acp_session_id()
            .clone_into(&mut result.acp_session_id);
        if row.state == SessionState::Dead {
            if let Err(error) = self
                .inner
                .store
                .writer()
                .set_session_state(session_id, SessionState::Active, Some("resumed".to_owned()))
                .await
            {
                self.inner.mcp.revoke(grant.id);
                if let Err(detach_error) = started.session.detach().await {
                    tracing::warn!(%detach_error, session_id = %session_id, "agent cleanup after resume failure failed");
                }
                self.mark_dead(
                    session_id,
                    death_reason(restart, error.to_string()),
                    permission_reason,
                )
                .await;
                return Err(error.into());
            }
            result.state = SessionState::Active;
        }
        if row.state == SessionState::Active
            && let Err(error) = self
                .inner
                .store
                .writer()
                .record_session_resumed(session_id)
                .await
        {
            tracing::warn!(%error, session_id = %session_id, "session resume event could not be recorded");
        }
        self.start_driver(
            reservation,
            started,
            &grant,
            Refusal::Detach,
            DriverSetup {
                role: SessionRole::Builder,
                steer: crew_runtime.runtime.profile().steer,
                cloud_sync,
            },
        )
        .await?;
        driver::emit(&self.inner.events, CrewEvent::SessionResumed { session_id });
        Ok(result)
    }

    pub async fn close(&self, session_id: AgentSessionId) -> Result<()> {
        self.close_with_reason(session_id, "closed by the assistant".to_owned())
            .await
    }

    async fn close_with_reason(&self, session_id: AgentSessionId, reason: String) -> Result<()> {
        let row = self.session_row(session_id).await?;
        let reviewer = row.role == SessionRole::Reviewer;
        let (_reservation, live) = loop {
            let mut changed = std::pin::pin!(self.inner.live.changed.notified());
            changed.as_mut().enable();
            match driver::claim(&self.inner.live, session_id) {
                Claim::Claimed(reservation, live) => break (reservation, live),
                Claim::Starting if reviewer => self
                    .inner
                    .quit
                    .run_until_cancelled(changed)
                    .await
                    .ok_or(Error::ShuttingDown)?,
                Claim::Starting => return Err(Error::SessionStarting(session_id)),
                Claim::ShuttingDown => return Err(Error::ShuttingDown),
            }
        };
        if reviewer
            && live.is_none()
            && self.session_row(session_id).await?.state == SessionState::Closed
        {
            return Ok(());
        }
        let (close_result, join_result) = if let Some(live) = live {
            live.stop.store(true, Ordering::SeqCst);
            if live.control.send(()).is_err() {
                tracing::warn!(session_id = %session_id, "session driver was already stopped");
            }
            let close_result = if reviewer {
                self.close_reviewer_agent_session(&row, Some(live.session))
                    .await
            } else {
                live.session
                    .close()
                    .await
                    .map(|_| ())
                    .map_err(|source| Error::Agent { session_id, source })
            };
            self.inner.mcp.revoke(live.grant);
            let join_result = live.driver.await.map(|_| ()).map_err(Error::from);
            (close_result, join_result)
        } else {
            let close_result = if reviewer {
                self.close_reviewer_agent_session(&row, None).await
            } else {
                Ok(())
            };
            (close_result, Ok(()))
        };
        let expiry_result = self
            .expire_permission_cards(
                session_id,
                "This request ended when the crewmate was closed",
            )
            .await;
        let cleanup_result = if reviewer {
            self.remove_stored_review_checkout(&row).await
        } else {
            Ok(())
        };
        if let Err(Error::ShuttingDown) = cleanup_result {
            return cleanup_result;
        }
        let state_result = if reviewer && let Err(error) = &close_result {
            self.mark_dead(
                session_id,
                format!("the review crewmate could not be closed: {error}"),
                "This request ended when the crewmate was closed",
            )
            .await;
            Ok(())
        } else if reviewer && let Err(error) = &cleanup_result {
            self.mark_dead(
                session_id,
                format!("the review crewmate artifacts could not be removed: {error}"),
                "This request ended when the crewmate was closed",
            )
            .await;
            Ok(())
        } else {
            self.mark_closed(session_id, reason).await
        };
        close_result
            .and(join_result)
            .and(expiry_result)
            .and(cleanup_result)
            .and(state_result)
    }

    async fn mark_closed(&self, session_id: AgentSessionId, reason: String) -> Result<()> {
        self.inner
            .store
            .writer()
            .set_session_state_with_permission_expiry(
                session_id,
                SessionState::Closed,
                Some(reason),
                Some("This request ended when the crewmate was closed".to_owned()),
            )
            .await?;
        Ok(())
    }

    pub fn stop_deliveries(&self) {
        self.inner.quit.cancel();
        self.inner
            .live
            .deliveries_stopped
            .store(true, Ordering::SeqCst);
        crewdeck_git::stop_fetching_missing_files(self.worktrees_dir());
    }

    pub async fn shutdown(&self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        self.inner.quit.cancel();
        crewdeck_git::stop_fetching_missing_files(self.worktrees_dir());
        self.inner.checks.close();
        self.inner.checks.wait().await;
        self.finish_sessions().await;
        self.inner.runtimes.dropped_agents_ended().await;
        crewdeck_git::end_fetching_missing_files(self.worktrees_dir()).await;
        crewdeck_git::end_checked_calls(self.worktrees_dir()).await;
    }

    async fn finish_sessions(&self) {
        let deadline = tokio::time::Instant::now() + SHUTDOWN_START_WAIT;
        loop {
            let mut changed = std::pin::pin!(self.inner.live.changed.notified());
            changed.as_mut().enable();
            let drained = driver::drain_for_shutdown(&self.inner.live);
            for (session_id, live) in drained.live {
                self.finish_live(session_id, live).await;
            }
            if !drained.starting {
                return;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                tracing::warn!("agent starts were still in flight when shutdown stopped waiting");
                return;
            }
        }
    }

    async fn finish_live(&self, session_id: AgentSessionId, live: LiveSession<R::Session>) {
        let agent_exited = live.session.is_closed();
        if live.control.send(()).is_err() {
            tracing::warn!(session_id = %session_id, "session driver was already stopped");
        }
        let reviewer = live.role == SessionRole::Reviewer;
        let ended = if reviewer {
            let ended = live.driver.await;
            let result = match self.session_row(session_id).await {
                Ok(row) => {
                    self.close_reviewer_agent_session(&row, Some(live.session))
                        .await
                }
                Err(error) => {
                    tracing::warn!(%error, session_id = %session_id, "reviewer row read during shutdown failed");
                    live.session
                        .close()
                        .await
                        .map(|_| ())
                        .map_err(|source| Error::Agent { session_id, source })
                }
            };
            if let Err(error) = result {
                tracing::warn!(%error, session_id = %session_id, "reviewer shutdown close failed");
            }
            self.inner.mcp.revoke(live.grant);
            ended
        } else {
            if let Err(error) = live.session.detach().await {
                tracing::warn!(%error, session_id = %session_id, "builder shutdown detach failed");
            }
            self.inner.mcp.revoke(live.grant);
            live.driver.await
        };
        match ended {
            Ok(interrupted) if !reviewer && !agent_exited => {
                self.return_deliveries(session_id, interrupted).await;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, session_id = %session_id, "session driver join failed");
            }
        }
        if reviewer {
            remove_review_leftovers(session_id).await;
        }
        if let Err(error) = self
            .expire_permission_cards(session_id, PERMISSION_ENDED_AT_STOP)
            .await
        {
            tracing::warn!(%error, session_id = %session_id, "permission card expiry at shutdown failed");
        }
    }

    async fn return_deliveries(
        &self,
        session_id: AgentSessionId,
        interrupted: Vec<InboxMessageId>,
    ) {
        for message_id in interrupted {
            if let Err(error) = self
                .inner
                .store
                .writer()
                .return_inbox_delivery(message_id)
                .await
            {
                tracing::warn!(%error, session_id = %session_id, message_id = %message_id, "interrupted delivery could not be returned");
            }
        }
    }

    async fn load_session_with_retries(
        &self,
        start: StartRequest,
        acp_session_id: String,
        runtime: &R,
    ) -> crewdeck_acp::Result<crewdeck_acp::Started<R::Session>> {
        let mut delay = SESSION_LOAD_RETRY_DELAY;
        let mut attempt = 0;
        loop {
            attempt += 1;
            match runtime
                .load_session(start.clone(), acp_session_id.clone())
                .await
            {
                Err(error)
                    if transient_session_load_error(&error) && attempt < SESSION_LOAD_ATTEMPTS =>
                {
                    tracing::warn!(%error, attempt, "crew session load failed; retrying");
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2);
                }
                result => return result,
            }
        }
    }

    async fn finished_a_turn(&self, session_id: AgentSessionId) -> Result<bool> {
        let store = Arc::clone(&self.inner.store);
        let recipient = InboxRecipient::CrewSession { session_id };
        Ok(tokio::task::spawn_blocking(move || {
            store.reader()?.has_acknowledged_inbox_message(&recipient)
        })
        .await??)
    }

    async fn attachments(&self, ids: &[AttachmentId]) -> Result<Vec<Attachment>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let store = Arc::clone(&self.inner.store);
        let ids = ids.to_vec();
        Ok(tokio::task::spawn_blocking(move || store.reader()?.attachments(&ids)).await??)
    }

    async fn sent_task_attachments(&self, task_id: TaskId) -> Result<Vec<Attachment>> {
        let store = Arc::clone(&self.inner.store);
        Ok(tokio::task::spawn_blocking(move || {
            let reader = store.reader()?;
            reader.attachments(&reader.sent_task_attachments(task_id)?)
        })
        .await??)
    }

    async fn picture_support(&self, agent: AgentKind) -> Result<Option<bool>> {
        let store = Arc::clone(&self.inner.store);
        Ok(tokio::task::spawn_blocking(move || store.reader()?.picture_support(agent)).await??)
    }

    async fn remember_picture_support(&self, agent: AgentKind, accepts: bool) {
        if self
            .picture_support(agent)
            .await
            .is_ok_and(|known| known == Some(accepts))
        {
            return;
        }
        if let Err(error) = self
            .inner
            .store
            .writer()
            .record_picture_support(agent, accepts)
            .await
        {
            tracing::warn!(%error, %agent, "picture support could not be recorded");
        }
    }

    async fn start_fresh(
        &self,
        session_id: AgentSessionId,
        row: &crewdeck_types::AgentSession,
        checkout: BuilderCheckout,
        grant: &SessionGrant,
        crew_runtime: &StoredCrewRuntime<R>,
        github_tokens: GitHubTokens,
    ) -> Result<crewdeck_acp::Started<R::Session>> {
        let start = self
            .start_request(
                session_id,
                BuilderStart {
                    checkout,
                    model: Some(row.model.clone()),
                    mode: row.mode.clone(),
                    github_tokens,
                },
                grant,
                crew_runtime,
            )
            .await;
        let started = crew_runtime
            .runtime
            .new_session(start)
            .await
            .map_err(|source| Error::Agent { session_id, source })?;
        if let Err(error) = self
            .inner
            .store
            .writer()
            .replace_acp_session(
                session_id,
                started.session.acp_session_id(),
                started.model.clone(),
            )
            .await
        {
            if let Err(close_error) = started.session.close().await {
                tracing::warn!(%close_error, session_id = %session_id, "agent cleanup after session id update failure failed");
            }
            return Err(error.into());
        }
        Ok(started)
    }

    pub async fn fetch_cloud_work(&self, task_id: TaskId) -> Result<()> {
        let sessions = self.sessions_for_task(task_id).await?;
        if !latest_builder_ran_in_cloud(&sessions) {
            return Ok(());
        }
        let (task, project) = self.task_and_project(task_id).await?;
        if is_finished(task.state) {
            return Ok(());
        }
        let git = Git::new(
            PathBuf::from(&project.repo_path),
            self.inner.config.worktrees_dir.clone(),
        );
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(()),
            Err(source) => return Err(Error::Worktree { task_id, source }),
        };
        CloudSync { git, worktree }.sync(&self.inner.store).await
    }

    pub async fn answer_cloud_reload(&self, card_id: CardId) -> Result<Option<CloudReloadAnswer>> {
        let store = Arc::clone(&self.inner.store);
        let found = tokio::task::spawn_blocking(move || {
            let reader = store.reader()?;
            let session_id = reader.cloud_reload_session(card_id)?;
            Ok::<_, crewdeck_store::Error>(session_id.zip(reader.card(card_id)?))
        })
        .await??;
        let Some((session_id, card)) = found else {
            return Ok(None);
        };
        let CardShape::Decision {
            answer: Some(answer),
            ..
        } = card.shape
        else {
            return Ok(None);
        };
        let outcome = match answer.as_str() {
            CLOUD_RETRY_OPTION => match self.recover(session_id).await {
                Ok(_) => CloudReloadAnswer::Reached,
                Err(error) => CloudReloadAnswer::StillUnreachable {
                    reason: error_chain(&error),
                },
            },
            CLOUD_NEW_OPTION => {
                self.close_with_reason(
                    session_id,
                    "the user asked for a new cloud worker".to_owned(),
                )
                .await?;
                CloudReloadAnswer::ClosedForNewWorker
            }
            _ => {
                self.close_with_reason(session_id, "the user stopped the cloud worker".to_owned())
                    .await?;
                CloudReloadAnswer::Stopped
            }
        };
        Ok(Some(outcome))
    }

    async fn ask_about_cloud_session(&self, session_id: AgentSessionId, cause: &str) -> Result<()> {
        let option = |id: &str, label: &str, recommended| DecisionOption {
            id: id.to_owned(),
            label: label.to_owned(),
            recommended,
        };
        let body = format!(
            "<p>crewdeck could not load this task's cloud worker again: {}</p><p>The cloud machine may still be working and billing your Devin organization. A new cloud worker does not stop the first one; check your Devin sessions and stop the one you do not need.</p>",
            escape_html(cause)
        );
        self.inner
            .store
            .writer()
            .post_cloud_reload_card(
                session_id,
                "The cloud worker could not be reached",
                body,
                vec![
                    option(CLOUD_RETRY_OPTION, "Try to reach it again", true),
                    option(CLOUD_NEW_OPTION, "Start a new cloud worker", false),
                    option(CLOUD_STOP_OPTION, "Stop", false),
                ],
            )
            .await?;
        Ok(())
    }

    async fn close_for_finished_task(&self, task: &Task, session_id: AgentSessionId) -> Error {
        if let Err(error) = self
            .inner
            .store
            .writer()
            .set_session_state_with_permission_expiry(
                session_id,
                SessionState::Closed,
                Some(format!("the task is already {}", task.state)),
                Some("This request ended because the task was already finished".to_owned()),
            )
            .await
        {
            return error.into();
        }
        Error::TaskFinished {
            task_id: task.id,
            state: task.state,
        }
    }

    async fn expire_permission_cards(
        &self,
        session_id: AgentSessionId,
        reason: &str,
    ) -> Result<()> {
        self.inner
            .store
            .writer()
            .expire_session_permission_cards(session_id, reason.to_owned())
            .await?;
        Ok(())
    }

    async fn mark_dead(&self, session_id: AgentSessionId, reason: String, permission_reason: &str) {
        if let Err(error) = self
            .inner
            .store
            .writer()
            .set_session_state_with_permission_expiry(
                session_id,
                SessionState::Dead,
                Some(reason),
                Some(permission_reason.to_owned()),
            )
            .await
        {
            tracing::warn!(%error, session_id = %session_id, "session death marker failed");
        }
    }

    async fn start_request(
        &self,
        session_id: AgentSessionId,
        builder: BuilderStart,
        grant: &SessionGrant,
        crew_runtime: &StoredCrewRuntime<R>,
    ) -> StartRequest {
        let BuilderStart {
            checkout,
            model,
            mode,
            github_tokens,
        } = builder;
        let BuilderCheckout { repo, cwd, branch } = checkout;
        let read_scope = ReadScope::for_builder(
            &cwd,
            &self.inner.config.data_dir,
            self.inner.config.taken_over_in.as_deref(),
        );
        let sandbox = if crew_runtime.runtime.profile().agent == AgentKind::Codex {
            let mut sandbox = crewdeck_acp::SandboxPaths::for_git_worktree(&repo, &cwd, &branch);
            sandbox.read.extend(
                read_scope
                    .git_config_files(|key| std::env::var_os(key))
                    .await,
            );
            sandbox.deny = read_scope.denied_paths();
            sandbox
        } else {
            crewdeck_acp::SandboxPaths::default()
        };
        let permissions = Arc::new(BuilderPermissions::new(
            read_scope,
            CardPermissions::new(
                Arc::clone(&self.inner.store),
                session_id,
                crew_runtime
                    .runtime
                    .profile()
                    .permission_options
                    .allow_once
                    .clone(),
                crew_runtime
                    .runtime
                    .profile()
                    .permission_options
                    .forbidden
                    .clone(),
                MCP_SERVER_NAME,
                Arc::clone(&self.inner.shutting_down),
            ),
            crew_runtime.runtime.profile().agent,
            github_tokens,
            Arc::clone(&grant.shell_folders),
        ));
        StartRequest {
            cwd,
            state_dir: self.inner.config.state_dir.join(session_id.to_string()),
            model,
            mode,
            permissions,
            mcp_servers: vec![McpServerSpec {
                name: MCP_SERVER_NAME.to_owned(),
                url: grant.url.clone(),
                headers: grant.headers(),
            }],
            shell_report: Some(ShellReportSpec {
                url: grant.shell_report_url.clone(),
                headers: grant.headers(),
            }),
            built_in_tools: BuiltInTools::Enabled,
            review_only: false,
            placement: Placement::Local,
            github_tokens,
            sandbox,
        }
    }

    fn reviewer_start_request(
        &self,
        checkout: &Path,
        diff_path: &Path,
        state_dir: &Path,
        model: String,
        grant: &SessionGrant,
        github_tokens: GitHubTokens,
    ) -> StartRequest {
        StartRequest {
            cwd: state_dir.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            model: Some(model),
            mode: None,
            permissions: Arc::new(ReviewerPermissions::new(
                MCP_SERVER_NAME,
                checkout,
                state_dir,
                diff_path,
            )),
            mcp_servers: vec![McpServerSpec {
                name: MCP_SERVER_NAME.to_owned(),
                url: grant.url.clone(),
                headers: grant.headers(),
            }],
            shell_report: None,
            built_in_tools: BuiltInTools::Enabled,
            review_only: true,
            placement: Placement::Local,
            github_tokens,
            sandbox: crewdeck_acp::SandboxPaths::default(),
        }
    }

    async fn remove_review_diff(&self, session_id: AgentSessionId) {
        let diff = self
            .inner
            .config
            .worktrees_dir
            .join("reviews")
            .join(format!("{session_id}.diff"));
        if let Err(error) = tokio::fs::remove_file(&diff).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, diff = %diff.display(), "review diff cleanup failed");
        }
    }

    async fn close_dead_reviewers(&self, task_id: TaskId) -> Result<()> {
        let store = Arc::clone(&self.inner.store);
        let sessions =
            tokio::task::spawn_blocking(move || store.reader()?.sessions(task_id)).await??;
        for session in sessions.into_iter().filter(|session| {
            session.role == SessionRole::Reviewer && session.state == SessionState::Dead
        }) {
            if let Err(error) = self.close(session.id).await {
                tracing::warn!(%error, session_id = %session.id, "dead reviewer close before replacement failed");
            }
        }
        Ok(())
    }

    async fn cleanup_review_startup(
        &self,
        task_id: TaskId,
        session_id: AgentSessionId,
        git: &Git,
        checkout: &Path,
        grant: Option<GrantId>,
    ) {
        if let Some(grant) = grant {
            self.inner.mcp.revoke(grant);
        }
        if let Err(error) = self
            .remove_review_checkout(git, checkout, task_id, session_id)
            .await
        {
            tracing::warn!(%error, session_id = %session_id, "review startup cleanup failed");
        }
    }

    async fn close_reviewer_agent_session(
        &self,
        row: &crewdeck_types::AgentSession,
        session: Option<R::Session>,
    ) -> Result<()> {
        let Some(session) = session else {
            return self.close_stored_reviewer_session(row).await;
        };
        let session_id = row.id;
        let direct_error = match self.within_reviewer_close_limit(session.close()).await {
            Some(Ok(CloseOutcome::Sent)) => return Ok(()),
            Some(Ok(CloseOutcome::NotSent)) => None,
            Some(Err(source)) => Some(Error::Agent { session_id, source }),
            None => Some(Error::ReviewerCloseTimeout { session_id }),
        };
        if let Some(error) = direct_error {
            tracing::warn!(%error, session_id = %session_id, "direct reviewer close failed; reconnecting");
        }
        self.close_stored_reviewer_session(row).await
    }

    async fn close_untracked_reviewer_session(
        &self,
        session_id: AgentSessionId,
        session: R::Session,
        checkout: &Path,
        agent: AgentKind,
    ) -> Result<()> {
        let acp_session_id = session.acp_session_id().to_owned();
        let direct_error = match session.close().await {
            Ok(CloseOutcome::Sent) => return Ok(()),
            Err(error) if missing_session(&error) => return Ok(()),
            Ok(CloseOutcome::NotSent) => None,
            Err(source) => Some(Error::Agent { session_id, source }),
        };
        if let Some(error) = direct_error {
            tracing::warn!(%error, session_id = %session_id, "untracked reviewer close failed; reconnecting");
        }
        self.close_reviewer_acp_session(
            session_id,
            acp_session_id,
            Some(checkout.to_path_buf()),
            agent,
        )
        .await
    }

    async fn close_stored_reviewer_session(
        &self,
        row: &crewdeck_types::AgentSession,
    ) -> Result<()> {
        if row.role != SessionRole::Reviewer {
            return Ok(());
        }
        self.close_reviewer_acp_session(
            row.id,
            row.acp_session_id.clone(),
            row.worktree_path.as_deref().map(PathBuf::from),
            row.agent,
        )
        .await
    }

    async fn close_reviewer_acp_session(
        &self,
        session_id: AgentSessionId,
        acp_session_id: String,
        checkout: Option<PathBuf>,
        agent: AgentKind,
    ) -> Result<()> {
        let Some(crew_runtime) = self.inner.runtimes.get(agent) else {
            return Err(Error::WrongAgent { session_id, agent });
        };
        let state_dir = controlled_state_path("review-close", session_id)?;
        if let Err(error) = tokio::fs::remove_dir_all(&state_dir).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        let state_dir = create_controlled_state_dir("review-close", session_id).await?;
        let checkout = checkout.unwrap_or_else(|| state_dir.clone());
        let diff = self
            .inner
            .config
            .worktrees_dir
            .join("reviews")
            .join(format!("{}.diff", session_id));
        let start = StartRequest {
            cwd: state_dir.clone(),
            state_dir: state_dir.clone(),
            model: None,
            mode: None,
            permissions: Arc::new(ReviewerPermissions::new(
                MCP_SERVER_NAME,
                &checkout,
                &state_dir,
                &diff,
            )),
            mcp_servers: Vec::new(),
            shell_report: None,
            built_in_tools: BuiltInTools::Enabled,
            review_only: true,
            placement: Placement::Local,
            github_tokens: GitHubTokens::Withheld,
            sandbox: crewdeck_acp::SandboxPaths::default(),
        };
        let close = async {
            let started = match crew_runtime
                .runtime
                .load_session(start, acp_session_id)
                .await
            {
                Ok(started) => started,
                Err(error) if missing_session(&error) => return Ok(true),
                Err(error) => return Err(error),
            };
            match started.session.close().await {
                Ok(CloseOutcome::Sent) => Ok(true),
                Ok(CloseOutcome::NotSent) => Ok(false),
                Err(error) if missing_session(&error) => Ok(true),
                Err(error) => Err(error),
            }
        };
        let outcome = self.within_reviewer_close_limit(close).await;
        let cleanup = remove_controlled_state_dir("review-close", session_id).await;
        let close = match outcome {
            Some(Ok(true)) => Ok(()),
            Some(Ok(false)) => Err(Error::ReviewerCloseNotSent { session_id }),
            Some(Err(source)) => Err(Error::Agent { session_id, source }),
            None => Err(Error::ReviewerCloseTimeout { session_id }),
        };
        close.and(cleanup)
    }

    async fn within_reviewer_close_limit<F>(&self, future: F) -> Option<F::Output>
    where
        F: Future,
    {
        let limit = i64::try_from(REVIEWER_CLOSE_TIMEOUT.as_millis()).unwrap_or(i64::MAX);
        let clock = self.inner.store.clock();
        let deadline = clock.now_ms().saturating_add(limit);
        tokio::select! {
            output = future => Some(output),
            () = clock.sleep_until(deadline) => None,
        }
    }

    async fn remove_stored_review_checkout(
        &self,
        row: &crewdeck_types::AgentSession,
    ) -> Result<()> {
        if row.role != SessionRole::Reviewer {
            return Ok(());
        }
        let path = row
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                self.inner
                    .config
                    .worktrees_dir
                    .join("reviews")
                    .join(row.id.to_string())
            });
        let store = Arc::clone(&self.inner.store);
        let task_id = row.task_id;
        let project = tokio::task::spawn_blocking(move || {
            let reader = store.reader()?;
            let task = reader.task(task_id)?;
            let project = match task {
                Some(task) => reader.project(task.project_id)?,
                None => None,
            };
            Ok::<_, crewdeck_store::Error>(project)
        })
        .await??;
        let Some(project) = project else {
            return Err(Error::UnknownTask(row.task_id));
        };
        let git = Git::new(
            PathBuf::from(project.repo_path),
            self.inner.config.worktrees_dir.clone(),
        );
        self.remove_review_checkout(&git, &path, row.task_id, row.id)
            .await
    }

    async fn remove_review_checkout(
        &self,
        git: &Git,
        checkout: &Path,
        task_id: TaskId,
        session_id: AgentSessionId,
    ) -> Result<()> {
        remove_review_leftovers(session_id).await;
        let state = remove_controlled_state_dir("review", session_id).await;
        let removal = tokio::select! {
            biased;
            removal = git.remove_review_checkout(checkout) => {
                removal.map_err(|source| Error::Worktree { task_id, source })
            }
            () = self.review_cleanup_quit_wait() => {
                tracing::warn!(%session_id, "the review checkout is left for the next start because crewdeck is quitting");
                return Err(Error::ShuttingDown);
            }
        };
        state.and(removal)
    }

    async fn review_cleanup_quit_wait(&self) {
        self.inner.quit.cancelled().await;
        tokio::time::sleep(REVIEW_CLEANUP_QUIT_WAIT).await;
    }

    async fn start_driver(
        &self,
        reservation: Reservation<R::Session>,
        started: crewdeck_acp::Started<R::Session>,
        grant: &SessionGrant,
        refusal: Refusal,
        setup: DriverSetup,
    ) -> Result<()> {
        let DriverSetup {
            role,
            steer,
            cloud_sync,
        } = setup;
        let session_id = reservation.session_id();
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        let (start_tx, start_rx) = tokio::sync::oneshot::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let session = started.session.clone();
        let parts = DriverParts {
            session_id,
            session: started.session,
            role,
            events: started.events,
            grant: grant.id,
            control: control_rx,
            start: start_rx,
            stop: Arc::clone(&stop),
            store: Arc::clone(&self.inner.store),
            inbox: self.inner.inbox.clone(),
            mcp: Arc::clone(&self.inner.mcp),
            live: Arc::clone(&self.inner.live),
            crew_events: self.inner.events.clone(),
            steer,
            cloud_sync,
        };
        let driver = tokio::spawn(driver::run_driver(parts));
        let live = LiveSession {
            session,
            role,
            grant: grant.id,
            control: control_tx,
            stop,
            driver,
        };
        if let Err(refused) = reservation.fill(live) {
            drop(start_tx);
            refused.session.stop.store(true, Ordering::SeqCst);
            self.finish_live(session_id, refused.session).await;
            if let Refusal::MarkDead(reason) = refusal {
                self.mark_dead(session_id, reason, PERMISSION_ENDED_AT_STOP)
                    .await;
            }
            drop(refused.reservation);
            return Err(Error::ShuttingDown);
        }
        if start_tx.send(()).is_err() {
            tracing::warn!(session_id = %session_id, "session driver start signal failed");
        }
        Ok(())
    }

    async fn sessions_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<crewdeck_types::AgentSession>> {
        let store = Arc::clone(&self.inner.store);
        Ok(tokio::task::spawn_blocking(move || store.reader()?.sessions(task_id)).await??)
    }

    pub async fn open_session_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Option<crewdeck_types::AgentSession>> {
        let sessions = self.sessions_for_task(task_id).await?;
        Ok(sessions.into_iter().find(|session| {
            session.role == SessionRole::Builder
                && matches!(session.state, SessionState::Active | SessionState::Dead)
        }))
    }

    async fn session_models(&self, task_id: TaskId) -> Result<SessionModels> {
        let store = Arc::clone(&self.inner.store);
        Ok(
            tokio::task::spawn_blocking(move || store.reader()?.session_model_identities(task_id))
                .await??,
        )
    }

    async fn mark_model_refused(&self, session_id: AgentSessionId) {
        if let Err(error) = self
            .inner
            .store
            .writer()
            .mark_session_model_refused(session_id)
            .await
        {
            tracing::warn!(%error, session_id = %session_id, "model refusal could not be recorded");
        }
    }

    async fn session_row(
        &self,
        session_id: AgentSessionId,
    ) -> Result<crewdeck_types::AgentSession> {
        let store = Arc::clone(&self.inner.store);
        let row =
            tokio::task::spawn_blocking(move || store.reader()?.session(session_id)).await??;
        row.ok_or(Error::UnknownSession(session_id))
    }

    async fn events_for_task(&self, task_id: TaskId) -> Result<Vec<TaskEvent>> {
        let store = Arc::clone(&self.inner.store);
        Ok(tokio::task::spawn_blocking(move || store.reader()?.events(task_id)).await??)
    }

    async fn task_and_project(&self, task_id: TaskId) -> Result<(Task, Project)> {
        let store = Arc::clone(&self.inner.store);
        let pair = tokio::task::spawn_blocking(move || {
            let reader = store.reader()?;
            let task = reader.task(task_id)?;
            let project = match &task {
                Some(task) => reader.project(task.project_id)?,
                None => None,
            };
            Ok::<_, crewdeck_store::Error>((task, project))
        })
        .await??;
        let (Some(task), Some(project)) = pair else {
            return Err(Error::UnknownTask(task_id));
        };
        Ok((task, project))
    }
}

fn controlled_state_path(prefix: &str, id: AgentSessionId) -> std::io::Result<PathBuf> {
    let temp = std::env::temp_dir().canonicalize()?;
    if temp
        .ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the system temporary directory is inside a git repository",
        ));
    }
    Ok(temp.join(format!("crewdeck-{prefix}-{id}")))
}

async fn create_controlled_state_dir(prefix: &str, id: AgentSessionId) -> Result<PathBuf> {
    let path = controlled_state_path(prefix, id)?;
    tokio::fs::create_dir(&path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        if let Err(error) =
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).await
        {
            let _ = tokio::fs::remove_dir_all(&path).await;
            return Err(error.into());
        }
    }
    Ok(path)
}

async fn remove_controlled_state_dir(prefix: &str, id: AgentSessionId) -> Result<()> {
    let path = controlled_state_path(prefix, id)?;
    match tokio::fs::remove_dir_all(&path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn remove_review_leftovers(session_id: AgentSessionId) {
    let removed = match controlled_state_path("review", session_id) {
        Ok(dir) => crewdeck_acp::remove_claude_leftovers(&dir, &dir).await,
        Err(error) => Err(error),
    };
    if let Err(error) = removed {
        tracing::warn!(%error, session_id = %session_id, "the Claude folder of a finished review was left in place");
    }
}

fn missing_session(error: &crewdeck_acp::Error) -> bool {
    matches!(error, crewdeck_acp::Error::Rpc { code: -32002, .. })
        || matches!(
            error,
            crewdeck_acp::Error::Rpc { code: -32016, message, .. }
                if message.eq_ignore_ascii_case("session not found")
        )
}

struct DriverSetup {
    role: SessionRole,
    steer: SteerMode,
    cloud_sync: Option<CloudSync>,
}

enum Refusal {
    Detach,
    MarkDead(String),
}

fn builder_model<R>(
    project: &Project,
    agent: AgentKind,
    crew_runtime: &StoredCrewRuntime<R>,
) -> Option<String> {
    typed_model(project, agent)
        .map(str::to_owned)
        .or_else(|| crew_runtime.builder_model.clone())
}

fn typed_model(project: &Project, agent: AgentKind) -> Option<&str> {
    project
        .claude_builder_model
        .as_deref()
        .filter(|_| agent == AgentKind::Claude)
}

fn exact_model(chosen: Option<&str>, reported: &str) -> String {
    chosen
        .filter(|chosen| same_model(chosen, reported))
        .unwrap_or(reported)
        .to_owned()
}

fn is_finished(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    )
}

struct BuilderStart {
    checkout: BuilderCheckout,
    model: Option<String>,
    mode: Option<String>,
    github_tokens: GitHubTokens,
}

fn github_tokens(project: &Project) -> GitHubTokens {
    match project.finish_mode {
        FinishMode::Land => GitHubTokens::Inherited,
        FinishMode::PullRequest => GitHubTokens::Withheld,
    }
}

fn in_cloud(start: StartRequest, repo: String) -> StartRequest {
    StartRequest {
        model: None,
        mcp_servers: Vec::new(),
        shell_report: None,
        placement: Placement::Cloud { repo },
        ..start
    }
}

fn review_content(
    prompt: String,
    attachments: Vec<Attachment>,
    accepts_pictures: bool,
) -> MessageContent {
    let (shown, hidden) = attachments
        .into_iter()
        .partition::<Vec<_>, _>(|attachment| {
            accepts_pictures || !attachment.media_type.is_picture()
        });
    let text = if hidden.is_empty() {
        prompt
    } else {
        let names = hidden
            .iter()
            .map(attachment_label)
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{prompt}\n\nThe crewmate also got pictures that you cannot see, because your agent does not accept them: {names}. Say in your summary that you did not see them, and do not judge what depends on them."
        )
    };
    MessageContent {
        text,
        attachments: shown.into_iter().map(|attachment| attachment.id).collect(),
    }
}

fn latest_builder_ran_in_cloud(sessions: &[crewdeck_types::AgentSession]) -> bool {
    sessions
        .iter()
        .rev()
        .find(|session| session.role == SessionRole::Builder)
        .is_some_and(|session| session.worker_location == WorkerLocation::Cloud)
}

fn cloud_preamble(repo: &str, worktree: &TaskWorktree, start: &RemoteStart) -> String {
    let TaskWorktree { base, branch, .. } = worktree;
    let commit = &start.commit;
    let start = if start.branch == RemoteBranch::Missing {
        format!("start from commit {commit} (branch {base}); create branch `{branch}`")
    } else {
        format!(
            "the task branch `{branch}` (made from branch {base}) already exists on origin with earlier work for this task; check it out, make sure it contains commit {commit}, and continue on it"
        )
    };
    format!(
        "You work in Devin's cloud on repo {repo}; {start}; commit your work there and push it to origin; do not rewrite pushed commits unless you are asked to rebase, and then push the rebased branch with --force-with-lease; do not open a pull request; crewdeck tools are not available here, so finish each turn with a short plain-text report of what you did."
    )
}

#[derive(Clone)]
struct BuilderCheckout {
    repo: PathBuf,
    cwd: PathBuf,
    branch: String,
}

fn canonical_worktree_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn delivery_limit_reason(message: &InboxMessage) -> String {
    format!(
        "crewdeck tried to deliver inbox message {} {} times and never finished it; the crewmate was stopped",
        message.id, message.delivery_attempts
    )
}

fn transient_session_load_error(error: &crewdeck_acp::Error) -> bool {
    matches!(
        error,
        crewdeck_acp::Error::Rpc { .. }
            | crewdeck_acp::Error::ModelRefused { .. }
            | crewdeck_acp::Error::Io(_)
            | crewdeck_acp::Error::Spawn(_)
            | crewdeck_acp::Error::Closed
    )
}

fn death_reason(restart: bool, cause: String) -> String {
    if restart {
        format!("the crewmate could not be resumed after crewdeck restarted: {cause}")
    } else {
        cause
    }
}
