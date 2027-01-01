use crewdeck_types::{
    CHECK_AGAIN_OPTION, CHECK_MINUTES_MAX, CHECKS_PER_PROJECT, CardId, CheckCommand, CheckId,
    CheckResult, CheckRun, CommitIntoTarget, InboxMessageBody, InboxRecipient, ProjectCheck,
    ProjectId, RequiredChecks, Task, TaskEvent, TaskEventKind, TaskId, TaskState, first_target,
};
use rusqlite::{OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::{Writer, moving};
use crate::batches::{self, BatchState};
use crate::checks::{self, MINUTE_MS, command_json, has_waiting_run, open_rounds, required};
use crate::queries;
use crate::{Error, Result, second_targets};

fn time_limit_ms(minutes: u32) -> Result<i64> {
    if !(1..=CHECK_MINUTES_MAX).contains(&minutes) {
        return Err(Error::Invalid(format!(
            "the time limit of a check must be between 1 and {CHECK_MINUTES_MAX} minutes"
        )));
    }
    Ok(i64::from(minutes) * MINUTE_MS)
}

pub(super) fn insert(
    tx: &Transaction<'_>,
    project_id: ProjectId,
    command: &CheckCommand,
    minutes: u32,
) -> Result<ProjectCheck> {
    let time_limit_ms = time_limit_ms(minutes)?;
    let saved = checks::of_project(tx, project_id)?;
    if saved.iter().any(|check| check.command == *command) {
        return Err(Error::AlreadyExists(format!(
            "this project already runs `{command}`"
        )));
    }
    if saved.len() >= CHECKS_PER_PROJECT {
        return Err(Error::Invalid(format!(
            "a project can have at most {CHECKS_PER_PROJECT} required checks; delete one first, or put the steps in one script"
        )));
    }
    let id = CheckId::new();
    tx.execute(
        "INSERT INTO project_checks (id, project_id, position, command, time_limit_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id.to_string(),
            project_id.to_string(),
            i64::try_from(saved.len()).unwrap_or(i64::MAX),
            command_json(command)?,
            time_limit_ms
        ],
    )?;
    checks::require(tx, id).map(checks::StoredCheck::view)
}

impl Writer {
    pub async fn add_project_check(
        &self,
        project_id: ProjectId,
        command: CheckCommand,
        minutes: u32,
    ) -> Result<ProjectCheck> {
        self.write(move |tx, _now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            insert(tx, project_id, &command, minutes)
        })
        .await
    }

    pub async fn set_check_minutes(&self, id: CheckId, minutes: u32) -> Result<ProjectCheck> {
        let time_limit_ms = time_limit_ms(minutes)?;
        self.write(move |tx, _now| {
            checks::require(tx, id)?;
            tx.execute(
                "UPDATE project_checks SET time_limit_ms = ?1 WHERE id = ?2",
                params![time_limit_ms, id.to_string()],
            )?;
            checks::require(tx, id).map(checks::StoredCheck::view)
        })
        .await
    }

    pub async fn delete_project_check(&self, id: CheckId) -> Result<ProjectCheck> {
        self.write_checks(move |tx, now| {
            let check = checks::require(tx, id)?;
            tx.execute("DELETE FROM project_checks WHERE id = ?1", [id.to_string()])?;
            let rest = checks::of_project(tx, check.project_id)?;
            for (position, left) in (0_i64..).zip(&rest) {
                tx.execute(
                    "UPDATE project_checks SET position = ?1 WHERE id = ?2",
                    params![position, left.id.to_string()],
                )?;
            }
            tx.execute(
                "DELETE FROM check_runs WHERE project_id = ?1 AND command = ?2 AND result IS NULL",
                params![check.project_id.to_string(), command_json(&check.command)?],
            )?;
            end_rounds(tx, check.project_id, now)?;
            look_again_at_held_work(tx, check.project_id, now)?;
            Ok(check.view())
        })
        .await
    }

    pub async fn start_checks(
        &self,
        task_id: TaskId,
        change: CommitIntoTarget,
        again: bool,
    ) -> Result<(RequiredChecks, bool)> {
        self.write_checks(move |tx, now| {
            let task = queries::require_task(tx, task_id)?;
            if is_finished(&task) || task.project_id != change.project_id {
                return Err(Error::Invalid(format!(
                    "task {task_id} cannot start checks for this commit"
                )));
            }
            moving::refuse_while_moving(tx, task_id)?;
            if batches::batch_led_by(tx, task_id, &change.head)?.is_none() {
                let requests = second_targets::of_task(tx, task_id)?;
                let events = queries::events(tx, task_id)?;
                let first = first_target(&events, &requests);
                let second = second_targets::of_project(tx, change.project_id)?;
                let is_second = |round: &CommitIntoTarget| {
                    first != Some(round.base.as_str())
                        && second
                            .iter()
                            .map(|second| &second.branch)
                            .chain(requests.iter().map(|request| &request.target))
                            .any(|target| *target == round.base)
                };
                stop_rounds(tx, &task, now, |round| {
                    let of_batch = batches::batch_led_by(tx, task_id, &round.head)?
                        .is_some_and(|batch| batch.state == BatchState::Open);
                    Ok(*round != change && !of_batch && is_second(round) == is_second(&change))
                })?;
            }
            let checks = required(tx, &change)?;
            let mut asked = Vec::new();
            for check in &checks.0 {
                match check.run {
                    CheckRun::Waiting => {}
                    CheckRun::Ended { .. } if !(again && check.failed()) => continue,
                    CheckRun::Missing | CheckRun::Ended { .. } => {
                        insert_run(tx, &change, &check.command, now)?;
                    }
                }
                asked.push(check);
            }
            let starts = asked.iter().any(|check| check.run != CheckRun::Waiting);
            if asked.is_empty()
                || (!starts && open_rounds(tx, change.project_id, task_id)?.contains(&change))
            {
                return Ok((checks, false));
            }
            let commands = asked
                .iter()
                .map(|check| check.command.to_string())
                .collect();
            queries::append_event(
                tx,
                task_id,
                now,
                TaskEventKind::ChecksStarted {
                    base: change.base.clone(),
                    base_head: change.base_head.clone(),
                    head: change.head.clone(),
                    commands,
                },
            )?;
            Ok((required(tx, &change)?, true))
        })
        .await
    }

    pub async fn stop_checks(&self, task_id: TaskId, head: String) -> Result<()> {
        self.write_checks(move |tx, now| {
            let task = queries::require_task(tx, task_id)?;
            stop_rounds(tx, &task, now, |round| Ok(round.head == head))
        })
        .await
    }

    pub async fn begin_check_run(&self, id: Uuid) -> Result<bool> {
        self.write(move |tx, now| {
            let begun = tx.execute(
                "UPDATE check_runs SET started_at_ms = ?1 WHERE id = ?2 AND result IS NULL",
                params![now, id.to_string()],
            )?;
            Ok(begun > 0)
        })
        .await
    }

    pub async fn end_check_run(
        &self,
        id: Uuid,
        result: CheckResult,
        last_output: String,
    ) -> Result<()> {
        self.write_checks(move |tx, now| {
            let project_id = tx
                .query_row(
                    "UPDATE check_runs SET result = ?1, last_output = ?2,
                            ended_at_ms = max(?3, started_at_ms)
                     WHERE id = ?4 AND result IS NULL RETURNING project_id",
                    params![result.as_str(), last_output, now, id.to_string()],
                    |row| queries::parse::<ProjectId>(row, 0),
                )
                .optional()?;
            match project_id {
                Some(project_id) => end_rounds(tx, project_id, now),
                None => Ok(()),
            }
        })
        .await
    }

    async fn write_checks<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(op, move |_| {
            inbox_version.send_modify(|version| *version += 1);
        })
        .await
    }
}

fn insert_run(
    tx: &Transaction<'_>,
    change: &CommitIntoTarget,
    command: &CheckCommand,
    now: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO check_runs (id, project_id, base, base_head, head, command, started_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            Uuid::now_v7().to_string(),
            change.project_id.to_string(),
            change.base,
            change.base_head,
            change.head,
            command_json(command)?,
            now
        ],
    )?;
    Ok(())
}

fn is_finished(task: &Task) -> bool {
    matches!(
        task.state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    )
}

fn unfinished_tasks(tx: &Transaction<'_>, project_id: ProjectId) -> Result<Vec<Task>> {
    let mut tasks = queries::tasks(tx, project_id)?;
    tasks.retain(|task| !is_finished(task));
    Ok(tasks)
}

pub(super) fn forget_project(tx: &Transaction<'_>, project_id: ProjectId) -> Result<()> {
    for table in ["check_runs", "project_checks"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE project_id = ?1"),
            [project_id.to_string()],
        )?;
    }
    Ok(())
}

pub(super) fn stop_rounds(
    tx: &Transaction<'_>,
    task: &Task,
    now: i64,
    stops: impl Fn(&CommitIntoTarget) -> Result<bool>,
) -> Result<()> {
    for round in open_rounds(tx, task.project_id, task.id)? {
        if !stops(&round)? {
            continue;
        }
        let mut shared = false;
        for other in unfinished_tasks(tx, task.project_id)? {
            shared |= other.id != task.id
                && open_rounds(tx, other.project_id, other.id)?.contains(&round);
        }
        if !shared {
            tx.execute(
                "DELETE FROM check_runs WHERE project_id = ?1 AND base = ?2 AND base_head = ?3
                     AND head = ?4 AND result IS NULL",
                params![
                    round.project_id.to_string(),
                    round.base,
                    round.base_head,
                    round.head
                ],
            )?;
        }
        queries::append_event(
            tx,
            task.id,
            now,
            TaskEventKind::ChecksStopped {
                base: round.base,
                base_head: round.base_head,
                head: round.head,
            },
        )?;
    }
    Ok(())
}

fn end_rounds(tx: &Transaction<'_>, project_id: ProjectId, now: i64) -> Result<()> {
    for task in unfinished_tasks(tx, project_id)? {
        for round in open_rounds(tx, project_id, task.id)? {
            if has_waiting_run(tx, &round)? {
                continue;
            }
            let failed = required(tx, &round)?.failed();
            queries::append_event(
                tx,
                task.id,
                now,
                TaskEventKind::ChecksEnded {
                    base: round.base,
                    base_head: round.base_head,
                    head: round.head.clone(),
                    failed,
                },
            )?;
            tell_assistant(tx, task.id, round.head, now)?;
        }
    }
    Ok(())
}

fn look_again_at_held_work(tx: &Transaction<'_>, project_id: ProjectId, now: i64) -> Result<()> {
    for task in unfinished_tasks(tx, project_id)? {
        for card in queries::open_decisions(tx, task.id)? {
            if !card.offers(CHECK_AGAIN_OPTION) {
                continue;
            }
            let held = match batches::batch_on_card(tx, card.id)? {
                Some(batch) => Some(batch.change.head),
                None => held_on_card(&queries::events(tx, task.id)?, card.id),
            };
            if let Some(head) = held {
                tell_assistant(tx, task.id, head, now)?;
            }
        }
    }
    Ok(())
}

fn held_on_card(events: &[TaskEvent], id: CardId) -> Option<String> {
    let did_not_pass = |commit: &str| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::ChecksEnded { head, failed, .. }
                    if head == commit && !failed.is_empty()
            )
        })
    };
    events
        .iter()
        .rev()
        .find_map(|event| match event.kind.on_any_target() {
            TaskEventKind::LocalMergeCardPosted { card_id, head, .. } if *card_id == id => {
                Some(head.clone())
            }
            TaskEventKind::PullRequestMergeCardPosted {
                card_id,
                task_head,
                head,
                ..
            } if *card_id == id => task_head
                .iter()
                .chain([head])
                .find(|head| did_not_pass(head))
                .cloned(),
            _ => None,
        })
}

fn tell_assistant(tx: &Transaction<'_>, task_id: TaskId, head: String, now: i64) -> Result<()> {
    let body = InboxMessageBody::ChecksEnded { task_id, head };
    let waiting = queries::unacknowledged_inbox_messages(tx, &InboxRecipient::Assistant)?;
    if waiting
        .iter()
        .any(|message| message.body == body && message.delivery_attempts == 0)
    {
        return Ok(());
    }
    queries::insert_inbox_message(tx, &InboxRecipient::Assistant, body, now)?;
    Ok(())
}
