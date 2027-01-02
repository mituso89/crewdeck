use std::path::Path;

use crewdeck_git::{Git, MovingWork};
use crewdeck_store::NewMovedTask;
use crewdeck_types::{
    MovePlace, MovePreview, MoveStart, MoveTarget, MovedHere, Project, ProjectId, Task,
    TaskEventKind, TaskId, unsettled_move,
};
use tokio::task::JoinSet;

use super::{Destination, MoveStep, Way, arrived_files, first_names, read_arrived};
use crate::card::escape_html;
use crate::host::HostWords;
use crate::text::without_private_text;
use crate::{Error, Forge, Result, lock_departure};

pub(super) const ORIGIN: HostWords = HostWords {
    host: "the project's origin",
    ..HostWords::GITHUB
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectLook {
    Ready {
        preview: Box<MovePreview>,
        fork: String,
    },
    OnItsWay(MoveStart),
}

pub(super) async fn refuse_lfs_files(key: &str, git: &Git, work: &MovingWork) -> Result<()> {
    let found = git.lfs_files_not_on_origin(&work.start).await?;
    if found.is_empty() {
        return Ok(());
    }
    Err(Error::MoveRefused(format!(
        "{key} cannot move straight to a computer: only Git commits travel this way, and these Git LFS files are in commits or unfinished edits that are not on origin, so their content could stay behind: {}. Nothing was sent. If the project is on github.com, move the task through GitHub, which uploads them; or commit the edits, push the branch of the task to origin, and move the task again",
        first_names(found)
    )))
}

impl Way {
    pub(super) async fn to_computer(git: &Git, to: Option<MoveTarget>) -> Result<Self> {
        let origin = git.origin_shown().await.map_err(|error| match error {
            crewdeck_git::Error::NoOriginRemote => Error::MoveRefused(
                "this project has no origin remote, so the other computer cannot have the commits that the work starts from"
                    .to_owned(),
            ),
            error => Error::Worktree(error),
        })?;
        Ok(Self::Computer {
            origin: without_private_text(&origin),
            to,
        })
    }
}

impl Forge {
    pub async fn look_at_direct_move(&self, task_id: TaskId) -> Result<DirectLook> {
        let state = self.state(task_id).await?;
        if let Some(start) = unsettled_move(&state.events) {
            return Ok(DirectLook::OnItsWay(start.clone()));
        }
        let git = self.git(&state.project);
        let way = Way::to_computer(&git, None).await?;
        let built = self.build_move(&state, &git, way).await?;
        Ok(DirectLook::Ready {
            preview: Box::new(built.preview),
            fork: built.fork,
        })
    }

    pub async fn lock_for_direct_move(&self, task_id: TaskId, to: MoveTarget) -> Result<MoveStep> {
        let _departing = lock_departure(task_id).await;
        let state = self.state(task_id).await?;
        if unsettled_move(&state.events).is_some() {
            return Err(Error::MoveRefused(
                "this task is already on its way to another computer".to_owned(),
            ));
        }
        let git = self.git(&state.project);
        let way = Way::to_computer(&git, Some(to)).await?;
        self.store.before_leaving().await?;
        let built = self.build_move(&state, &git, way).await?;
        self.store.writer().start_move(task_id, built.start).await?;
        Ok(MoveStep::Locked {
            found: built.preview.version,
        })
    }

    pub async fn recheck_direct_move(
        &self,
        task_id: TaskId,
        found: &str,
        version: &str,
    ) -> Result<Option<(Box<MovePreview>, String)>> {
        let changed = self.changed_since(task_id, found, Some(version)).await?;
        Ok(changed.map(|built| (Box::new(built.preview), built.fork)))
    }

    pub async fn pack_direct_move(&self, task_id: TaskId, file: &Path) -> Result<String> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let start = unsettled_move(&state.events).ok_or(Error::MoveChanged)?;
        self.store.before_leaving().await?;
        let fork = read_arrived(&git, start.commit.clone()).await?.details.fork;
        git.pack_move(task_id, &start.commit, &fork, file).await?;
        Ok(start.commit.clone())
    }

    pub async fn close_direct_move(
        &self,
        task_id: TaskId,
        commit: &str,
        key: &str,
    ) -> Result<Task> {
        let state = self.state(task_id).await?;
        let Some(start) = unsettled_move(&state.events) else {
            let has_left = state
                .events
                .iter()
                .any(|event| matches!(event.kind, TaskEventKind::MovedAway { .. }));
            return if has_left {
                Ok(state.task)
            } else {
                Err(Error::MoveChanged)
            };
        };
        let to = start
            .to
            .as_ref()
            .filter(|_| start.commit == commit)
            .ok_or(Error::MoveChanged)?;
        let git = self.git(&state.project);
        let Way::Computer { origin: repo, .. } = Way::to_computer(&git, None).await? else {
            return Err(Error::MoveChanged);
        };
        let destination = Destination {
            repo,
            computer: Some(to.name.clone()),
            receipt: format!(
                "This task goes on at {}, where it is {}.",
                escape_html(&to.name),
                escape_html(key)
            ),
        };
        self.close_moved(&state, &git, destination).await
    }

    pub async fn keep_direct_move(&self, task_id: TaskId, reason: &str) -> Result<()> {
        let state = self.state(task_id).await?;
        if unsettled_move(&state.events).is_some_and(|start| start.to.is_some()) {
            self.unlock_move(task_id, reason).await?;
        }
        Ok(())
    }

    async fn refuse_when_not_heard(&self) -> Result<()> {
        self.store.may_leave().await.map_err(|stays| {
            Error::MoveRefused(format!(
                "no task can be opened on that computer now: {stays}"
            ))
        })
    }

    pub async fn places_for_move(&self, base: &str, fork: &str) -> Result<Vec<MovePlace>> {
        self.refuse_when_not_heard().await?;
        let projects = self.read_store(|reader| reader.projects()).await?;
        let mut holders = self.holders_of(&projects, fork).await;
        if holders.is_empty() {
            let mut asked = JoinSet::new();
            for project in &projects {
                let git = self.git(project);
                asked.spawn(async move { git.refresh_from_origin().await });
            }
            asked.join_all().await;
            holders = self.holders_of(&projects, fork).await;
        }
        let mut places = Vec::new();
        for project in holders {
            let fits = self.git(project).base_fits_moved_work(base, fork).await;
            places.push(MovePlace {
                project_id: project.id,
                name: project.name.clone(),
                path: project.repo_path.clone(),
                problem: fits.err().map(|error| error.to_string()),
            });
        }
        Ok(places)
    }

    async fn holders_of<'a>(&self, projects: &'a [Project], commit: &str) -> Vec<&'a Project> {
        let mut holders = Vec::new();
        for project in projects {
            if self
                .git(project)
                .knows_commit(commit)
                .await
                .is_ok_and(|known| known)
            {
                holders.push(project);
            }
        }
        holders
    }

    pub async fn open_direct_move(
        &self,
        project_id: ProjectId,
        id: TaskId,
        commit: &str,
        file: &Path,
    ) -> Result<(Task, String)> {
        if let Some(opened) = self.opened_direct_move(id, commit).await? {
            return Ok(opened);
        }
        self.refuse_when_not_heard().await?;
        let project = self.project(project_id).await?;
        let git = self.git(&project);
        git.unpack_move(id, commit, file).await?;
        let opened = self.take_in(&project, &git, id, commit).await;
        git.forget_carried(id).await?;
        let task = opened?;
        let key = project.task_key(task.number);
        Ok((task, key))
    }

    async fn take_in(
        &self,
        project: &Project,
        git: &Git,
        id: TaskId,
        commit: &str,
    ) -> Result<Task> {
        let arrived = read_arrived(git, commit.to_owned()).await?;
        let moved = MovedHere {
            carried_as: Some(commit.to_owned()),
            ..arrived.version(id)
        };
        let files = arrived_files(git, &arrived).await?;
        let details = arrived.details;
        git.keep_arrived(
            id,
            &details.base,
            &details.fork,
            &details.head,
            &arrived.start,
        )
        .await?;
        let (task, _) = self
            .store
            .writer()
            .open_moved_task(NewMovedTask {
                project_id: project.id,
                title: details.title,
                brief: details.brief,
                moved,
                files,
            })
            .await?;
        Ok(task)
    }

    pub async fn opened_direct_move(
        &self,
        id: TaskId,
        commit: &str,
    ) -> Result<Option<(Task, String)>> {
        let commit = commit.to_owned();
        let Some(task) = self
            .read_store(move |reader| reader.task_carried_as(id, &commit))
            .await?
        else {
            return Ok(None);
        };
        let project_id = task.project_id;
        let project = self
            .read_store(move |reader| reader.project(project_id))
            .await?;
        let key = project.map_or_else(
            || format!("task {}", task.number),
            |project| project.task_key(task.number),
        );
        Ok(Some((task, key)))
    }
}
