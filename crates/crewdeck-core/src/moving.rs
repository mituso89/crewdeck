mod direct;

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::CrewSupervisor;
use crewdeck_forge::{Forge, MoveStep};
use crewdeck_store::Store;
use crewdeck_types::{
    CommandError, MoveResult, MoveTask, MoveView, MovedTasks, OpenMovedTask, SessionRole,
    SessionState, TaskId, TaskStartedAgain, unsettled_move,
};
use tokio::sync::Mutex;

use crate::{command_error, read, worktrees_dir};
use direct::Parcels;

pub(crate) use direct::{PARCEL_MAX_BYTES, PART_BYTES};

const STOPPED_AND_OPEN: &str =
    "Its crewmate is now stopped. Move the task again, or ask the assistant to go on with it here.";
const STOPPED_AND_LOCKED: &str =
    "Its crewmate is now stopped. Move the task again to finish the move.";

#[derive(Clone)]
pub struct TaskMover {
    store: Arc<Store>,
    forge: Forge,
    parcels: Parcels,
    one_at_a_time: Arc<Mutex<()>>,
}

impl TaskMover {
    #[must_use]
    pub fn new(store: Arc<Store>, dir: &Path) -> Self {
        Self {
            forge: Forge::new(Arc::clone(&store), worktrees_dir(dir)),
            store,
            parcels: Parcels::new(dir),
            one_at_a_time: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_gh_search_path(mut self, path: OsString) -> Self {
        self.forge = self.forge.with_gh_search_path(path);
        self
    }

    pub async fn preview(&self, task_id: TaskId) -> Result<MoveView, CommandError> {
        let _moving = self.one_at_a_time.lock().await;
        self.forge
            .move_view(task_id)
            .await
            .map_err(|error| shown(&error))
    }

    pub async fn move_task<R>(
        &self,
        crew: Option<CrewSupervisor<R>>,
        input: &MoveTask,
    ) -> Result<MoveResult, CommandError>
    where
        R: AgentRuntime + 'static,
        R::Session: Clone + 'static,
    {
        let task_id = input.task_id;
        let crew = started(crew)?;
        let _moving = self.one_at_a_time.lock().await;
        let step = self
            .forge
            .lock_for_move(task_id, input.version.is_some())
            .await
            .map_err(|error| shown(&error))?;
        self.stop_crew_of(&crew, task_id, &step).await?;
        let version = input.version.as_deref();
        match self.forge.send_move(task_id, step, version).await {
            Ok(result) => Ok(result),
            Err(error) => Err(self.with_advice(task_id, &error).await?),
        }
    }

    async fn with_advice(
        &self,
        task_id: TaskId,
        error: &crewdeck_forge::Error,
    ) -> Result<CommandError, CommandError> {
        let events = read(&self.store, move |reader| reader.events(task_id)).await?;
        let advice = if unsettled_move(&events).is_some() {
            STOPPED_AND_LOCKED
        } else {
            STOPPED_AND_OPEN
        };
        Ok(CommandError {
            message: format!("{}. {advice}", shown(error).message),
        })
    }

    async fn stop_crew_of<R>(
        &self,
        crew: &CrewSupervisor<R>,
        task_id: TaskId,
        step: &MoveStep,
    ) -> Result<(), CommandError>
    where
        R: AgentRuntime + 'static,
        R::Session: Clone + 'static,
    {
        let stopped = self.stop_crew(crew, task_id).await;
        if stopped.is_err() && matches!(step, MoveStep::Locked { .. }) {
            self.forge
                .unlock_move(task_id, "its crewmate could not be stopped")
                .await
                .map_err(|error| shown(&error))?;
        }
        stopped
    }

    async fn stop_crew<R>(
        &self,
        crew: &CrewSupervisor<R>,
        task_id: TaskId,
    ) -> Result<(), CommandError>
    where
        R: AgentRuntime + 'static,
        R::Session: Clone + 'static,
    {
        let sessions = read(&self.store, move |reader| reader.sessions(task_id)).await?;
        let mut problem = None;
        for session in sessions {
            if session.state != SessionState::Closed
                && let Err(error) = crew.close(session.id).await
            {
                problem = Some(crewdeck_crew::error_chain(&error));
            }
        }
        let sessions = read(&self.store, move |reader| reader.sessions(task_id)).await?;
        if sessions.iter().any(|session| match session.role {
            SessionRole::Builder => session.state != SessionState::Closed,
            SessionRole::Reviewer => session.state == SessionState::Active,
        }) {
            let problem = problem.unwrap_or_else(|| "it is still working".to_owned());
            return Err(CommandError {
                message: format!(
                    "The crewmate could not be stopped, so nothing was sent: {problem}. Try again in a moment."
                ),
            });
        }
        Ok(())
    }

    pub async fn moved_tasks(&self) -> Result<MovedTasks, CommandError> {
        self.forge
            .moved_tasks()
            .await
            .map_err(|error| shown(&error))
    }

    pub async fn open(&self, input: OpenMovedTask) -> Result<TaskStartedAgain, CommandError> {
        let _moving = self.one_at_a_time.lock().await;
        let (task, created) = self
            .forge
            .open_moved(input.project_id, input.id)
            .await
            .map_err(|error| shown(&error))?;
        Ok(TaskStartedAgain { task, created })
    }
}

fn started<R>(crew: Option<CrewSupervisor<R>>) -> Result<CrewSupervisor<R>, CommandError>
where
    R: AgentRuntime + 'static,
    R::Session: Clone + 'static,
{
    crew.ok_or_else(|| CommandError {
        message:
            "crewdeck is still starting its crew, so the task cannot move yet; try again in a moment"
                .to_owned(),
    })
}

fn shown(error: &crewdeck_forge::Error) -> CommandError {
    match error {
        crewdeck_forge::Error::Store(error) => command_error(error),
        error => CommandError {
            message: crewdeck_crew::error_chain(error),
        },
    }
}
