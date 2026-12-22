mod error;
mod gh;
mod git;
mod pr;
mod process;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewdeck_git::Git;
use crewdeck_store::Store;
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, DecisionOption, Project, Task, TaskEvent, TaskEventKind,
    TaskId, builder_session,
};

pub use error::{Error, GH_SIGN_IN_COMMAND, Result};
pub use pr::{CheckResult, CheckState, MergeState, Mergeable, PullRequest, PullRequestState};

pub const MERGE_OPTION_ID: &str = "merge";
pub const DECLINE_OPTION_ID: &str = "do-not-merge";

#[derive(Debug, Clone)]
pub struct Forge {
    store: Arc<Store>,
    worktrees_dir: PathBuf,
    gh: gh::Gh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeCardOutcome {
    Posted(Card),
    Existing(Card),
    Approved(Card),
    Declined(Card),
    NotReady(PullRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged {
        url: String,
        head: String,
    },
    Accepted {
        status: PullRequest,
    },
    Declined,
    HeadMoved {
        expected_head: String,
        actual_head: String,
        fresh_card: Option<Card>,
    },
    NotReady {
        reason: String,
    },
    Dropped {
        fresh_card: Option<Card>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PullRequestRecord {
    url: String,
    head: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MergeCardRecord {
    url: String,
    head: String,
}

enum EarlierOutcome {
    Merged,
    Accepted,
    Settled(Box<MergeOutcome>),
}

struct LatestMergeCard {
    card: Card,
    refused: bool,
    accepted: bool,
    dropped: bool,
}

struct OpenMergeCard {
    card: Card,
    head: String,
}

impl Forge {
    #[must_use]
    pub fn new(store: Arc<Store>, worktrees_dir: impl Into<PathBuf>) -> Self {
        Self {
            store,
            worktrees_dir: worktrees_dir.into(),
            gh: gh::Gh::with_search_path(None),
        }
    }

    #[must_use]
    pub fn with_gh_search_path(
        store: Arc<Store>,
        worktrees_dir: impl Into<PathBuf>,
        search_path: impl Into<OsString>,
    ) -> Self {
        Self {
            store,
            worktrees_dir: worktrees_dir.into(),
            gh: gh::Gh::with_search_path(Some(search_path.into())),
        }
    }

    pub async fn open_pr(&self, task_id: TaskId) -> Result<PullRequest> {
        let (task, project) = self.task_and_project(task_id).await?;
        let builder = self
            .read_store(move |reader| {
                Ok(builder_session(&reader.sessions(task_id)?).map(|session| session.agent))
            })
            .await?;
        let git = Git::new(
            PathBuf::from(&project.repo_path),
            self.worktrees_dir.clone(),
        )
        .for_builder(builder);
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
        git::ensure_origin(&worktree.path).await?;
        git::push_branch(&worktree.path, &worktree.branch).await?;
        let existing = self
            .gh
            .list_open(&worktree.path, &worktree.branch, &worktree.base)
            .await?;
        let url = match existing.iter().find(|pr| !pr.cross_repository) {
            Some(pr) => pr.url.clone(),
            None => match self
                .gh
                .create(
                    &worktree.path,
                    &worktree.base,
                    &worktree.branch,
                    &task.title,
                    &task.brief,
                )
                .await
            {
                Ok(url) => url,
                Err(error) => {
                    if !is_already_exists(&error) {
                        return Err(error);
                    }
                    let retry = self
                        .gh
                        .list_open(&worktree.path, &worktree.branch, &worktree.base)
                        .await?;
                    if let Some(pr) = retry.iter().find(|pr| !pr.cross_repository) {
                        pr.url.clone()
                    } else {
                        return Err(error);
                    }
                }
            },
        };
        let pr = self.gh.view(&worktree.path, &url).await?;
        self.record_pull_request_opened_once(
            task_id,
            &pr.url,
            &pr.head,
            pr.number,
            &inspection.branch,
        )
        .await?;
        Ok(pr)
    }

    pub async fn pr_status(&self, task_id: TaskId) -> Result<PullRequest> {
        let (_, _, status) = self.repo_and_status(task_id).await?;
        Ok(status)
    }

    pub async fn merge_card(&self, task_id: TaskId) -> Result<MergeCardOutcome> {
        let (repo, project, status) = self.repo_and_status(task_id).await?;
        if !status.is_merge_ready() {
            return Ok(MergeCardOutcome::NotReady(status));
        }
        self.ensure_merge_card(&repo, task_id, &project, &status)
            .await
    }

    async fn repo_and_status(&self, task_id: TaskId) -> Result<(PathBuf, Project, PullRequest)> {
        let (_, project) = self.task_and_project(task_id).await?;
        let record = self.latest_pull_request(task_id).await?;
        let repo = PathBuf::from(project.repo_path.clone());
        let status = self.gh.view(&repo, &record.url).await?;
        Ok((repo, project, status))
    }

    pub async fn merge_answered(&self, card_id: CardId) -> Result<MergeOutcome> {
        let (card, record) = self.answered_merge_card(card_id).await?;
        let Some(answer) = decision_answer(&card) else {
            return Err(Error::MergeCardUnanswered(card_id));
        };
        if answer != MERGE_OPTION_ID {
            return Ok(MergeOutcome::Declined);
        }
        let (_, project) = self.task_and_project(card.task_id).await?;
        let repo = Path::new(&project.repo_path);
        match self
            .earlier_merge_outcome(card_id, card.task_id, &record)
            .await?
        {
            Some(EarlierOutcome::Merged) => {
                return Ok(MergeOutcome::Merged {
                    url: record.url,
                    head: record.head,
                });
            }
            Some(EarlierOutcome::Settled(outcome)) => return Ok(*outcome),
            Some(EarlierOutcome::Accepted) => {
                let snapshot = self.gh.merge_snapshot(repo, &record.url).await?;
                if snapshot.head != record.head {
                    let status = self.gh.view(repo, &record.url).await?;
                    if status.head == record.head {
                        return Ok(MergeOutcome::Accepted { status });
                    }
                    return self
                        .head_moved(repo, card.task_id, card_id, record, &project, status)
                        .await;
                }
                if snapshot.state == PullRequestState::Merged {
                    self.record_pull_request_merged_once(card.task_id, &record.url, &record.head)
                        .await?;
                    return Ok(MergeOutcome::Merged {
                        url: record.url,
                        head: record.head,
                    });
                }
                if !snapshot.dropped() {
                    let status = self.gh.view(repo, &record.url).await?;
                    return Ok(MergeOutcome::Accepted { status });
                }
                self.store
                    .writer()
                    .record_pull_request_merge_dropped(
                        card.task_id,
                        card_id,
                        record.url.clone(),
                        record.head,
                    )
                    .await?;
                let status = self.gh.view(repo, &record.url).await?;
                let fresh_card = self
                    .fresh_merge_card(repo, card.task_id, &project, &status)
                    .await?;
                return Ok(MergeOutcome::Dropped { fresh_card });
            }
            None => {}
        }
        let status = self.gh.view(repo, &record.url).await?;
        if status.head != record.head {
            return self
                .head_moved(repo, card.task_id, card_id, record, &project, status)
                .await;
        }
        if status.state == PullRequestState::Merged {
            self.record_pull_request_merged_once(card.task_id, &record.url, &record.head)
                .await?;
            return Ok(MergeOutcome::Merged {
                url: record.url,
                head: record.head,
            });
        }
        if project.care == CareLevel::Default
            && self
                .review_html_at(card.task_id, &record.head)
                .await?
                .is_none()
        {
            let reason = format!(
                "head {} has no matching review; a new review is needed before it can be merged",
                short_head(&record.head)
            );
            self.record_merge_refusal(
                card.task_id,
                card_id,
                &record,
                Some(status.head.clone()),
                reason.clone(),
            )
            .await?;
            return Ok(MergeOutcome::NotReady { reason });
        }
        if !status.is_merge_ready() {
            let reason = status
                .readiness_problem()
                .unwrap_or_else(|| "pull request is not merge ready".to_owned());
            self.record_merge_refusal(
                card.task_id,
                card_id,
                &record,
                Some(status.head.clone()),
                reason.clone(),
            )
            .await?;
            return Ok(MergeOutcome::NotReady { reason });
        }
        if let Err(error) = self.gh.merge(repo, &record.url, &record.head).await {
            if let Ok(after) = self.gh.view(repo, &record.url).await
                && after.head != record.head
            {
                return self
                    .head_moved(repo, card.task_id, card_id, record, &project, after)
                    .await;
            }
            return Err(error);
        }
        let after = self.gh.view(repo, &record.url).await?;
        if after.state == PullRequestState::Merged {
            self.record_pull_request_merged_once(card.task_id, &record.url, &record.head)
                .await?;
            Ok(MergeOutcome::Merged {
                url: record.url,
                head: record.head,
            })
        } else {
            self.store
                .writer()
                .record_pull_request_merge_accepted(
                    card.task_id,
                    card_id,
                    record.url.clone(),
                    record.head.clone(),
                )
                .await?;
            Ok(MergeOutcome::Accepted { status: after })
        }
    }

    async fn head_moved(
        &self,
        repo: &Path,
        task_id: TaskId,
        card_id: CardId,
        record: MergeCardRecord,
        project: &Project,
        status: PullRequest,
    ) -> Result<MergeOutcome> {
        let expected_head = record.head.clone();
        let actual_head = status.head.clone();
        let mut reason = format!(
            "pull request head moved from {} to {}",
            short_head(&expected_head),
            short_head(&actual_head)
        );
        if project.care == CareLevel::Default
            && self.review_html_at(task_id, &actual_head).await?.is_none()
        {
            reason.push_str(
                "; the new head has no matching review, so a new review is needed before it can be merged",
            );
        }
        self.record_merge_refusal(task_id, card_id, &record, Some(actual_head.clone()), reason)
            .await?;
        let fresh_card = self
            .fresh_merge_card(repo, task_id, project, &status)
            .await?;
        Ok(MergeOutcome::HeadMoved {
            expected_head,
            actual_head,
            fresh_card,
        })
    }

    async fn record_pull_request_opened_once(
        &self,
        task_id: TaskId,
        url: &str,
        head: &str,
        number: u64,
        branch: &str,
    ) -> Result<()> {
        let event_url = url.to_owned();
        let event_head = head.to_owned();
        let event_branch = branch.to_owned();
        let exists = self
            .read_store(move |reader| {
                Ok(reader.events(task_id)?.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::PullRequestOpened {
                            url,
                            head,
                            number: event_number,
                            branch,
                        } if url == &event_url
                            && head == &event_head
                            && *event_number == number
                            && branch == &event_branch
                    )
                }))
            })
            .await?;
        if !exists {
            self.store
                .writer()
                .record_pull_request_opened(
                    task_id,
                    url.to_owned(),
                    head.to_owned(),
                    number,
                    branch.to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn record_pull_request_merged_once(
        &self,
        task_id: TaskId,
        url: &str,
        head: &str,
    ) -> Result<()> {
        let event_url = url.to_owned();
        let event_head = head.to_owned();
        let exists = self
            .read_store(move |reader| {
                Ok(reader.events(task_id)?.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::PullRequestMerged { url, head }
                            if url == &event_url && head == &event_head
                    )
                }))
            })
            .await?;
        if !exists {
            self.store
                .writer()
                .record_pull_request_merged(task_id, url.to_owned(), head.to_owned())
                .await?;
        }
        Ok(())
    }

    async fn fresh_merge_card(
        &self,
        repo: &Path,
        task_id: TaskId,
        project: &Project,
        status: &PullRequest,
    ) -> Result<Option<Card>> {
        if !status.is_merge_ready() {
            return Ok(None);
        }
        Ok(
            match self
                .ensure_merge_card(repo, task_id, project, status)
                .await?
            {
                MergeCardOutcome::Posted(card) | MergeCardOutcome::Existing(card) => Some(card),
                MergeCardOutcome::Approved(_)
                | MergeCardOutcome::Declined(_)
                | MergeCardOutcome::NotReady(_) => None,
            },
        )
    }

    async fn record_merge_refusal(
        &self,
        task_id: TaskId,
        card_id: CardId,
        record: &MergeCardRecord,
        actual_head: Option<String>,
        reason: String,
    ) -> Result<()> {
        self.store
            .writer()
            .record_pull_request_merge_refused(
                task_id,
                card_id,
                record.url.clone(),
                record.head.clone(),
                actual_head,
                reason,
            )
            .await?;
        Ok(())
    }

    async fn ensure_merge_card(
        &self,
        repo: &Path,
        task_id: TaskId,
        project: &Project,
        status: &PullRequest,
    ) -> Result<MergeCardOutcome> {
        let open_cards = self.open_merge_cards(task_id, &status.url).await?;
        for stale in open_cards.iter().filter(|open| open.head != status.head) {
            self.store
                .writer()
                .expire_decision(stale.card.id, "the pull request head moved".to_owned())
                .await?;
        }
        let review_html = self.review_html_at(task_id, &status.head).await?;
        if project.care == CareLevel::Default && review_html.is_none() {
            for open in open_cards.iter().filter(|open| open.head == status.head) {
                self.store
                    .writer()
                    .expire_decision(
                        open.card.id,
                        "the pull request head has no matching review".to_owned(),
                    )
                    .await?;
            }
            return Ok(MergeCardOutcome::NotReady(status.clone()));
        }
        if let Some(card) = open_cards
            .iter()
            .find(|open| open.head == status.head)
            .map(|open| open.card.clone())
        {
            return Ok(MergeCardOutcome::Existing(card));
        }
        if let Some(latest) = self
            .latest_merge_card_at(task_id, &status.url, &status.head)
            .await?
        {
            match decision_answer(&latest.card) {
                Some(DECLINE_OPTION_ID) => return Ok(MergeCardOutcome::Declined(latest.card)),
                Some(MERGE_OPTION_ID) if !latest.refused && !latest.dropped => {
                    if !latest.accepted {
                        return Ok(MergeCardOutcome::Approved(latest.card));
                    }
                    let snapshot = self.gh.merge_snapshot(repo, &status.url).await?;
                    if !snapshot.dropped() || snapshot.head != status.head {
                        return Ok(MergeCardOutcome::Approved(latest.card));
                    }
                    self.store
                        .writer()
                        .record_pull_request_merge_dropped(
                            task_id,
                            latest.card.id,
                            status.url.clone(),
                            status.head.clone(),
                        )
                        .await?;
                }
                _ => {}
            }
        }
        let shape = CardShape::Decision {
            options: vec![
                DecisionOption {
                    id: MERGE_OPTION_ID.to_owned(),
                    label: "Merge".to_owned(),
                    recommended: true,
                },
                DecisionOption {
                    id: DECLINE_OPTION_ID.to_owned(),
                    label: "Do not merge".to_owned(),
                    recommended: false,
                },
            ],
            answer: None,
            expired_at_ms: None,
        };
        let card = self
            .store
            .writer()
            .emit_pull_request_merge_card(
                task_id,
                format!("Merge \"{}\"?", status.title),
                merge_card_body(status, review_html.as_deref()),
                shape,
                status.url.clone(),
                status.head.clone(),
            )
            .await?;
        Ok(MergeCardOutcome::Posted(card))
    }

    async fn review_html_at(&self, task_id: TaskId, head: &str) -> Result<Option<String>> {
        let head = head.to_owned();
        self.read_store(move |reader| {
            let events = reader.events(task_id)?;
            let sessions = reader.sessions(task_id)?;
            let model_identities = reader.session_model_identities(task_id)?;
            Ok(
                crewdeck_types::verified_review_at(&events, &sessions, &model_identities, &head)
                    .map(|(reviewer, review)| review.summary_html(reviewer.agent)),
            )
        })
        .await
    }

    async fn latest_merge_card_at(
        &self,
        task_id: TaskId,
        url: &str,
        head: &str,
    ) -> Result<Option<LatestMergeCard>> {
        let url = url.to_owned();
        let head = head.to_owned();
        self.read_store(move |reader| {
            let events = reader.events(task_id)?;
            let card_id = events.iter().rev().find_map(|event| {
                let TaskEventKind::PullRequestMergeCardPosted {
                    card_id,
                    url: event_url,
                    head: event_head,
                } = &event.kind
                else {
                    return None;
                };
                (*event_url == url && *event_head == head).then_some(*card_id)
            });
            let Some(card_id) = card_id else {
                return Ok(None);
            };
            let mut refused = false;
            let mut accepted = false;
            let mut dropped = false;
            for event in &events {
                match &event.kind {
                    TaskEventKind::PullRequestMergeRefused { card_id: id, .. }
                        if *id == card_id =>
                    {
                        refused = true;
                    }
                    TaskEventKind::PullRequestMergeAccepted { card_id: id, .. }
                        if *id == card_id =>
                    {
                        accepted = true;
                    }
                    TaskEventKind::PullRequestMergeDropped { card_id: id, .. }
                        if *id == card_id =>
                    {
                        dropped = true;
                    }
                    _ => {}
                }
            }
            Ok(reader.card(card_id)?.map(|card| LatestMergeCard {
                card,
                refused,
                accepted,
                dropped,
            }))
        })
        .await
    }

    async fn earlier_merge_outcome(
        &self,
        card_id: CardId,
        task_id: TaskId,
        record: &MergeCardRecord,
    ) -> Result<Option<EarlierOutcome>> {
        let record = record.clone();
        self.read_store(move |reader| {
            let events = reader.events(task_id)?;
            let merged = events.iter().any(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::PullRequestMerged { url, head }
                        if *url == record.url && *head == record.head
                )
            });
            if merged {
                return Ok(Some(EarlierOutcome::Merged));
            }
            let refusal = events.iter().rev().find_map(|event| {
                let TaskEventKind::PullRequestMergeRefused {
                    card_id: refused_card,
                    expected_head,
                    actual_head,
                    reason,
                    ..
                } = &event.kind
                else {
                    return None;
                };
                (*refused_card == card_id).then_some((expected_head, actual_head, reason))
            });
            if let Some((expected_head, actual_head, reason)) = refusal {
                let outcome = match actual_head {
                    Some(actual_head) if actual_head != expected_head => {
                        let fresh_card_id = events.iter().rev().find_map(|event| {
                            let TaskEventKind::PullRequestMergeCardPosted { card_id, url, head } =
                                &event.kind
                            else {
                                return None;
                            };
                            (*url == record.url && head == actual_head).then_some(*card_id)
                        });
                        let fresh_card = match fresh_card_id {
                            Some(id) => reader.card(id)?,
                            None => None,
                        };
                        MergeOutcome::HeadMoved {
                            expected_head: expected_head.clone(),
                            actual_head: actual_head.clone(),
                            fresh_card,
                        }
                    }
                    _ => MergeOutcome::NotReady {
                        reason: reason.clone(),
                    },
                };
                return Ok(Some(EarlierOutcome::Settled(Box::new(outcome))));
            }
            let dropped_at = events.iter().position(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::PullRequestMergeDropped { card_id: dropped, .. }
                        if *dropped == card_id
                )
            });
            if let Some(index) = dropped_at {
                let fresh_card_id = events.iter().skip(index + 1).find_map(|event| {
                    let TaskEventKind::PullRequestMergeCardPosted { card_id, url, .. } =
                        &event.kind
                    else {
                        return None;
                    };
                    (*url == record.url).then_some(*card_id)
                });
                let fresh_card = match fresh_card_id {
                    Some(id) => reader.card(id)?,
                    None => None,
                };
                return Ok(Some(EarlierOutcome::Settled(Box::new(
                    MergeOutcome::Dropped { fresh_card },
                ))));
            }
            let accepted = events.iter().any(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::PullRequestMergeAccepted { card_id: accepted, .. }
                        if *accepted == card_id
                )
            });
            Ok(accepted.then_some(EarlierOutcome::Accepted))
        })
        .await
    }

    async fn open_merge_cards(&self, task_id: TaskId, url: &str) -> Result<Vec<OpenMergeCard>> {
        let url = url.to_owned();
        self.read_store(move |reader| {
            let events = reader.events(task_id)?;
            let cards = reader.cards(task_id)?;
            let mut open = Vec::<OpenMergeCard>::new();
            for event in events.iter().rev() {
                let TaskEventKind::PullRequestMergeCardPosted {
                    card_id,
                    url: event_url,
                    head: event_head,
                } = &event.kind
                else {
                    continue;
                };
                if *event_url != url || open.iter().any(|existing| existing.card.id == *card_id) {
                    continue;
                }
                if let Some(card) = cards.iter().find(|card| card.id == *card_id)
                    && card.resolved_at_ms.is_none()
                    && matches!(
                        &card.shape,
                        CardShape::Decision {
                            answer: None,
                            expired_at_ms: None,
                            ..
                        }
                    )
                {
                    open.push(OpenMergeCard {
                        card: card.clone(),
                        head: event_head.clone(),
                    });
                }
            }
            Ok(open)
        })
        .await
    }

    async fn answered_merge_card(&self, card_id: CardId) -> Result<(Card, MergeCardRecord)> {
        let (card, record) = self
            .read_store(move |reader| {
                let card =
                    reader
                        .card(card_id)?
                        .ok_or_else(|| crewdeck_store::Error::NotFound {
                            kind: "card",
                            id: card_id.to_string(),
                        })?;
                let events = reader.events(card.task_id)?;
                let record = events.iter().rev().find_map(|event| {
                    let TaskEventKind::PullRequestMergeCardPosted {
                        card_id: event_card,
                        url,
                        head,
                    } = &event.kind
                    else {
                        return None;
                    };
                    (*event_card == card_id).then(|| MergeCardRecord {
                        url: url.clone(),
                        head: head.clone(),
                    })
                });
                Ok((card, record))
            })
            .await?;
        let Some(record) = record else {
            return Err(Error::NotMergeCard(card_id));
        };
        Ok((card, record))
    }

    async fn latest_pull_request(&self, task_id: TaskId) -> Result<PullRequestRecord> {
        let events = self
            .read_store(move |reader| reader.events(task_id))
            .await?;
        events
            .iter()
            .rev()
            .find_map(pull_request_record)
            .ok_or(Error::NoPullRequest(task_id))
    }

    async fn task_and_project(&self, task_id: TaskId) -> Result<(Task, Project)> {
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
            Ok((task, project))
        })
        .await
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

fn is_already_exists(error: &Error) -> bool {
    matches!(
        error,
        Error::Gh { stderr, .. } if stderr.to_ascii_lowercase().contains("already exists")
    )
}

fn pull_request_record(event: &TaskEvent) -> Option<PullRequestRecord> {
    let TaskEventKind::PullRequestOpened { url, head, .. } = &event.kind else {
        return None;
    };
    Some(PullRequestRecord {
        url: url.clone(),
        head: head.clone(),
    })
}

fn decision_answer(card: &Card) -> Option<&str> {
    let CardShape::Decision { answer, .. } = &card.shape else {
        return None;
    };
    answer.as_deref()
}

fn merge_card_body(pr: &PullRequest, review_html: Option<&str>) -> String {
    let passed = pr
        .checks
        .iter()
        .filter(|check| check.state == CheckState::Passed)
        .count();
    let mut summary = format!("checks: {passed} passed");
    for check in pr
        .checks
        .iter()
        .filter(|check| check.state != CheckState::Passed)
    {
        summary.push_str(&format!(
            ", {} {}",
            escape_html(&check.name),
            check.state.as_str()
        ));
    }
    let checks = if pr.checks.is_empty() {
        "<li>No checks reported</li>".to_owned()
    } else {
        pr.checks
            .iter()
            .map(|check| {
                format!(
                    "<li>{}: {}</li>",
                    escape_html(&check.name),
                    check.state.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };
    let review = review_html.unwrap_or_default();
    format!(
        "{}<p><a href=\"{}\">PR #{}</a> · head <code>{}</code> · {}</p><ul>{}</ul>",
        review,
        escape_html(&pr.url),
        pr.number,
        escape_html(&short_head(&pr.head)),
        summary,
        checks
    )
}

fn short_head(head: &str) -> String {
    head.chars().take(12).collect()
}

fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}
