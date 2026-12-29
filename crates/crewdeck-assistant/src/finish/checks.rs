use crewdeck_acp::AgentRuntime;
use crewdeck_git::{Git, Inspection};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, LocalMergeCardDetails};
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardShape, CheckStanding, CommitIntoTarget, DecisionOption,
    RequiredChecks, TaskEvent, TaskEventKind, TaskId,
};

use super::{
    DISCARD_OPTION, LocalFinish, LocalMergeCard, LocalState, SHORT_HEAD_CHARS,
    answered_without_outcome, is_open_decision, local_merge_cards, map_git_error, offers_land,
};
use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::pull_request::{has_opened_pull_request, has_pull_request, uses_pull_request};

pub(crate) enum ChecksOutcome {
    Pass(PassedChecks),
    Waiting {
        started: bool,
        commands: Vec<String>,
    },
    Failed(Box<FailedChecks>),
}

#[derive(Default)]
pub(crate) struct PassedChecks {
    head: String,
    checks: RequiredChecks,
}

impl PassedChecks {
    pub(crate) fn head(&self) -> &str {
        &self.head
    }

    pub(crate) fn on(&self, head: &str) -> RequiredChecks {
        if self.head == head {
            self.checks.clone()
        } else {
            RequiredChecks::default()
        }
    }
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
    change: CommitIntoTarget,
    needs_rebase: bool,
}

impl<C> LocalFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    async fn checked(&self, task_id: TaskId) -> Result<Option<Checked>, AssistantToolError> {
        let state = self.state(task_id).await?;
        if is_decided(&state)
            || !(self.has_required_checks(&state).await? || shows_failed_checks(&state))
        {
            return Ok(None);
        }
        self.work_to_check(state).await
    }

    async fn work_to_check(
        &self,
        state: LocalState,
    ) -> Result<Option<Checked>, AssistantToolError> {
        let git = self.git(&state.project);
        let worktree = match git.open_worktree(state.task.id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(None),
            Err(error) => return Err(map_git_error(&error)),
        };
        let opened = has_opened_pull_request(&state);
        let inspection = match git.inspect(&worktree).await {
            Ok(inspection) => inspection,
            Err(crewdeck_git::Error::BaseNotFound(_)) if !opened => return Ok(None),
            Err(error) => return Err(map_git_error(&error)),
        };
        if !opened && (inspection.landed || inspection.ahead_of_base == 0) {
            return Ok(None);
        }
        Ok(Some(Checked {
            change: self.change_to_check(&state, &inspection).await?,
            needs_rebase: !uses_pull_request(&state) && !inspection.can_fast_forward,
            state,
            git,
            inspection,
        }))
    }

    async fn change_to_check(
        &self,
        state: &LocalState,
        inspection: &Inspection,
    ) -> Result<CommitIntoTarget, AssistantToolError> {
        let mut change = inspection.change(state.project.id);
        if uses_pull_request(state) {
            if let Some(base) = crewdeck_forge::shown_target(&state.events) {
                change.base = base;
            }
            change.base_head = self
                .git(&state.project)
                .target_on_origin(&change.base)
                .await
                .map_err(|error| map_git_error(&error))?;
        }
        Ok(change)
    }

    pub(crate) async fn has_required_checks(
        &self,
        state: &LocalState,
    ) -> Result<bool, AssistantToolError> {
        let project_id = state.project.id;
        read_store(&self.store, move |reader| {
            reader.has_required_checks(project_id)
        })
        .await
    }

    pub(crate) async fn checks_before_done(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let Some(checked) = self.checked(task_id).await? else {
            return Ok(ChecksOutcome::Pass(PassedChecks::default()));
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
    ) -> Result<Option<ChecksOutcome>, AssistantToolError> {
        let state = self.state(task_id).await?;
        if is_decided(&state) {
            return Ok(None);
        }
        Ok(Some(match self.work_to_check(state).await? {
            Some(checked) => self.look_at_checks(&checked, false, None).await?,
            None => ChecksOutcome::Pass(PassedChecks::default()),
        }))
    }

    pub(crate) async fn check_again(
        &self,
        task_id: TaskId,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        match self.checked(task_id).await? {
            Some(checked) => self.look_at_checks(&checked, true, None).await,
            None => Ok(ChecksOutcome::Pass(PassedChecks::default())),
        }
    }

    pub(crate) async fn check_pull_request_again(
        &self,
        task_id: TaskId,
    ) -> Result<bool, AssistantToolError> {
        let Some(checked) = self.checked(task_id).await? else {
            return Ok(false);
        };
        let outcome = self.look_at_checks(&checked, true, None).await?;
        Ok(matches!(outcome, ChecksOutcome::Pass(_))
            && !pushed(&checked.state.events, &checked.inspection.head))
    }

    pub(crate) async fn check_pushed_commit(
        &self,
        task_id: TaskId,
    ) -> Result<bool, AssistantToolError> {
        let Some(checked) = self.checked(task_id).await? else {
            return Ok(false);
        };
        if !pushed(&checked.state.events, &checked.inspection.head) {
            return Ok(false);
        }
        let checks = self.required_checks(&checked.change).await?;
        if checks.standing() != CheckStanding::Missing {
            return Ok(false);
        }
        self.look_at_checks(&checked, false, None).await?;
        Ok(true)
    }

    async fn look_at_checks(
        &self,
        checked: &Checked,
        again: bool,
        action: Option<AssistantAction>,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let inspection = &checked.inspection;
        if checked.needs_rebase {
            self.withdraw_cards(checked, |card, _| {
                card.offers(CHECK_AGAIN_OPTION)
                    .then_some("the task branch needs a rebase before it can land")
            })
            .await?;
            return Ok(ChecksOutcome::Pass(PassedChecks::default()));
        }
        let task_id = checked.state.task.id;
        let (checks, started) = self
            .store
            .writer()
            .start_checks(task_id, checked.change.clone(), again)
            .await
            .map_err(map_store_error)?;
        match checks.standing() {
            CheckStanding::Passed => {
                self.withdraw_cards(checked, |card, _| {
                    card.offers(CHECK_AGAIN_OPTION)
                        .then_some("the required checks do not hold this work back any more")
                })
                .await?;
                Ok(ChecksOutcome::Pass(PassedChecks {
                    head: inspection.head.clone(),
                    checks,
                }))
            }
            CheckStanding::Missing | CheckStanding::Waiting => {
                self.withdraw_cards(checked, |card, record| {
                    if record.head == inspection.head {
                        offers_land(card)
                            .then_some("the required checks have not passed for this commit yet")
                    } else {
                        Some("the task branch moved after this card was posted")
                    }
                })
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
        let body = failed_card_body(&checked.change, &failed.checks);
        let shown = self
            .withdraw_cards(checked, |card, record| {
                (!record.is_for(inspection) || card.body_html != body)
                    .then_some("crewdeck looked at the required checks again")
            })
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
                        LocalMergeCardDetails::new(
                            inspection.branch.clone(),
                            inspection.change(state.project.id),
                        ),
                        action,
                    )
                    .await
                    .map_err(map_store_error)?,
            ),
        };
        self.ensure_waiting(state.task.id).await?;
        Ok(())
    }

    async fn withdraw_cards(
        &self,
        checked: &Checked,
        reason_to_withdraw: impl Fn(&Card, &LocalMergeCard) -> Option<&'static str>,
    ) -> Result<Option<Card>, AssistantToolError> {
        let Checked { state, git, .. } = checked;
        let mut kept = None;
        for record in local_merge_cards(&state.events) {
            let Some(card) = state
                .cards
                .iter()
                .find(|card| card.id == record.card_id && is_open_decision(card))
            else {
                continue;
            };
            let Some(reason) = reason_to_withdraw(card, &record) else {
                kept = Some(card.clone());
                continue;
            };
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
    ) -> Result<RequiredChecks, AssistantToolError> {
        let change = change.clone();
        read_store(&self.store, move |reader| reader.required_checks(&change)).await
    }

    pub(crate) async fn held_back_from_push(
        &self,
        state: &LocalState,
        inspection: &Inspection,
    ) -> Result<Option<String>, AssistantToolError> {
        if !self.has_required_checks(state).await? {
            return Ok(None);
        }
        let change = self.change_to_check(state, inspection).await?;
        self.held_back_by_checks(&change).await
    }

    pub(crate) async fn held_back_by_checks(
        &self,
        change: &CommitIntoTarget,
    ) -> Result<Option<String>, AssistantToolError> {
        let checks = self.required_checks(change).await?;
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

fn is_decided(state: &LocalState) -> bool {
    is_finished(state.task.state) || answered_without_outcome(state).is_some()
}

fn shows_failed_checks(state: &LocalState) -> bool {
    !has_pull_request(&state.events)
        && state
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

fn failed_card_body(change: &CommitIntoTarget, checks: &RequiredChecks) -> String {
    let base = escape_html(&change.base);
    let short =
        |commit: &str| escape_html(&commit.chars().take(SHORT_HEAD_CHARS).collect::<String>());
    format!(
        "<p>This work cannot go into <code>{base}</code> until every required check passes.</p>{}<p class=\"faint\">commit <code>{}</code> · onto <code>{base}</code> at <code>{}</code></p><p>The assistant has the output and gets this fixed, so you can wait. Check again runs the checks that did not pass once more. Discard removes the task's worktree and branch without merging them; the work is kept and can be started again. If a check is wrong for this project, change it in Settings &gt; Projects.</p>",
        checks.html(),
        short(&change.head),
        short(&change.base_head),
    )
}
