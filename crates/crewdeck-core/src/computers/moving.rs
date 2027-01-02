use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_types::{
    CommandError, ComputerId, ComputerMoveResult, ComputerMoveView, CoreAnswer, CoreCommand,
    DeviceId, DirectMoveAnswer, DirectMoveStep, MovePlace, MovePreview, MoveRoute, MoveStart,
    MoveTarget, MoveToComputer, ProjectId, TaskId,
};
use tokio::sync::watch;

use super::Computers;
use super::place::Place;
use super::problem::plain;
use crate::Core;
use crate::copies::name_of_this_computer;
use crate::moving::{PARCEL_MAX_BYTES, PART_BYTES};

const KEPT_BY_THE_USER: &str = "you kept it here";
const STAYS_STOPPED: &str = "The task stays where it was, and its crewmate is stopped. Move it again, or ask the assistant to go on with it.";

enum End<'a> {
    Here(&'a Core),
    There(Arc<Place>, DeviceId),
}

enum Work {
    Ready {
        preview: Box<MovePreview>,
        fork: String,
    },
    Opened {
        start: MoveStart,
        computer: String,
        key: String,
    },
}

struct WaitShown<'a>(&'a watch::Sender<Option<TaskId>>);

impl Drop for WaitShown<'_> {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}

struct Sent<'a> {
    waits_for_copy: &'a watch::Sender<Option<TaskId>>,
    source: &'a End<'a>,
    target: &'a End<'a>,
    task_id: TaskId,
    commit: &'a str,
}

enum Failed {
    BeforeOpening(CommandError),
    WhileOpening(CommandError),
}

fn refused(message: impl Into<String>) -> CommandError {
    CommandError {
        message: message.into(),
    }
}

impl End<'_> {
    fn name(&self) -> String {
        match self {
            Self::Here(_) => name_of_this_computer(),
            Self::There(place, _) => place.computer.name.clone(),
        }
    }

    fn shown_name(&self) -> String {
        match self {
            Self::Here(_) => "this computer".to_owned(),
            Self::There(place, _) => place.computer.name.clone(),
        }
    }

    fn computer_id(&self) -> Option<ComputerId> {
        match self {
            Self::Here(_) => None,
            Self::There(place, _) => Some(place.computer.id),
        }
    }

    fn look_again(&self) {
        if let Self::There(place, _) = self {
            place.look_again.notify_one();
        }
    }

    fn odd_answer(&self) -> CommandError {
        refused(format!(
            "crewdeck on {} answered something else than it was asked.",
            self.shown_name()
        ))
    }

    async fn ask(&self, step: DirectMoveStep) -> Result<DirectMoveAnswer, CommandError> {
        let command = CoreCommand::DirectMove(step);
        let answer = match self {
            Self::Here(core) => core.answer(command).await?,
            Self::There(place, device_id) => place.request(*device_id, command).await?,
        };
        match answer {
            CoreAnswer::DirectMove(answer) => Ok(answer),
            _ => Err(self.odd_answer()),
        }
    }

    async fn places(&self, base: &str, fork: &str) -> Result<Vec<MovePlace>, CommandError> {
        let step = DirectMoveStep::Places {
            base: base.to_owned(),
            fork: fork.to_owned(),
        };
        match self.ask(step).await? {
            DirectMoveAnswer::Places { places } => Ok(places),
            _ => Err(self.odd_answer()),
        }
    }

    async fn arrived(
        &self,
        waits_for_copy: &watch::Sender<Option<TaskId>>,
        id: TaskId,
        commit: &str,
        step: DirectMoveStep,
    ) -> Result<Option<String>, CommandError> {
        let mut answer = self.ask(step).await?;
        if answer == DirectMoveAnswer::CopyIsBehind {
            waits_for_copy.send_replace(Some(id));
            let _shown = WaitShown(waits_for_copy);
            let step = DirectMoveStep::WaitForCopy {
                id,
                commit: commit.to_owned(),
            };
            answer = self.ask(step).await?;
        }
        match answer {
            DirectMoveAnswer::Opened { key, .. } => Ok(Some(plain(&key))),
            DirectMoveAnswer::NotOpened => Ok(None),
            _ => Err(self.odd_answer()),
        }
    }

    async fn settle(
        &self,
        waits_for_copy: &watch::Sender<Option<TaskId>>,
        id: TaskId,
        commit: &str,
    ) -> Result<Option<String>, CommandError> {
        let step = DirectMoveStep::Settle {
            id,
            commit: commit.to_owned(),
        };
        self.arrived(waits_for_copy, id, commit, step).await
    }

    async fn forget_what_arrived(&self, id: TaskId, commit: &str) {
        let step = DirectMoveStep::Settle {
            id,
            commit: commit.to_owned(),
        };
        match self {
            Self::Here(_) => {
                let _ = self.ask(step).await;
            }
            Self::There(place, device_id) => {
                let (place, device_id) = (Arc::clone(place), *device_id);
                tokio::spawn(async move {
                    let _ = place
                        .request(device_id, CoreCommand::DirectMove(step))
                        .await;
                });
            }
        }
    }

    async fn keep(&self, task_id: TaskId, reason: impl Into<String>) -> Result<(), CommandError> {
        let step = DirectMoveStep::Keep {
            task_id,
            reason: reason.into(),
        };
        match self.ask(step).await? {
            DirectMoveAnswer::Noted => Ok(()),
            _ => Err(self.odd_answer()),
        }
    }

    async fn close(&self, task_id: TaskId, commit: &str, key: &str) -> Result<(), CommandError> {
        let step = DirectMoveStep::Close {
            task_id,
            commit: commit.to_owned(),
            key: key.to_owned(),
        };
        match self.ask(step).await? {
            DirectMoveAnswer::Closed { .. } => Ok(()),
            _ => Err(self.odd_answer()),
        }
    }
}

impl Sent<'_> {
    async fn carry(&self, size: u64) -> Result<(), CommandError> {
        if size > PARCEL_MAX_BYTES {
            return Err(self.source.odd_answer());
        }
        let mut from = 0;
        while from < size {
            let step = DirectMoveStep::ReadPart {
                task_id: self.task_id,
                from,
            };
            let DirectMoveAnswer::Part { data } = self.source.ask(step).await? else {
                return Err(self.source.odd_answer());
            };
            let length = BASE64.decode(&data).map_or(0, |part| part.len());
            if length == 0 || length > PART_BYTES {
                return Err(self.source.odd_answer());
            }
            let step = DirectMoveStep::WritePart {
                id: self.task_id,
                from,
                data,
            };
            let DirectMoveAnswer::Noted = self.target.ask(step).await? else {
                return Err(self.target.odd_answer());
            };
            from += u64::try_from(length).unwrap_or(u64::MAX);
        }
        Ok(())
    }

    async fn open(&self, project_id: ProjectId) -> Result<String, CommandError> {
        let step = DirectMoveStep::Open {
            id: self.task_id,
            commit: self.commit.to_owned(),
            project_id,
        };
        self.target
            .arrived(self.waits_for_copy, self.task_id, self.commit, step)
            .await?
            .ok_or_else(|| self.target.odd_answer())
    }

    async fn hand_over(&self, size: u64, project_id: ProjectId) -> Result<String, Failed> {
        self.carry(size).await.map_err(Failed::BeforeOpening)?;
        self.open(project_id).await.map_err(Failed::WhileOpening)
    }

    async fn after(&self, failed: Failed) -> Result<String, CommandError> {
        let name = self.target.shown_name();
        let error = match failed {
            Failed::BeforeOpening(error) => {
                self.target
                    .forget_what_arrived(self.task_id, self.commit)
                    .await;
                error
            }
            Failed::WhileOpening(error) => {
                let settled = self
                    .target
                    .settle(self.waits_for_copy, self.task_id, self.commit)
                    .await;
                match settled {
                    Ok(Some(key)) => return Ok(key),
                    Ok(None) => error,
                    Err(_) => {
                        return Err(refused(format!(
                            "{} crewdeck could not find out whether {name} opened the task, so it stays locked. Press Move to a computer again to ask {name} once more.",
                            sentence(&error.message)
                        )));
                    }
                }
            }
        };
        let reason = format!("{name} did not take the task");
        let advice = match self.source.keep(self.task_id, reason).await {
            Ok(()) => STAYS_STOPPED,
            Err(_) => {
                "The task did not move, and it stays locked until you press Move to a computer again."
            }
        };
        Err(refused(format!("{} {advice}", sentence(&error.message))))
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

impl Computers {
    #[must_use]
    pub fn subscribe_waits_for_copy(&self) -> watch::Receiver<Option<TaskId>> {
        self.waits_for_copy.subscribe()
    }

    pub async fn look_at_move(
        &self,
        core: &Core,
        route: MoveRoute,
    ) -> Result<ComputerMoveView, CommandError> {
        let source = self.end(core, route.from).await?;
        let _moving = self.moving.lock().await;
        match self.work_of(core, &source, route.task_id).await? {
            Work::Opened { computer, key, .. } => Ok(ComputerMoveView::Opened { computer, key }),
            Work::Ready { preview, fork } => {
                let target = self.end(core, route.to).await?;
                refuse_target(&source, &target)?;
                let places = target.places(&preview.base, &fork).await?;
                Ok(ComputerMoveView::Ready { preview, places })
            }
        }
    }

    pub async fn move_to_computer(
        &self,
        core: &Core,
        input: MoveToComputer,
    ) -> Result<ComputerMoveResult, CommandError> {
        let MoveToComputer {
            route,
            version,
            project_id,
        } = input;
        let task_id = route.task_id;
        let source = self.end(core, route.from).await?;
        let _moving = self.moving.lock().await;
        let (preview, fork) = match self.work_of(core, &source, task_id).await? {
            Work::Opened {
                start,
                computer,
                key,
            } => {
                source.close(task_id, &start.commit, &key).await?;
                source.look_again();
                return Ok(ComputerMoveResult::Moved { computer, key });
            }
            Work::Ready { preview, fork } => (preview, fork),
        };
        let target = self.end(core, route.to).await?;
        refuse_target(&source, &target)?;
        let (Some(version), Some(project_id)) = (version, project_id) else {
            let places = target.places(&preview.base, &fork).await?;
            return Ok(ComputerMoveResult::Changed { preview, places });
        };
        let to = MoveTarget {
            window: self.device_id,
            computer_id: target.computer_id(),
            name: target.name(),
        };
        let step = DirectMoveStep::Pack {
            task_id,
            version,
            to,
        };
        let (commit, size) = match source.ask(step).await? {
            DirectMoveAnswer::Packed { commit, size } => (commit, size),
            DirectMoveAnswer::Changed { preview, fork } => {
                let places = target.places(&preview.base, &fork).await;
                let places = places.map_err(|error| {
                    refused(format!(
                        "The work changed after you looked at it, so nothing was sent. {} {STAYS_STOPPED}",
                        sentence(&error.message)
                    ))
                })?;
                return Ok(ComputerMoveResult::Changed { preview, places });
            }
            _ => return Err(source.odd_answer()),
        };
        let sent = Sent {
            waits_for_copy: &self.waits_for_copy,
            source: &source,
            target: &target,
            task_id,
            commit: &commit,
        };
        let key = match sent.hand_over(size, project_id).await {
            Ok(key) => key,
            Err(failed) => sent.after(failed).await?,
        };
        target.look_again();
        let computer = target.shown_name();
        source.close(task_id, &commit, &key).await.map_err(|error| {
            refused(format!(
                "{computer} opened the task as {key}, but it could not be closed on {}: {} Press Move to a computer again to finish that.",
                source.shown_name(),
                sentence(&error.message)
            ))
        })?;
        source.look_again();
        Ok(ComputerMoveResult::Moved { computer, key })
    }

    pub async fn keep_moving_task(
        &self,
        core: &Core,
        route: MoveRoute,
    ) -> Result<(), CommandError> {
        let source = self.end(core, route.from).await?;
        let _moving = self.moving.lock().await;
        source.keep(route.task_id, KEPT_BY_THE_USER).await?;
        source.look_again();
        Ok(())
    }

    async fn work_of(
        &self,
        core: &Core,
        source: &End<'_>,
        task_id: TaskId,
    ) -> Result<Work, CommandError> {
        for _ in 0..2 {
            match source.ask(DirectMoveStep::Look { task_id }).await? {
                DirectMoveAnswer::Ready { preview, fork } => {
                    return Ok(Work::Ready { preview, fork });
                }
                DirectMoveAnswer::OnItsWay { start } => {
                    let target = self.target_of(core, &start).await?;
                    let settled = target
                        .settle(&self.waits_for_copy, task_id, &start.commit)
                        .await;
                    let opened = settled.map_err(|error| {
                        refused(format!(
                            "{} This task was being moved to {}, and crewdeck does not know whether it arrived.",
                            sentence(&error.message),
                            target.shown_name()
                        ))
                    })?;
                    if let Some(key) = opened {
                        let computer = target.shown_name();
                        return Ok(Work::Opened {
                            start,
                            computer,
                            key,
                        });
                    }
                    let reason =
                        format!("the earlier attempt never reached {}", target.shown_name());
                    source.keep(task_id, reason).await?;
                }
                _ => return Err(source.odd_answer()),
            }
        }
        Err(refused(
            "the task started to move again meanwhile; look at it again",
        ))
    }

    async fn target_of<'a>(
        &self,
        core: &'a Core,
        start: &MoveStart,
    ) -> Result<End<'a>, CommandError> {
        let Some(to) = &start.to else {
            return Err(refused(
                "This task is on its way through GitHub. Finish that move first.",
            ));
        };
        let name = plain(&to.name);
        if to.window != self.device_id {
            return Err(refused(format!(
                "This task was being moved to {name} from the crewdeck window of another computer. Finish the move there."
            )));
        }
        if to.computer_id.is_some_and(|id| self.place(id).is_err()) {
            return Err(refused(format!(
                "This task was being moved to {name}, which is no longer in Settings > Computers, so crewdeck cannot ask whether it arrived."
            )));
        }
        self.end(core, to.computer_id).await
    }

    async fn end<'a>(
        &self,
        core: &'a Core,
        id: Option<ComputerId>,
    ) -> Result<End<'a>, CommandError> {
        Ok(match id {
            Some(id) => End::There(self.reachable_place(id).await?, self.device_id),
            None => End::Here(core),
        })
    }
}

fn refuse_target(source: &End<'_>, target: &End<'_>) -> Result<(), CommandError> {
    if source.computer_id() == target.computer_id() {
        return Err(refused(format!(
            "the task is already on {}",
            source.shown_name()
        )));
    }
    if matches!(target, End::There(place, _) if place.taken.is_some()) {
        return Err(refused(format!(
            "{} is work that this computer took over, so no other task can move there. Move the task to this computer instead",
            target.shown_name()
        )));
    }
    Ok(())
}
