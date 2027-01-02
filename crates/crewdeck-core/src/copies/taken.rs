use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewdeck_acp::AgentProfile;
use crewdeck_git::{Git, RestoredWork};
use crewdeck_hooks::HookDriver;
use crewdeck_inbox::TimerDriver;
use crewdeck_store::{SCHEMA_VERSION, Store, UnfinishedWork, schema_version_of};
use crewdeck_types::{
    AgentKind, CommandError, ComputerCopy, DeviceId, InboxRecipient, Keys, Missed,
    NotificationProblem, ProjectId, TakenOverProject,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::folder::{CopyFolder, CopyList, KeptCommits, KeptWork, TakenFolder, Told};
use crate::requests::{CoreParts, Host};
use crate::{
    AgentProfiles, AssistantSeat, Core, RemoteAccess, SecretStore, command_error, read,
    settle_assistant_agent, start_assistant_unless_quit, start_timers, worktrees_dir,
};

fn failed(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

pub(crate) async fn prepare_take_over(
    copy: &CopyFolder,
    taken: &TakenFolder,
    address: String,
) -> Result<i64, CommandError> {
    let list = copy
        .list()
        .ok_or_else(|| failed("there is no whole copy of this computer yet"))?;
    let number = list.take_over_number + 1;
    let being_made = taken.being_made();
    let no_folder_yet = taken.no_folder_yet().to_string_lossy().into_owned();
    let (from, to) = (copy.clone(), being_made.clone());
    let store = tokio::task::spawn_blocking(move || copy_folder(&from, &list, &to, address))
        .await
        .map_err(failed)??;
    let begun = store
        .writer()
        .begin_as_taken_over(number, no_folder_yet)
        .await;
    store.close().await;
    drop(store);
    begun.map_err(|error| command_error(&error))?;
    taken.remove().map_err(failed)?;
    std::fs::rename(being_made.path(), taken.path()).map_err(failed)?;
    Ok(number)
}

fn copy_folder(
    from: &CopyFolder,
    list: &CopyList,
    being_made: &TakenFolder,
    address: String,
) -> Result<Store, CommandError> {
    let made_by =
        schema_version_of(&from.database(&list.copy)).map_err(|error| command_error(&error))?;
    if made_by > SCHEMA_VERSION {
        return Err(failed(
            "this copy was made by a newer crewdeck. Update crewdeck on this computer, then take over",
        ));
    }
    being_made.remove().map_err(failed)?;
    let to = being_made.copy();
    std::fs::create_dir_all(to.commits()).map_err(failed)?;
    let database = to.database(&list.copy);
    std::fs::copy(from.database(&list.copy), &database).map_err(failed)?;
    for (bundle, target) in from.bundles(list).iter().zip(to.bundles(list)) {
        if bundle.exists() {
            std::fs::copy(bundle, target).map_err(failed)?;
        }
    }
    to.save_list(list).map_err(failed)?;
    let told = Told {
        address,
        done: false,
        there: None,
    };
    being_made.save_told(&told).map_err(failed)?;
    Store::open(database).map_err(|error| command_error(&error))
}

const BASE_TASK_NOT_HERE: &str = "it starts from the work of another task, and the commits of that task could not be brought here";
const BASE_TASK_FINISHED: &str = "it was based on another task that is already finished, so its commits cannot be brought back here; to start it again, create a new task with the same brief from the main branch and cancel this one";

struct TakenHost(mpsc::UnboundedSender<bool>);

impl Host for TakenHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, retry_if_down: bool) {
        let _ = self.0.send(retry_if_down);
    }
}

struct Working {
    timers: TimerDriver,
    hooks: HookDriver,
    seat: JoinHandle<()>,
}

struct Tried {
    folder: PathBuf,
    problems: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct TakenParts {
    pub data_dir: PathBuf,
    pub device_id: DeviceId,
    check_root: PathBuf,
    secrets: Arc<dyn SecretStore>,
    service_secrets: Arc<dyn SecretStore>,
    profiles: AgentProfiles,
    check_profiles: HashMap<AgentKind, AgentProfile>,
    inside_wsl: bool,
    remote_access: RemoteAccess,
}

impl TakenParts {
    pub fn of(core: &Core) -> Self {
        Self {
            data_dir: core.data_dir.clone(),
            device_id: core.device_id,
            check_root: core.check_root.clone(),
            secrets: Arc::clone(&core.secrets),
            service_secrets: core.service_keys.secrets(),
            profiles: core.profiles.clone(),
            check_profiles: core.check_profiles.clone(),
            inside_wsl: core.inside_wsl,
            remote_access: core.remote_access.clone(),
        }
    }
}

pub(crate) struct Taken {
    pub core: Arc<Core>,
    pub closing: watch::Sender<bool>,
    folder: TakenFolder,
    list: CopyList,
    held_messages: Vec<Missed>,
    copied_at_ms: Option<i64>,
    told: Mutex<Told>,
    not_told_because: Mutex<Option<String>>,
    tried: Mutex<HashMap<ProjectId, Tried>>,
    shown: Mutex<(Vec<TakenOverProject>, bool)>,
    follow: Mutex<Option<mpsc::UnboundedReceiver<bool>>>,
    working: tokio::sync::Mutex<Option<Working>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Taken {
    pub async fn open(
        parts: TakenParts,
        folder: TakenFolder,
        copied_at_ms: Option<i64>,
    ) -> Result<Arc<Self>, CommandError> {
        let missing = || failed("the folder of the taken over work is missing or damaged");
        let list = folder.copy().list().ok_or_else(missing)?;
        let told = folder.told().ok_or_else(missing)?;
        let store = Store::open(folder.copy().database(&list.copy))
            .map_err(|error| command_error(&error))?;
        let store = Arc::new(store);
        let held_messages = read(&store, |reader| reader.held_messages()).await?;
        let (ask_to_follow, follow) = mpsc::unbounded_channel();
        let core = Core::new(CoreParts {
            store,
            data_dir: folder.path().to_path_buf(),
            device_id: parts.device_id,
            check_root: parts.check_root,
            secrets: parts.secrets,
            service_secrets: parts.service_secrets,
            profiles: parts.profiles,
            check_profiles: parts.check_profiles,
            inside_wsl: parts.inside_wsl,
            remote_access: parts.remote_access.clone(),
            host: Arc::new(TakenHost(ask_to_follow)),
        });
        let taken = Arc::new(Self {
            core: Arc::new(core),
            closing: watch::Sender::new(false),
            folder,
            list,
            held_messages,
            copied_at_ms,
            told: Mutex::new(told),
            not_told_because: Mutex::default(),
            tried: Mutex::default(),
            shown: Mutex::default(),
            follow: Mutex::new(Some(follow)),
            working: tokio::sync::Mutex::default(),
        });
        taken.start_when_ready().await?;
        taken.refresh().await?;
        Ok(taken)
    }

    pub fn view(&self) -> ComputerCopy {
        let (projects, working) = locked(&self.shown).clone();
        let told = locked(&self.told);
        ComputerCopy::TakenOver {
            copied_at_ms: self.copied_at_ms,
            projects,
            working,
            told: told.done,
            not_told_because: locked(&self.not_told_because)
                .clone()
                .filter(|_| !told.done),
            not_opened_because: None,
            there: told.there.clone(),
            held_messages: if told.there.is_none() {
                self.held_messages.clone()
            } else {
                Vec::new()
            },
        }
    }

    pub fn told(&self) -> Told {
        locked(&self.told).clone()
    }

    pub fn list(&self) -> &CopyList {
        &self.list
    }

    pub fn note_told(&self, there: Option<crewdeck_types::TakenOver>) -> Result<(), CommandError> {
        let told = Told {
            done: true,
            there,
            ..self.told()
        };
        self.folder.save_told(&told).map_err(failed)?;
        *locked(&self.told) = told;
        Ok(())
    }

    pub fn note_not_told(&self, why: String) -> bool {
        let why = Some(why);
        let mut shown = locked(&self.not_told_because);
        let changed = *shown != why;
        *shown = why;
        changed
    }

    fn is_without_folder(&self, repo_path: &str) -> bool {
        Path::new(repo_path).starts_with(self.folder.no_folder_yet())
    }

    async fn unfinished(&self) -> Result<Vec<UnfinishedWork>, CommandError> {
        read(&self.core.store, |reader| reader.unfinished_work()).await
    }

    pub async fn refresh(&self) -> Result<bool, CommandError> {
        let unfinished = self.unfinished().await?;
        let working = self.working.lock().await.is_some();
        let tried = locked(&self.tried);
        let projects = unfinished
            .into_iter()
            .map(|UnfinishedWork { project, tasks, .. }| {
                let there = self
                    .list
                    .projects
                    .iter()
                    .find(|there| there.id == project.id);
                let problems = tried
                    .get(&project.id)
                    .map(|tried| (tried.folder.to_string_lossy().into_owned(), &tried.problems));
                TakenOverProject {
                    id: project.id,
                    was_at: there.map_or_else(String::new, |there| there.path.clone()),
                    origin: there.and_then(|there| there.origin.clone()),
                    folder: (!self.is_without_folder(&project.repo_path))
                        .then_some(project.repo_path),
                    open_tasks: u32::try_from(tasks.len()).unwrap_or(u32::MAX),
                    tried: problems.as_ref().map(|(folder, _)| folder.clone()),
                    problems: problems.map_or_else(Vec::new, |(_, problems)| problems.clone()),
                    name: project.name,
                }
            })
            .collect();
        let now = (projects, working);
        let mut shown = locked(&self.shown);
        let changed = *shown != now;
        *shown = now;
        Ok(changed)
    }

    pub fn origin_of(&self, project_id: ProjectId) -> Option<String> {
        self.list
            .projects
            .iter()
            .find(|project| project.id == project_id)?
            .origin
            .clone()
    }

    pub async fn set_folder(
        &self,
        project_id: ProjectId,
        folder: &Path,
        leave_out: bool,
    ) -> Result<(), CommandError> {
        let mut working = self.working.lock().await;
        let unfinished = self.unfinished().await?;
        let root = crewdeck_git::repo_root(folder).await.map_err(failed)?;
        let repo_path = root.to_string_lossy().into_owned();
        if let Some(other) = unfinished
            .iter()
            .find(|work| work.project.id != project_id && work.project.repo_path == repo_path)
        {
            return Err(failed(format!(
                "the project {} already uses this folder",
                other.project.name
            )));
        }
        let work = unfinished
            .into_iter()
            .find(|work| work.project.id == project_id)
            .ok_or_else(|| failed("this project is not in the copy"))?;
        if !self.is_without_folder(&work.project.repo_path) {
            return Err(failed(format!(
                "{} already has its folder",
                work.project.name
            )));
        }
        let git = Git::new(root.clone(), worktrees_dir(self.folder.path()));
        let (mut problems, restored) = self.bring_back(&git, &work, leave_out).await?;
        if !problems.is_empty() && !leave_out {
            problems.extend(take_back(&git, &restored).await);
            let tried = Tried {
                folder: root,
                problems,
            };
            locked(&self.tried).insert(project_id, tried);
            return Ok(());
        }
        if let Err(error) = self.accept_folder(&work, repo_path, &problems).await {
            let mut problems = vec![error.message];
            problems.extend(take_back(&git, &restored).await);
            return Err(failed(problems.join("\n")));
        }
        locked(&self.tried).remove(&project_id);
        self.start(&mut working).await
    }

    async fn accept_folder(
        &self,
        work: &UnfinishedWork,
        repo_path: String,
        problems: &[String],
    ) -> Result<(), CommandError> {
        let writer = self.core.store.writer();
        if !problems.is_empty() {
            let text = format!(
                "crewdeck went on with the work of {} on another computer, but not all of it could be brought here:\n{}\nTell the user which tasks lost their commits. Such a task cannot start again here: ask the user, then settle it as cancelled with settle_task and create a new task with the same brief.",
                work.project.name,
                problems.join("\n")
            );
            writer
                .schedule_timer(
                    InboxRecipient::Assistant,
                    self.core.store.clock().now_ms(),
                    text,
                )
                .await
                .map_err(|error| command_error(&error))?;
        }
        writer
            .set_project_folder(work.project.id, repo_path)
            .await
            .map_err(|error| command_error(&error))?;
        Ok(())
    }

    async fn bring_back(
        &self,
        git: &Git,
        work: &UnfinishedWork,
        leave_out: bool,
    ) -> Result<(Vec<String>, Vec<RestoredWork>), CommandError> {
        let project_id = work.project.id;
        let all_tasks = read(&self.core.store, move |reader| reader.tasks(project_id)).await?;
        let mut problems = Vec::new();
        let mut fitting = Vec::new();
        let mut fetched = false;
        for task in &work.tasks {
            let key = work.project.task_key(task.number);
            let Some(kept) = self.list.works.iter().find(|kept| kept.task_id == task.id) else {
                if work.with_commits.contains(&task.id) {
                    problems.push(format!("{key}: its commits are not in the copy"));
                }
                continue;
            };
            if let KeptCommits::Secret { file } = &kept.commits {
                problems.push(format!(
                    "{key}: its commits are not in the copy, because they hold {file}"
                ));
                continue;
            }
            let comes_along = work
                .tasks
                .iter()
                .any(|other| Git::branch_name(other.id) == kept.base);
            let mut misfit = self.misfit(git, kept, comes_along).await?;
            if misfit.is_some() && !fetched {
                fetched = true;
                let _ = git.fetch_for_copied_work().await;
                misfit = self.misfit(git, kept, comes_along).await?;
            }
            match misfit {
                None => fitting.push((key, kept)),
                Some(crewdeck_git::Error::BaseNotFound(base))
                    if all_tasks
                        .iter()
                        .any(|other| Git::branch_name(other.id) == base) =>
                {
                    problems.push(format!("{key}: {BASE_TASK_FINISHED}"));
                }
                Some(why) => problems.push(format!("{key}: {why}")),
            }
        }
        while let Some(at) = fitting.iter().position(|(_, kept)| {
            work.tasks
                .iter()
                .any(|other| Git::branch_name(other.id) == kept.base)
                && !fitting.iter().any(|(_, other)| starts_from(kept, other))
        }) {
            let (key, _) = fitting.remove(at);
            problems.push(format!("{key}: {BASE_TASK_NOT_HERE}"));
        }
        if !problems.is_empty() && !leave_out {
            return Ok((problems, Vec::new()));
        }
        let (failed, restored) = self.restore(git, work, fitting).await;
        problems.extend(failed);
        Ok((problems, restored))
    }

    async fn misfit(
        &self,
        git: &Git,
        kept: &KeptWork,
        comes_along: bool,
    ) -> Result<Option<crewdeck_git::Error>, CommandError> {
        let bundle = self.bundle_of(kept);
        let fits = git
            .copied_work_fits(&kept.head, bundle.as_deref())
            .await
            .map_err(failed)?;
        if !fits {
            return Ok(Some(crewdeck_git::Error::CopiedWorkDoesNotFit));
        }
        if comes_along {
            return Ok(None);
        }
        Ok(git.copied_base_fits(&kept.base).await.err())
    }

    async fn restore(
        &self,
        git: &Git,
        work: &UnfinishedWork,
        mut waiting: Vec<(String, &KeptWork)>,
    ) -> (Vec<String>, Vec<RestoredWork>) {
        let mut problems = Vec::new();
        let mut restored = Vec::new();
        let mut lost: Vec<&KeptWork> = Vec::new();
        while !waiting.is_empty() {
            let first = waiting
                .iter()
                .position(|(_, kept)| !waiting.iter().any(|(_, other)| starts_from(kept, other)))
                .unwrap_or_default();
            let (key, kept) = waiting.remove(first);
            if lost.iter().any(|other| starts_from(kept, other)) {
                problems.push(format!("{key}: {BASE_TASK_NOT_HERE}"));
                lost.push(kept);
                continue;
            }
            let bundle = self.bundle_of(kept);
            let (task_id, base, head) = (kept.task_id, &kept.base, &kept.head);
            let brought = match work.saved.get(&task_id) {
                Some(saved) => {
                    git.restore_saved(task_id, saved.from_task_id, base, head, bundle.as_deref())
                        .await
                }
                None => {
                    git.restore_work(task_id, base, head, bundle.as_deref())
                        .await
                }
            };
            match brought {
                Ok(work) => restored.push(work),
                Err(error) => {
                    problems.push(format!("{key}: {error}"));
                    lost.push(kept);
                }
            }
        }
        (problems, restored)
    }

    fn bundle_of(&self, kept: &KeptWork) -> Option<PathBuf> {
        (kept.commits == KeptCommits::Bundle)
            .then(|| self.folder.copy().bundle(kept.task_id, &kept.mark))
    }

    async fn start_when_ready(&self) -> Result<(), CommandError> {
        let mut working = self.working.lock().await;
        self.start(&mut working).await
    }

    async fn start(&self, working: &mut Option<Working>) -> Result<(), CommandError> {
        let waits_for_a_folder =
            self.unfinished().await?.iter().any(|work| {
                !work.tasks.is_empty() && self.is_without_folder(&work.project.repo_path)
            });
        if working.is_some() || waits_for_a_folder {
            return Ok(());
        }
        let Some(follow) = locked(&self.follow).take() else {
            return Ok(());
        };
        *working = Some(Working {
            timers: start_timers(Arc::clone(&self.core.store)),
            hooks: self.core.hooks.start(),
            seat: tokio::spawn(sit(
                Arc::clone(&self.core),
                follow,
                self.closing.subscribe(),
            )),
        });
        Ok(())
    }

    pub async fn open_tasks(&self) -> Result<usize, CommandError> {
        Ok(self
            .unfinished()
            .await?
            .iter()
            .map(|work| work.tasks.len())
            .sum())
    }

    pub async fn stop(&self) {
        self.closing.send_replace(true);
        self.core.checks.stop().await;
        if let Some(working) = self.working.lock().await.take() {
            if let Err(error) = working.timers.shutdown().await {
                eprintln!("crewdeck: the timers of the taken over work stopped: {error}");
            }
            working.hooks.shutdown().await;
            if let Err(error) = working.seat.await {
                eprintln!("crewdeck: the assistant of the taken over work stopped: {error}");
            }
        }
        self.core.store.close().await;
    }

    pub fn remove_folder(&self) -> std::io::Result<()> {
        self.folder.remove()
    }
}

fn starts_from(kept: &KeptWork, other: &KeptWork) -> bool {
    Git::branch_name(other.task_id) == kept.base
}

async fn take_back(git: &Git, restored: &[RestoredWork]) -> Vec<String> {
    let mut problems = Vec::new();
    for restored in restored.iter().rev() {
        if let Err(error) = git.undo_restore(restored).await {
            let what = restored.worktree.as_ref().map_or_else(
                || "the saved commits of a task".to_owned(),
                |worktree| worktree.path.display().to_string(),
            );
            problems.push(format!("{what} could not be removed again: {error}"));
        }
    }
    problems
}

async fn sit(
    core: Arc<Core>,
    mut follow: mpsc::UnboundedReceiver<bool>,
    mut closing: watch::Receiver<bool>,
) {
    let quit = |mut closing: watch::Receiver<bool>| async move {
        let _ = closing.wait_for(|closing| *closing).await.is_ok();
    };
    let settled = core
        .checks
        .unless_quit(settle_assistant_agent(&core.store, &core.profiles))
        .await;
    let agent = match settled {
        Ok(Ok(agent)) => agent,
        Ok(Err(error)) => {
            eprintln!(
                "crewdeck: the assistant of the taken over work cannot start: {}",
                error.message
            );
            return;
        }
        Err(_) => return,
    };
    let service_keys = Arc::clone(&core.service_keys);
    let mut seat: Option<AssistantSeat> = start_assistant_unless_quit(
        Arc::clone(&core.store),
        &core.data_dir,
        core.profiles.assistant_runtime(agent),
        core.profiles.crew_runtimes(),
        Keys::new(service_keys),
        quit(closing.clone()),
    )
    .await;
    while let Some(mut sitting) = seat.take() {
        core.set_crew(sitting.crew());
        let retry = tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => None,
            retry = follow.recv() => retry,
        };
        let Some(retry) = retry else {
            core.set_crew(None);
            sitting.shutdown().await;
            return;
        };
        let followed = sitting
            .follow_setting(&core.store, &core.profiles, closing.clone())
            .await;
        if let Err(error) = &followed {
            eprintln!(
                "crewdeck: the assistant setting could not be read: {}",
                error.message
            );
        }
        seat = if retry && matches!(followed, Ok(false)) {
            let runtime = core.profiles.assistant_runtime(sitting.agent());
            sitting
                .retry_if_down_unless_quit(
                    Arc::clone(&core.store),
                    runtime,
                    core.profiles.crew_runtimes(),
                    quit(closing.clone()),
                )
                .await
        } else {
            Some(sitting)
        };
    }
    core.set_crew(None);
}
