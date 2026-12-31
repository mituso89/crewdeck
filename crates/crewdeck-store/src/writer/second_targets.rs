use crewdeck_types::{
    Card, CardId, CardPurpose, CardShape, ProjectId, SecondTarget, TESTER_PROBLEM_OPTION,
    TaskEvent, TaskEventKind, TaskId, TaskPullRequestState,
};
use rusqlite::{Transaction, params};
use uuid::Uuid;

use super::{CardDraft, Writer, check_required, insert_card, validate_card_shape};
use crate::queries::{self, CardOrigin};
use crate::{Error, Result, second_targets};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedPullRequest {
    pub target: String,
    pub branch: String,
    pub head: String,
    pub task_head: String,
    pub draft: bool,
    pub url: String,
    pub number: u64,
}

fn optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub(super) fn forget_project(tx: &Transaction<'_>, project_id: ProjectId) -> Result<()> {
    tx.execute(
        "DELETE FROM second_targets WHERE project_id = ?1",
        [project_id.to_string()],
    )?;
    Ok(())
}

pub(super) fn end_pull_request(
    tx: &Transaction<'_>,
    task_id: TaskId,
    url: &str,
    state: TaskPullRequestState,
    now: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE task_pull_requests SET state = ?1, ended_at_ms = ?2
         WHERE task_id = ?3 AND url = ?4 AND state <> ?1",
        params![state.as_str(), now, task_id.to_string(), url],
    )?;
    Ok(())
}

fn save_opened(
    tx: &Transaction<'_>,
    task_id: TaskId,
    opened: &OpenedPullRequest,
    now: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE task_pull_requests SET state = 'closed', ended_at_ms = ?1
         WHERE task_id = ?2 AND target = ?3 AND state = 'open' AND url IS NOT ?4",
        params![now, task_id.to_string(), opened.target, opened.url],
    )?;
    tx.execute(
        "INSERT INTO task_pull_requests
             (id, task_id, target, branch, head, task_head, draft, url, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (task_id, url) DO UPDATE SET
             target = excluded.target,
             branch = excluded.branch,
             head = excluded.head,
             task_head = excluded.task_head,
             draft = excluded.draft,
             state = 'open',
             ended_at_ms = NULL",
        params![
            Uuid::now_v7().to_string(),
            task_id.to_string(),
            opened.target,
            opened.branch,
            opened.head,
            opened.task_head,
            opened.draft,
            opened.url,
            now
        ],
    )?;
    Ok(())
}

fn still_counts(card: &Card) -> bool {
    match &card.shape {
        CardShape::Decision {
            answer,
            expired_at_ms,
            ..
        } => expired_at_ms.is_none() && answer.as_deref() != Some(TESTER_PROBLEM_OPTION),
        CardShape::Note => true,
    }
}

impl Writer {
    pub async fn set_second_target(&self, wanted: SecondTarget) -> Result<SecondTarget> {
        check_required("the branch of the second target", &wanted.branch)?;
        let saved = SecondTarget {
            branch: wanted.branch.trim().to_owned(),
            first_label: optional(wanted.first_label),
            first_assignee: optional(wanted.first_assignee),
            ..wanted
        };
        self.write(move |tx, _now| {
            if queries::project(tx, saved.project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: saved.project_id.to_string(),
                });
            }
            tx.execute(
                "INSERT INTO second_targets
                     (project_id, branch, first_draft, first_label, first_assignee)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (project_id) DO UPDATE SET
                     branch = excluded.branch,
                     first_draft = excluded.first_draft,
                     first_label = excluded.first_label,
                     first_assignee = excluded.first_assignee",
                params![
                    saved.project_id.to_string(),
                    saved.branch,
                    saved.first_draft,
                    saved.first_label,
                    saved.first_assignee
                ],
            )?;
            Ok(saved)
        })
        .await
    }

    pub async fn remove_second_target(&self, project_id: ProjectId) -> Result<()> {
        self.write(move |tx, _now| forget_project(tx, project_id))
            .await
    }

    pub async fn record_task_pull_request_opened(
        &self,
        task_id: TaskId,
        opened: OpenedPullRequest,
    ) -> Result<TaskEvent> {
        if opened.number == 0 {
            return Err(Error::Invalid(
                "pull request number must be positive".to_owned(),
            ));
        }
        let kind = self.on_its_target(TaskEventKind::PullRequestOpened {
            url: opened.url.clone(),
            head: opened.head.clone(),
            number: opened.number,
            branch: opened.branch.clone(),
        });
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            save_opened(tx, task_id, &opened, now)?;
            queries::append_event(tx, task_id, now, kind)
        })
        .await
    }

    pub async fn keep_task_pull_request(
        &self,
        task_id: TaskId,
        opened: OpenedPullRequest,
    ) -> Result<()> {
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            save_opened(tx, task_id, &opened, now)
        })
        .await
    }

    pub async fn record_pull_request_ready(&self, task_id: TaskId, url: String) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE task_pull_requests SET draft = 0 WHERE task_id = ?1 AND url = ?2",
                params![task_id.to_string(), url],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_pull_request_closed(&self, task_id: TaskId, url: String) -> Result<()> {
        self.write(move |tx, now| {
            end_pull_request(tx, task_id, &url, TaskPullRequestState::Closed, now)
        })
        .await
    }

    pub async fn emit_untested_card(
        &self,
        task_id: TaskId,
        target: String,
        head: String,
        title: String,
        body_html: String,
        shape: CardShape,
    ) -> Result<Card> {
        let (kind, options) = validate_card_shape(&shape)?;
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                queries::require_task(tx, task_id)?;
                let card = insert_card(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id,
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Assistant,
                        purpose: CardPurpose::Decision,
                        remember_command: None,
                        resume_on_resolve: false,
                    },
                    now,
                )?;
                queries::append_event(
                    tx,
                    task_id,
                    now,
                    TaskEventKind::UntestedWorkCardPosted {
                        card_id: card.id,
                        target,
                        head,
                    },
                )?;
                Ok(card)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn emit_tester_card(
        &self,
        task_id: TaskId,
        url: String,
        title: String,
        body_html: String,
        shape: CardShape,
    ) -> Result<Card> {
        let (kind, options) = validate_card_shape(&shape)?;
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                queries::require_task(tx, task_id)?;
                let merged = second_targets::of_task(tx, task_id)?
                    .into_iter()
                    .find(|request| request.url.as_deref() == Some(url.as_str()));
                let Some(merged) =
                    merged.filter(|request| request.state == TaskPullRequestState::Merged)
                else {
                    return Err(Error::Invalid(format!(
                        "{url} is not merged, so there is nothing to test"
                    )));
                };
                if let Some(card_id) = merged.tester_card_id
                    && let Some(card) = queries::card(tx, card_id)?
                    && still_counts(&card)
                {
                    return Ok(card);
                }
                let card = insert_card(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id,
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Assistant,
                        purpose: CardPurpose::Decision,
                        remember_command: None,
                        resume_on_resolve: false,
                    },
                    now,
                )?;
                tx.execute(
                    "UPDATE task_pull_requests SET tester_card_id = ?1
                     WHERE task_id = ?2 AND url = ?3",
                    params![card.id.to_string(), task_id.to_string(), url],
                )?;
                Ok(card)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }
}
