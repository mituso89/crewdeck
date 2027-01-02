use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Result as IoResult, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_acp::AgentRuntime;
use crewdeck_crew::CrewSupervisor;
use crewdeck_forge::{DirectLook, MoveStep};
use crewdeck_types::{
    CommandError, DirectMoveAnswer, DirectMoveStep, MoveTarget, ProjectId, TaskId, attachment_size,
};

use super::{TaskMover, shown, started};

pub(crate) const PART_BYTES: usize = 1024 * 1024;
pub(crate) const PARCEL_MAX_BYTES: u64 = 500_000_000;
const PARCELS_FOLDER: &str = "moving";
const NOT_HERE: &str = "the work that is being moved is no longer ready here; move the task again";

#[derive(Debug, Clone)]
pub(super) struct Parcels {
    folder: Arc<Path>,
}

#[derive(Debug, Clone, Copy)]
enum Going {
    Out,
    In,
}

fn refused(message: impl Into<String>) -> CommandError {
    CommandError {
        message: message.into(),
    }
}

impl Parcels {
    pub(super) fn new(dir: &Path) -> Self {
        Self {
            folder: dir.join(PARCELS_FOLDER).into(),
        }
    }

    fn path(&self, task_id: TaskId, going: Going) -> PathBuf {
        self.folder.join(match going {
            Going::Out => format!("{task_id}.out"),
            Going::In => format!("{task_id}.in"),
        })
    }

    fn prepare(&self) -> IoResult<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.folder)
    }

    fn forget(&self, task_id: TaskId, going: Going) {
        match fs::remove_file(self.path(task_id, going)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                eprintln!("crewdeck: the file of a moved task could not be removed: {error}");
            }
            _ => {}
        }
        let _ = fs::remove_dir(&self.folder);
    }

    pub(super) fn clear(&self) -> IoResult<()> {
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn read_part(&self, task_id: TaskId, from: u64) -> IoResult<Vec<u8>> {
        let mut file = File::open(self.path(task_id, Going::Out))?;
        file.seek(SeekFrom::Start(from))?;
        let mut part = Vec::new();
        file.take(u64::try_from(PART_BYTES).unwrap_or(u64::MAX))
            .read_to_end(&mut part)?;
        Ok(part)
    }

    fn write_part(&self, id: TaskId, from: u64, part: &[u8]) -> IoResult<bool> {
        self.prepare()?;
        let path = self.path(id, Going::In);
        let mut file = if from == 0 {
            File::create(path)?
        } else {
            OpenOptions::new().append(true).open(path)?
        };
        if file.metadata()?.len() != from {
            return Ok(false);
        }
        file.write_all(part)?;
        Ok(true)
    }
}

async fn off_the_runtime<T: Send + 'static>(
    work: impl FnOnce() -> IoResult<T> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| refused(error.to_string()))?
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => refused(NOT_HERE),
            _ => refused(format!("the file of the moved task failed: {error}")),
        })
}

impl TaskMover {
    pub(crate) fn clear_parcels(&self) {
        if let Err(error) = self.parcels.clear() {
            eprintln!("crewdeck: files of earlier moves could not be removed: {error}");
        }
    }

    pub(crate) async fn direct<R>(
        &self,
        crew: Option<CrewSupervisor<R>>,
        step: DirectMoveStep,
    ) -> Result<DirectMoveAnswer, CommandError>
    where
        R: AgentRuntime + 'static,
        R::Session: Clone + 'static,
    {
        let changes_nothing_in_git = matches!(
            step,
            DirectMoveStep::ReadPart { .. }
                | DirectMoveStep::WritePart { .. }
                | DirectMoveStep::Places { .. }
        );
        let _moving = if changes_nothing_in_git {
            None
        } else {
            Some(self.one_at_a_time.lock().await)
        };
        match step {
            DirectMoveStep::ReadPart { task_id, from } => {
                let parcels = self.parcels.clone();
                let part = off_the_runtime(move || parcels.read_part(task_id, from)).await?;
                Ok(DirectMoveAnswer::Part {
                    data: BASE64.encode(part),
                })
            }
            DirectMoveStep::WritePart { id, from, data } => self.take_part(id, from, &data).await,
            DirectMoveStep::Places { base, fork } => {
                let places = self.forge.places_for_move(&base, &fork).await;
                Ok(DirectMoveAnswer::Places {
                    places: places.map_err(|error| shown(&error))?,
                })
            }
            DirectMoveStep::Look { task_id } => {
                let look = self.forge.look_at_direct_move(task_id).await;
                Ok(match look.map_err(|error| shown(&error))? {
                    DirectLook::Ready { preview, fork } => {
                        DirectMoveAnswer::Ready { preview, fork }
                    }
                    DirectLook::OnItsWay(start) => DirectMoveAnswer::OnItsWay { start },
                })
            }
            DirectMoveStep::Pack {
                task_id,
                version,
                to,
            } => self.pack(&started(crew)?, task_id, &version, to).await,
            DirectMoveStep::Close {
                task_id,
                commit,
                key,
            } => {
                let closed = self.forge.close_direct_move(task_id, &commit, &key).await;
                let task = closed.map_err(|error| shown(&error))?;
                self.parcels.forget(task_id, Going::Out);
                Ok(DirectMoveAnswer::Closed {
                    task: Box::new(task),
                })
            }
            DirectMoveStep::Keep { task_id, reason } => {
                let kept = self.forge.keep_direct_move(task_id, &reason).await;
                kept.map_err(|error| shown(&error))?;
                self.parcels.forget(task_id, Going::Out);
                Ok(DirectMoveAnswer::Noted)
            }
            DirectMoveStep::Open {
                id,
                commit,
                project_id,
            } => self.open_parcel(id, &commit, project_id).await,
            DirectMoveStep::Settle { id, commit } | DirectMoveStep::WaitForCopy { id, commit } => {
                let opened = self.forge.opened_direct_move(id, &commit).await;
                self.parcels.forget(id, Going::In);
                Ok(match opened.map_err(|error| shown(&error))? {
                    Some((task, key)) => DirectMoveAnswer::Opened {
                        task: Box::new(task),
                        key,
                    },
                    None => DirectMoveAnswer::NotOpened,
                })
            }
        }
    }

    async fn pack<R>(
        &self,
        crew: &CrewSupervisor<R>,
        task_id: TaskId,
        version: &str,
        to: MoveTarget,
    ) -> Result<DirectMoveAnswer, CommandError>
    where
        R: AgentRuntime + 'static,
        R::Session: Clone + 'static,
    {
        let locked = self.forge.lock_for_direct_move(task_id, to).await;
        let step = locked.map_err(|error| shown(&error))?;
        self.stop_crew_of(crew, task_id, &step).await?;
        let MoveStep::Locked { found } = step else {
            return Err(refused(NOT_HERE));
        };
        let changed = self
            .forge
            .recheck_direct_move(task_id, &found, version)
            .await;
        match changed {
            Ok(None) => {}
            Ok(Some((preview, fork))) => return Ok(DirectMoveAnswer::Changed { preview, fork }),
            Err(error) => return Err(self.with_advice(task_id, &error).await?),
        }
        let packed = self.pack_file(task_id).await;
        if packed.is_err() {
            self.parcels.forget(task_id, Going::Out);
            self.forge
                .unlock_move(task_id, "its work could not be packed")
                .await
                .map_err(|error| shown(&error))?;
        }
        let (commit, size) = packed
            .map_err(|error| refused(format!("{}. {}", error.message, super::STOPPED_AND_OPEN)))?;
        Ok(DirectMoveAnswer::Packed { commit, size })
    }

    async fn pack_file(&self, task_id: TaskId) -> Result<(String, u64), CommandError> {
        let parcels = self.parcels.clone();
        off_the_runtime(move || parcels.prepare()).await?;
        let file = self.parcels.path(task_id, Going::Out);
        let packed = self.forge.pack_direct_move(task_id, &file).await;
        let commit = packed.map_err(|error| shown(&error))?;
        let size = off_the_runtime(move || Ok(fs::metadata(file)?.len())).await?;
        if size > PARCEL_MAX_BYTES {
            return Err(refused(too_large()));
        }
        Ok((commit, size))
    }

    async fn take_part(
        &self,
        id: TaskId,
        from: u64,
        data: &str,
    ) -> Result<DirectMoveAnswer, CommandError> {
        let part = BASE64.decode(data).map_err(|error| {
            refused(format!("a part of the moved task arrived damaged: {error}"))
        })?;
        let end = u64::try_from(part.len())
            .ok()
            .and_then(|length| from.checked_add(length));
        if part.len() > PART_BYTES || end.is_none_or(|end| end > PARCEL_MAX_BYTES) {
            return Err(refused(too_large()));
        }
        let parcels = self.parcels.clone();
        if off_the_runtime(move || parcels.write_part(id, from, &part)).await? {
            Ok(DirectMoveAnswer::Noted)
        } else {
            Err(refused(NOT_HERE))
        }
    }

    async fn open_parcel(
        &self,
        id: TaskId,
        commit: &str,
        project_id: ProjectId,
    ) -> Result<DirectMoveAnswer, CommandError> {
        let file = self.parcels.path(id, Going::In);
        let opened = self
            .forge
            .open_direct_move(project_id, id, commit, &file)
            .await;
        self.parcels.forget(id, Going::In);
        let (task, key) = opened.map_err(|error| shown(&error))?;
        Ok(DirectMoveAnswer::Opened {
            task: Box::new(task),
            key,
        })
    }
}

fn too_large() -> String {
    format!(
        "the work is too large to send: its new commits and files may have at most {} together",
        attachment_size(usize::try_from(PARCEL_MAX_BYTES).unwrap_or(usize::MAX))
    )
}
