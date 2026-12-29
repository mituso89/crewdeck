use crewdeck_acp::AgentRuntime;
use crewdeck_git::{Git, Inspection};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, LocalMergeCardDetails};
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardShape, CheckStanding, CheckedFor, CommitIntoTarget,
    DecisionOption, RequiredChecks, TaskEvent, TaskEventKind, TaskId,
};

use super::{
    DISCARD_OPTION, LocalFinish, LocalMergeCard, LocalState, SHORT_HEAD_CHARS,
    answered_without_outcome, is_open_decision, local_merge_cards, map_git_error,
};
use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::pull_request::{has_pull_request, uses_pull_request};

pub(crate) enum ChecksOutcome {
    Pass,
    Waiting {
        started: bool,
        commands: Vec<String>,
    },
    Failed(Box<FailedChecks>),
}

pub(crate) struct FailedChecks {
    pub(crate) checks: RequiredChecks,
    pub(crate) head: String,
    pub(crate) card: Option<Card>,
    pub(crate) posted: bool,
}

struct Checked {
    state: LocalState,
    git: Git,
    inspection: Inspection,
    checked_for: CheckedFor,
}

impl Checked {
    fn change(&self) -> CommitIntoTarget {
        self.inspection.change(self.state.project.id)
    }
}

impl<C> LocalFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    async fn checked(&self, task_id: TaskId) -> Result<Option<Checked>, AssistantToolError> {
        let state = self.state(task_id).await?;
        if is_finished(state.task.state)
            || answered_without_outcome(&state).is_some()
            || !(self.has_required_checks(&state).await? || shows_failed_checks(&state))
        {
            return Ok(None);
        }
        let git = self.git(&state.project);
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(None),
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = match git.inspect(&worktree).await {
            Ok(inspection) => inspection,
            Err(crewdeck_git::Error::BaseNotFound(_)) => return Ok(None),
            Err(error) => return Err(map_git_error(&error)),
        };
        if inspection.landed || inspection.ahead_of_base == 0 {
            return Ok(None);
        }
        let checked_for = if uses_pull_request(&state) {
            CheckedFor::AnyTarget
        } else {
            CheckedFor::ThisTarget
        };
        Ok(Some(Checked {
            state,
            git,
            inspection,
            checked_for,
        }))
    }

    async fn has_required_checks(&self, state: &LocalState) -> Result<bool, AssistantToolError> {
        let project_id = state.project.id;
        read_store(&self.store, move |reader| {
            let checks = reader.project_checks()?;
            Ok(checks.iter().any(|check| check.project_id == project_id))
        })
        .await
    }

    pub(crate) async fn checks_before_done(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let Some(checked) = self.checked(task_id).await? else {
            return Ok(ChecksOutcome::Pass);
        };
        if !checked.inspection.dirty_files.is_empty() {
            return Err(AssistantToolError::Refused(format!(
                "the task worktree has uncommitted changes: {}; ask the crewmate to commit or remove them before settling",
                super::dirty_file_list(&checked.inspection.dirty_files)
            )));
        }
        self.look_at_checks(&checked, false, action).await
    }

    pub(crate) async fn checks_ended(
        &self,
        task_id: TaskId,
        head: &str,
    ) -> Result<Option<ChecksOutcome>, AssistantToolError> {
        match self.checked(task_id).await? {
            Some(checked) if checked.inspection.head == head => {
                self.look_at_checks(&checked, false, None).await.map(Some)
            }
            _ => Ok(None),
        }
    }

    pub(crate) async fn check_again(
        &self,
        task_id: TaskId,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        match self.checked(task_id).await? {
            Some(checked) => self.look_at_checks(&checked, true, None).await,
            None => Ok(ChecksOutcome::Pass),
        }
    }

    pub(crate) async fn check_pushed_commit(
        &self,
        task_id: TaskId,
    ) -> Result<(), AssistantToolError> {
        let Some(checked) = self.checked(task_id).await? else {
            return Ok(());
        };
        if !pushed(&checked.state.events, &checked.inspection.head) {
            return Ok(());
        }
        let change = checked.change();
        let checks = self.required_checks(&change, checked.checked_for).await?;
        if checks.standing() == CheckStanding::Missing {
            self.look_at_checks(&checked, false, None).await?;
        }
        Ok(())
    }

    async fn look_at_checks(
        &self,
        checked: &Checked,
        again: bool,
        action: Option<AssistantAction>,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let inspection = &checked.inspection;
        if checked.checked_for == CheckedFor::ThisTarget && !inspection.can_fast_forward {
            self.withdraw_failed_cards(
                checked,
                |_, _| false,
                "the task branch needs a rebase before it can land",
            )
            .await?;
            return Ok(ChecksOutcome::Pass);
        }
        let task_id = checked.state.task.id;
        let (checks, started) = self
            .store
            .writer()
            .start_checks(task_id, checked.change(), checked.checked_for, again)
            .await
            .map_err(map_store_error)?;
        match checks.standing() {
            CheckStanding::Passed => {
                self.withdraw_failed_cards(
                    checked,
                    |_, _| false,
                    "the required checks do not hold this work back any more",
                )
                .await?;
                Ok(ChecksOutcome::Pass)
            }
            CheckStanding::Missing | CheckStanding::Waiting => {
                self.withdraw_failed_cards(
                    checked,
                    |_, record| record.head == inspection.head,
                    "the task branch moved after this card was posted",
                )
                .await?;
                Ok(ChecksOutcome::Waiting {
                    started,
                    commands: checks.commands(),
                })
            }
            CheckStanding::Failed => {
                let mut failed = FailedChecks {
                    checks,
                    head: inspection.head.clone(),
                    card: None,
                    posted: false,
                };
                if !has_pull_request(&checked.state.events) {
                    self.show_failed_checks(checked, &mut failed, action)
                        .await?;
                }
                Ok(ChecksOutcome::Failed(Box::new(failed)))
            }
        }
    }

    async fn show_failed_checks(
        &self,
        checked: &Checked,
        failed: &mut FailedChecks,
        action: Option<AssistantAction>,
    ) -> Result<(), AssistantToolError> {
        let Checked {
            state, inspection, ..
        } = checked;
        let body = failed_card_body(inspection, &failed.checks);
        let shown = self
            .withdraw_failed_cards(
                checked,
                |card, record| record.is_for(inspection) && card.body_html == body,
                "crewdeck looked at the required checks again",
            )
            .await?;
        failed.posted = shown.is_none();
        failed.card = match shown {
            Some(card) => Some(card),
            None => Some(
                self.store
                    .writer()
                    .emit_local_merge_card_with_action(
                        state.task.id,
                        format!("A required check failed: {}", state.task.title),
                        body,
                        failed_card_shape(true),
                        LocalMergeCardDetails::new(inspection.branch.clone(), checked.change()),
                        action,
                    )
                    .await
                    .map_err(map_store_error)?,
            ),
        };
        self.ensure_waiting(state.task.id).await?;
        Ok(())
    }

    async fn withdraw_failed_cards(
        &self,
        checked: &Checked,
        stays: impl Fn(&Card, &LocalMergeCard) -> bool,
        reason: &str,
    ) -> Result<Option<Card>, AssistantToolError> {
        let Checked { state, git, .. } = checked;
        let mut kept = None;
        for record in local_merge_cards(&state.events) {
            let Some(card) = state.cards.iter().find(|card| {
                card.id == record.card_id
                    && is_open_decision(card)
                    && card.offers(CHECK_AGAIN_OPTION)
            }) else {
                continue;
            };
            if stays(card, &record) {
                kept = Some(card.clone());
                continue;
            }
            git.keep(state.task.id, &record.head)
                .await
                .map_err(|error| map_git_error(&error))?;
            self.store
                .writer()
                .expire_decision(card.id, reason.to_owned())
                .await
                .map_err(map_store_error)?;
        }
        Ok(kept)
    }

    pub(crate) async fn required_checks(
        &self,
        change: &CommitIntoTarget,
        checked_for: CheckedFor,
    ) -> Result<RequiredChecks, AssistantToolError> {
        let change = change.clone();
        read_store(&self.store, move |reader| {
            reader.required_checks(&change, checked_for)
        })
        .await
    }

    pub(crate) async fn held_back_by_checks(
        &self,
        change: &CommitIntoTarget,
        checked_for: CheckedFor,
    ) -> Result<Option<String>, AssistantToolError> {
        let checks = self.required_checks(change, checked_for).await?;
        Ok(checks.hold_back_reason(&change.head).map(|reason| {
            format!(
                "{reason}; call settle_task with outcome done again so crewdeck can run the checks"
            )
        }))
    }
}

impl LocalMergeCard {
    fn is_for(&self, inspection: &Inspection) -> bool {
        self.head == inspection.head
            && self.base == inspection.base
            && self.base_head.as_deref() == Some(inspection.base_head.as_str())
    }
}

fn shows_failed_checks(state: &LocalState) -> bool {
    state
        .cards
        .iter()
        .any(|card| is_open_decision(card) && card.offers(CHECK_AGAIN_OPTION))
}

pub(crate) fn pushed(events: &[TaskEvent], commit: &str) -> bool {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            TaskEventKind::PullRequestOpened { head, .. } => Some(head == commit),
            _ => None,
        })
        .unwrap_or(false)
}

pub(super) fn failed_card_shape(can_discard: bool) -> CardShape {
    let mut options = vec![DecisionOption {
        id: CHECK_AGAIN_OPTION.to_owned(),
        label: "Check again".to_owned(),
        recommended: false,
    }];
    if can_discard {
        options.push(DecisionOption {
            id: DISCARD_OPTION.to_owned(),
            label: "Discard".to_owned(),
            recommended: false,
        });
    }
    CardShape::Decision {
        options,
        answer: None,
        expired_at_ms: None,
    }
}

fn failed_card_body(inspection: &Inspection, checks: &RequiredChecks) -> String {
    let base = escape_html(&inspection.base);
    let short =
        |commit: &str| escape_html(&commit.chars().take(SHORT_HEAD_CHARS).collect::<String>());
    format!(
        "<p>This work cannot go into <code>{base}</code> until every required check passes.</p>{}<p class=\"faint\">commit <code>{}</code> · onto <code>{base}</code> at <code>{}</code></p><p>The assistant has the output and gets this fixed, so you can wait. Check again runs the checks that did not pass once more. Discard removes the task's worktree and branch without merging them; the work is kept and can be started again. If a check is wrong for this project, change it in Settings &gt; Projects.</p>",
        checks.html(),
        short(&inspection.head),
        short(&inspection.base_head),
    )
}
