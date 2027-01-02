use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_git::{CopiedCommits, Git, WorkMark};
use crewdeck_store::{ExitGuard, HeldCopy, Leaving, StaysHere, Store, UnfinishedWork};
use crewdeck_types::{
    CommandError, CopiesView, CopyHolder, DeviceId, InboxRecipient, Missed, MissedKind, ProjectId,
    TakenOver, TaskId,
};
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::aside::{report_file, set_aside_with_moved_task};
use super::folder::TAKEN_FOLDER;
use super::pages::{PageMark, PageRun, Pages, read_marks, read_runs};
use super::wire::{
    CommitsPart, CopiedProject, CopiedWork, CopyAnswer, CopyAsk, CopyPlan, WorkThere,
};
use super::{PART_MAX_BYTES, name_of_this_computer, read_json, write_json};
use crate::{command_error, read, worktrees_dir};

const SNAPSHOT_FOLDER: &str = "copy-out";
const COPY_WAIT: Duration = Duration::from_secs(20);
const FETCH_EVERY: Duration = Duration::from_mins(10);
const ORIGIN_WAIT: Duration = Duration::from_secs(15);
const WORK_END_WAIT: Duration = Duration::from_secs(60);
const REACHED_WITHIN: Duration = Duration::from_secs(60);
const MISSED_MOST: usize = 200;
const NAME_MAX_CHARS: usize = 60;
const SOME_COMPUTER: &str = "another computer";
const STILL_AT_WORK: &str = "The assistant or a crewmate there had not ended when this list was made, so look at the task folders there before you delete them";
const MAY_MISS_COMMITS: &str = "The copy may miss commits of this task; look at it on the old computer before you delete anything";
const NO_MARK: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug)]
struct Heard {
    at: Instant,
    has_all_until: Option<Instant>,
}

#[derive(Debug)]
struct Snapshot {
    copy: String,
    pages: Pages,
    changes: u64,
    as_of: Instant,
    made_at_ms: i64,
    there: Option<(String, Vec<PageMark>)>,
}

impl Snapshot {
    fn marks_of(self, copy: &str) -> Option<(String, Vec<PageMark>)> {
        if self.copy == copy {
            return Some((self.copy, self.pages.marks));
        }
        self.there.filter(|(there, _)| there == copy)
    }
}

#[derive(Debug)]
pub struct CopySource {
    store: Arc<Store>,
    data_dir: PathBuf,
    device_id: DeviceId,
    heard: Mutex<HashMap<DeviceId, Heard>>,
    snapshots: tokio::sync::Mutex<HashMap<DeviceId, Snapshot>>,
    wanted: watch::Sender<u64>,
    kept: watch::Sender<u64>,
    something_waits: AtomicBool,
    fetched: Mutex<HashMap<ProjectId, Instant>>,
    stopped: watch::Sender<bool>,
    stopped_by: Mutex<Option<String>>,
    stopping: tokio::sync::Mutex<()>,
    hearing: tokio::sync::Mutex<()>,
    opens_taken_over_work: AtomicBool,
}

#[derive(Debug)]
pub struct WorkHere(watch::Receiver<bool>);

impl WorkHere {
    pub async fn until_stopped(&mut self) {
        if self.0.wait_for(|stopped| *stopped).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[derive(Debug)]
struct Guard(Weak<CopySource>);

impl ExitGuard for Guard {
    fn may_leave(&self) -> Leaving<'_> {
        Box::pin(async {
            match self.0.upgrade() {
                Some(source) => source.may_leave().await,
                None => Err(StaysHere("crewdeck is closing".to_owned())),
            }
        })
    }

    fn before_leaving(&self) -> Leaving<'_> {
        Box::pin(async {
            match self.0.upgrade() {
                Some(source) => source.before_leaving().await,
                None => Err(StaysHere("crewdeck is closing".to_owned())),
            }
        })
    }
}

fn refused(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

fn arrival_not_known(by: &str) -> CommandError {
    let here = name_of_this_computer();
    refused(format!(
        "{by} took over the work of {here}, so crewdeck there cannot say who has this task now. Look for the task in the work that {by} took over. If it is there, go on with it there and leave this one locked. If it is not there, keep the task where it was."
    ))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn shown_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        SOME_COMPUTER.to_owned()
    } else {
        name.to_owned()
    }
}

async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work).await.map_err(refused)?
}

impl CopySource {
    pub(crate) fn start(store: Arc<Store>, data_dir: &Path, device_id: DeviceId) -> Arc<Self> {
        let folder = data_dir.join(SNAPSHOT_FOLDER);
        if folder.exists()
            && let Err(error) = std::fs::remove_dir_all(&folder)
        {
            eprintln!("crewdeck: an old copy of the database could not be removed: {error}");
        }
        let something_waits = store
            .reader()
            .and_then(|reader| reader.held_back_tasks())
            .is_ok_and(|held| !held.is_empty());
        let source = Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            device_id,
            heard: Mutex::default(),
            snapshots: tokio::sync::Mutex::default(),
            wanted: watch::Sender::new(0),
            kept: watch::Sender::new(0),
            something_waits: AtomicBool::new(something_waits),
            fetched: Mutex::default(),
            stopped: watch::Sender::new(false),
            stopped_by: Mutex::default(),
            stopping: tokio::sync::Mutex::default(),
            hearing: tokio::sync::Mutex::default(),
            opens_taken_over_work: AtomicBool::new(false),
            store,
        });
        source
            .store
            .guard_exit(Arc::new(Guard(Arc::downgrade(&source))));
        source
    }

    #[must_use]
    pub fn is_stopped(&self) -> bool {
        *self.stopped.borrow()
    }

    #[must_use]
    pub fn work_here(&self) -> WorkHere {
        WorkHere(self.stopped.subscribe())
    }

    pub(crate) fn note_taken_over_work_opens(&self) {
        self.opens_taken_over_work.store(true, Ordering::Release);
    }

    pub(crate) fn wanted(&self) -> watch::Receiver<u64> {
        self.wanted.subscribe()
    }

    pub(crate) fn refuse_when_stopped(&self) -> Result<(), CommandError> {
        if !self.is_stopped() {
            return Ok(());
        }
        Err(refused(self.why_stopped()))
    }

    pub(crate) fn refuse_arrival_when_stopped(&self) -> Result<(), CommandError> {
        if !self.is_stopped() {
            return Ok(());
        }
        Err(arrival_not_known(&self.taken_over_by()))
    }

    pub(crate) async fn refuse_arrival_when_set_aside(
        &self,
        from: TaskId,
        commit: String,
    ) -> Result<(), CommandError> {
        let data_dir = self.data_dir.clone();
        let found = tokio::task::spawn_blocking(move || {
            set_aside_with_moved_task(&data_dir, from, &commit)
        })
        .await
        .map_err(refused)?;
        let by = match found {
            Ok(None) => return Ok(()),
            Ok(Some(number)) => self
                .report()
                .filter(|report| report.number == number)
                .map_or_else(|| SOME_COMPUTER.to_owned(), |report| report.by),
            Err(error) => {
                eprintln!("crewdeck: the records that were set aside could not be read: {error}");
                self.taken_over_by()
            }
        };
        Err(arrival_not_known(&by))
    }

    pub(crate) async fn hold_stopping(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.stopping.lock().await
    }

    fn taken_over_by(&self) -> String {
        locked(&self.stopped_by)
            .clone()
            .or_else(|| self.report().map(|report| report.by))
            .unwrap_or_else(|| SOME_COMPUTER.to_owned())
    }

    fn why_stopped(&self) -> String {
        let by = self.taken_over_by();
        format!(
            "{by} took over the work of this computer, so crewdeck stopped here. Go on with the work there."
        )
    }

    fn report(&self) -> Option<TakenOver> {
        read_json(&report_file(&self.data_dir))
    }

    fn heard(&self) -> MutexGuard<'_, HashMap<DeviceId, Heard>> {
        locked(&self.heard)
    }

    async fn holders(&self) -> Result<Vec<HeldCopy>, CommandError> {
        read(&self.store, |reader| reader.copy_holders()).await
    }

    fn not_heard<'a>(&self, holders: &'a [HeldCopy]) -> Vec<&'a str> {
        let heard = self.heard();
        holders
            .iter()
            .filter(|holder| !heard.contains_key(&holder.device_id))
            .map(|holder| holder.name.as_str())
            .collect()
    }

    async fn may_leave(&self) -> Result<(), StaysHere> {
        if self.is_stopped() {
            return Err(StaysHere(self.why_stopped()));
        }
        let holders = self
            .holders()
            .await
            .map_err(|error| StaysHere(error.message))?;
        let not_heard = self.not_heard(&holders);
        if not_heard.is_empty() {
            return Ok(());
        }
        let names = not_heard.join(" and ");
        Err(StaysHere(format!(
            "{names} keeps a copy of this computer and may have taken over its work while crewdeck was not running here, so nothing leaves this computer until crewdeck has heard from {names} once. Work here goes on. Open crewdeck on {names}, or press Forget this copy under Settings > Computers on this computer if {names} is gone for good"
        )))
    }

    async fn before_leaving(&self) -> Result<(), StaysHere> {
        if let Err(stays) = self.may_leave().await {
            self.something_waits
                .store(!self.is_stopped(), Ordering::Release);
            return Err(stays);
        }
        self.wait_for_copy()
            .await
            .map_err(|error| StaysHere(error.message))?;
        self.may_leave().await
    }

    fn are_behind(&self, holders: &[HeldCopy], since: Instant) -> bool {
        let heard = self.heard();
        holders
            .iter()
            .filter_map(|holder| heard.get(&holder.device_id))
            .any(|heard| {
                heard.at.elapsed() < REACHED_WITHIN
                    && heard.has_all_until.is_none_or(|until| until < since)
            })
    }

    pub(crate) async fn copy_is_behind(&self) -> Result<bool, CommandError> {
        let now = Instant::now();
        Ok(self.are_behind(&self.holders().await?, now))
    }

    pub(crate) async fn wait_for_copy(&self) -> Result<(), CommandError> {
        let asked = Instant::now();
        let holders = self.holders().await?;
        if !self.are_behind(&holders, asked) {
            return Ok(());
        }
        let mut kept = self.kept.subscribe();
        self.wanted.send_modify(|times| *times += 1);
        let newer_copy =
            async { while self.are_behind(&holders, asked) && kept.changed().await.is_ok() {} };
        let _ = tokio::time::timeout(COPY_WAIT, newer_copy).await;
        Ok(())
    }

    async fn note_heard(&self, device_id: DeviceId) -> Result<(), CommandError> {
        let heard = Heard {
            at: Instant::now(),
            has_all_until: None,
        };
        let is_first = match self.heard().entry(device_id) {
            Entry::Occupied(mut known) => {
                known.get_mut().at = heard.at;
                false
            }
            Entry::Vacant(new) => {
                new.insert(heard);
                true
            }
        };
        if is_first {
            self.store.writer().tell_changed();
        }
        if self.something_waits.load(Ordering::Acquire)
            && self.not_heard(&self.holders().await?).is_empty()
        {
            self.let_go().await?;
        }
        Ok(())
    }

    async fn let_go(&self) -> Result<(), CommandError> {
        if !self.something_waits.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let writer = self.store.writer();
        writer
            .let_tasks_go_on()
            .await
            .map_err(|error| command_error(&error))?;
        writer
            .schedule_timer(
                InboxRecipient::Assistant,
                self.store.clock().now_ms(),
                "Work can leave this computer again. If crewdeck refused a push, a pull request, a shared card, a write to a ticket or a crewmate in the cloud because it had not heard from the computer that keeps a copy, try that again now. Use recover_crewmate for a crewmate in the cloud that stopped for this reason, and then send it what was refused. Send a refused comment again with comment_on_ticket; crewdeck shows a card where it needs one. Ask again for a refused state change with change_ticket_state and for a refused new ticket with create_ticket, so that the user gets a new card; this message counts as the user's request for it.",
            )
            .await
            .map_err(|error| command_error(&error))?;
        Ok(())
    }

    pub async fn answer(&self, from: DeviceId, ask: CopyAsk) -> Result<CopyAnswer, CommandError> {
        if let CopyAsk::TookOver {
            of,
            name,
            number,
            copied_at_ms,
            works,
        } = ask
        {
            if of != self.device_id {
                return Ok(CopyAnswer::OtherComputer);
            }
            return self
                .hear_take_over(shown_name(&name), number, copied_at_ms, works)
                .await;
        }
        if self.is_stopped() {
            return Ok(CopyAnswer::Stopped {
                there: self.report(),
            });
        }
        let writer = self.store.writer();
        match ask {
            CopyAsk::NoCopy => {
                self.forget_holder(from).await?;
                Ok(CopyAnswer::Noted)
            }
            CopyAsk::Start { name, have } => {
                self.note_heard(from).await?;
                writer
                    .welcome_copy_holder(from, shown_name(&name))
                    .await
                    .map_err(|error| command_error(&error))?;
                self.start_copy(from, have).await
            }
            CopyAsk::Compare { copy, pages } => {
                let mut snapshots = self.snapshots.lock().await;
                let snapshot = current(&mut snapshots, from, &copy)?;
                let marks = read_marks(&pages)
                    .ok_or_else(|| refused("the list of pages could not be read"))?;
                let changed = snapshot.pages.changed_since(&marks);
                snapshot.there = None;
                let plan = self.plan(snapshot, changed).await?;
                Ok(CopyAnswer::Plan { plan })
            }
            CopyAsk::Pages { copy, runs } => {
                let (file, size) = {
                    let mut snapshots = self.snapshots.lock().await;
                    let snapshot = current(&mut snapshots, from, &copy)?;
                    (self.snapshot_file(from), snapshot.pages.size)
                };
                self.note_heard(from).await?;
                let wanted: u64 = runs.iter().map(|run| u64::from(run.count)).sum();
                if wanted * u64::try_from(size).map_err(refused)? > PART_MAX_BYTES {
                    return Err(refused("too many pages were asked for at once"));
                }
                let data = on_disk(move || read_runs(&file, size, &runs).map_err(refused)).await?;
                Ok(CopyAnswer::Pages { data })
            }
            CopyAsk::Commits { task_id, from: at } => {
                self.note_heard(from).await?;
                let part = self
                    .commits(from, task_id, at)
                    .await
                    .unwrap_or_else(|error| CommitsPart::NotRead { why: error.message });
                Ok(CopyAnswer::Commits { part })
            }
            CopyAsk::Kept { copy } => {
                self.note_kept(from, &copy).await?;
                Ok(CopyAnswer::Noted)
            }
            CopyAsk::TookOver { .. } => Ok(CopyAnswer::Noted),
        }
    }

    fn snapshot_file(&self, from: DeviceId) -> PathBuf {
        self.data_dir
            .join(SNAPSHOT_FOLDER)
            .join(format!("{from}.db"))
    }

    async fn forget_snapshot(&self, from: DeviceId) {
        self.snapshots.lock().await.remove(&from);
        self.heard().remove(&from);
        self.kept.send_modify(|times| *times += 1);
        let _ = tokio::fs::remove_file(self.snapshot_file(from)).await;
    }

    async fn start_copy(
        &self,
        from: DeviceId,
        have: Option<String>,
    ) -> Result<CopyAnswer, CommandError> {
        let mut snapshots = self.snapshots.lock().await;
        let as_of = Instant::now();
        let changes = *self.store.subscribe_changes().borrow();
        let file = self.snapshot_file(from);
        let earlier = snapshots.remove(&from);
        let mut snapshot = match earlier {
            Some(earlier)
                if earlier.changes == changes
                    && (have.as_ref() == Some(&earlier.copy) || file.exists()) =>
            {
                Snapshot { as_of, ..earlier }
            }
            earlier => {
                let made_at_ms = self.store.clock().now_ms();
                let store = Arc::clone(&self.store);
                let pages = on_disk(move || make_snapshot(&store, &file)).await?;
                Snapshot {
                    copy: pages.id(),
                    pages,
                    changes,
                    as_of,
                    made_at_ms,
                    there: earlier
                        .zip(have.as_ref())
                        .and_then(|(earlier, have)| earlier.marks_of(have)),
                }
            }
        };
        let changed = match &have {
            None => Some(snapshot.pages.changed_since(&[])),
            Some(have) if *have == snapshot.copy => Some(Vec::new()),
            Some(have) => snapshot
                .there
                .as_ref()
                .filter(|(there, _)| there == have)
                .map(|(_, marks)| snapshot.pages.changed_since(marks)),
        };
        let answer = match changed {
            Some(changed) => CopyAnswer::Plan {
                plan: self.plan(&mut snapshot, changed).await?,
            },
            None => CopyAnswer::SendPages {
                copy: snapshot.copy.clone(),
            },
        };
        snapshots.insert(from, snapshot);
        Ok(answer)
    }

    async fn plan(
        &self,
        snapshot: &mut Snapshot,
        changed: Vec<PageRun>,
    ) -> Result<CopyPlan, CommandError> {
        let (take_over_number, unfinished, taken_over) = read(&self.store, |reader| {
            Ok((
                reader.take_over_number()?,
                reader.unfinished_work()?,
                reader.names_of_taken_over()?,
            ))
        })
        .await?;
        let mut projects = Vec::new();
        let mut works = Vec::new();
        let mut unread = Vec::new();
        let mut left_out: Vec<_> = taken_over
            .iter()
            .map(|name| format!("The work of {name} is not in the copy"))
            .collect();
        for work in unfinished {
            let project = work.project;
            let git = self.git(&project.repo_path);
            let found = async {
                let origin = git.origin_to_clone().await?;
                Ok((origin, git.work_marks(&work.saved).await?))
            };
            let found: crewdeck_git::Result<_> = found.await;
            let (origin, marks) = found.unwrap_or_else(|error| {
                unread.push(project.id);
                if !work.tasks.is_empty() {
                    left_out.push(format!(
                        "The newest commits of {} are not in the copy: {error}",
                        project.name
                    ));
                }
                (None, Vec::new())
            });
            if origin.is_some() && !marks.is_empty() && !work.with_commits.is_empty() {
                self.fetch_now_and_then(project.id, git);
            }
            let is_unread = unread.contains(&project.id);
            for task in &work.tasks {
                let found = marks.iter().find(|found| found.task_id == task.id);
                let mark = match found {
                    Some(found) => found.mark.clone(),
                    None if !is_unread && work.with_commits.contains(&task.id) => {
                        NO_MARK.to_owned()
                    }
                    None => continue,
                };
                works.push(CopiedWork {
                    task_id: task.id,
                    project_id: project.id,
                    key: project.task_key(task.number),
                    mark,
                });
            }
            projects.push(CopiedProject {
                id: project.id,
                path: project.repo_path,
                origin,
            });
        }
        Ok(CopyPlan {
            device_id: self.device_id,
            copy: snapshot.copy.clone(),
            made_at_ms: snapshot.made_at_ms,
            take_over_number,
            page_size: u32::try_from(snapshot.pages.size).map_err(refused)?,
            page_count: snapshot.pages.count(),
            changed,
            projects,
            works,
            unread,
            left_out,
        })
    }

    fn fetch_now_and_then(&self, project_id: ProjectId, git: Git) {
        let mut fetched = locked(&self.fetched);
        if fetched
            .get(&project_id)
            .is_some_and(|fetched| fetched.elapsed() < FETCH_EVERY)
        {
            return;
        }
        fetched.insert(project_id, Instant::now());
        drop(fetched);
        tokio::spawn(async move { git.fetch_for_copied_work().await });
    }

    fn git(&self, repo_path: &str) -> Git {
        Git::new(repo_path, worktrees_dir(&self.data_dir))
    }

    async fn git_of(&self, task_id: TaskId) -> Result<Option<Git>, CommandError> {
        let project = read(&self.store, move |reader| match reader.task(task_id)? {
            Some(task) => reader.project(task.project_id),
            None => Ok(None),
        })
        .await?;
        Ok(project.map(|project| self.git(&project.repo_path)))
    }

    async fn commits(
        &self,
        from: DeviceId,
        task_id: TaskId,
        at: u64,
    ) -> Result<CommitsPart, CommandError> {
        let git = self
            .git_of(task_id)
            .await?
            .ok_or_else(|| refused("the task or its project is gone"))?;
        let folder = self.data_dir.join(SNAPSHOT_FOLDER);
        let file = folder.join(format!("{from}-{task_id}.bundle"));
        let details = file.with_extension("json");
        if at == 0 {
            tokio::fs::create_dir_all(&folder).await.map_err(refused)?;
            let saved = read(&self.store, move |reader| {
                reader.waiting_saved_start(task_id)
            })
            .await?;
            let (base, head) = match git.bundle_work(task_id, saved.as_ref(), &file).await {
                Ok(CopiedCommits::None { base, head }) => {
                    return Ok(CommitsPart::None { base, head });
                }
                Ok(CopiedCommits::Secret { file }) => return Ok(CommitsPart::Secret { file }),
                Ok(CopiedCommits::Bundle { base, head }) => (base, head),
                Err(error) => return Err(refused(error)),
            };
            write_json(&details, &(base, head)).map_err(refused)?;
        }
        on_disk(move || {
            let (base, head) = read_json::<(String, String)>(&details)
                .ok_or_else(|| refused("the commits could not be read to the end"))?;
            let mut bundle = std::fs::File::open(&file).map_err(refused)?;
            let size = bundle.metadata().map_err(refused)?.len();
            bundle.seek(SeekFrom::Start(at)).map_err(refused)?;
            let mut data = Vec::new();
            bundle
                .take(PART_MAX_BYTES)
                .read_to_end(&mut data)
                .map_err(refused)?;
            if at + u64::try_from(data.len()).map_err(refused)? >= size {
                let _ = std::fs::remove_file(&file);
                let _ = std::fs::remove_file(&details);
            }
            Ok(CommitsPart::Bundle {
                base,
                head,
                size,
                data: BASE64.encode(data),
            })
        })
        .await
    }

    async fn note_kept(&self, from: DeviceId, copy: &str) -> Result<(), CommandError> {
        let (as_of, made_at_ms) = {
            let mut snapshots = self.snapshots.lock().await;
            let snapshot = current(&mut snapshots, from, copy)?;
            (snapshot.as_of, snapshot.made_at_ms)
        };
        let _ = tokio::fs::remove_file(self.snapshot_file(from)).await;
        self.store
            .writer()
            .record_copy_held(from, made_at_ms)
            .await
            .map_err(|error| command_error(&error))?;
        self.heard().insert(
            from,
            Heard {
                at: Instant::now(),
                has_all_until: Some(as_of),
            },
        );
        self.kept.send_modify(|times| *times += 1);
        Ok(())
    }

    async fn hear_take_over(
        &self,
        by: String,
        number: i64,
        copied_at_ms: Option<i64>,
        works: Vec<WorkThere>,
    ) -> Result<CopyAnswer, CommandError> {
        let _hearing = self.hearing.lock().await;
        let own = read(&self.store, |reader| reader.take_over_number()).await?;
        let earlier = self.report();
        if number <= own || earlier.as_ref().is_some_and(|report| report.stopped) {
            return Ok(CopyAnswer::Stopped { there: earlier });
        }
        let has_ended = self.end_work(&by).await;
        let mut missed = self.missed(copied_at_ms, &works).await?;
        if !has_ended {
            missed.push(Missed {
                at_ms: self.store.clock().now_ms(),
                kind: MissedKind::Task,
                task_key: None,
                text: STILL_AT_WORK.to_owned(),
            });
        }
        let more = missed.len().saturating_sub(MISSED_MOST);
        missed.drain(..more);
        let report = TakenOver {
            number,
            by,
            heard_at_ms: self.store.clock().now_ms(),
            copied_at_ms,
            stopped: true,
            folder: None,
            missed,
            more_missed: u32::try_from(more).unwrap_or(u32::MAX),
        };
        write_json(&report_file(&self.data_dir), &report).map_err(refused)?;
        self.store.writer().tell_changed();
        Ok(CopyAnswer::Stopped {
            there: Some(report),
        })
    }

    async fn end_work(&self, by: &str) -> bool {
        {
            let _stopping = self.stopping.lock().await;
            *locked(&self.stopped_by) = Some(by.to_owned());
            self.stopped.send_replace(true);
        }
        self.store.writer().tell_changed();
        tokio::time::timeout(WORK_END_WAIT, self.stopped.closed())
            .await
            .is_ok()
    }

    async fn marks_before_a_fetch(
        &self,
        unfinished: &[UnfinishedWork],
        works: &[WorkThere],
    ) -> HashMap<ProjectId, Vec<WorkMark>> {
        let mut asked = JoinSet::new();
        for work in unfinished {
            let is_copied = |task_id| works.iter().any(|there| there.task_id == task_id);
            if !work.tasks.iter().any(|task| is_copied(task.id)) {
                continue;
            }
            let project_id = work.project.id;
            let git = self.git(&work.project.repo_path);
            let saved = work.saved.clone();
            asked.spawn(async move {
                let before = git.work_marks(&saved).await.ok()?;
                let fetching = async {
                    match git.origin_to_clone().await? {
                        Some(_) => git.fetch_for_copied_work().await,
                        None => Ok(()),
                    }
                };
                let fetched = tokio::time::timeout(ORIGIN_WAIT, fetching).await;
                matches!(fetched, Ok(Ok(()))).then_some((project_id, before))
            });
        }
        asked.join_all().await.into_iter().flatten().collect()
    }

    async fn missed(
        &self,
        copied_at_ms: Option<i64>,
        works: &[WorkThere],
    ) -> Result<Vec<Missed>, CommandError> {
        let since = copied_at_ms.unwrap_or_default();
        let (unfinished, taken_over) = read(&self.store, |reader| {
            Ok((reader.unfinished_work()?, reader.names_of_taken_over()?))
        })
        .await?;
        let fetched = self.marks_before_a_fetch(&unfinished, works).await;
        let mut in_git = Vec::new();
        let at_ms = self.store.clock().now_ms();
        for work in unfinished {
            let git = self.git(&work.project.repo_path);
            let marks = git.work_marks(&work.saved).await.unwrap_or_default();
            let before = fetched.get(&work.project.id);
            for task in work.tasks {
                let now = marks.iter().find(|mark| mark.task_id == task.id);
                if now.is_none() && !work.with_commits.contains(&task.id) {
                    continue;
                }
                let there = works.iter().find(|there| there.task_id == task.id);
                let (arrived, may_miss) = now.zip(there).map_or((false, false), |(now, there)| {
                    let arrived = now.names_the_same_commits(&there.mark);
                    let mut before = before.into_iter().flatten();
                    let has_all = before.any(|before| {
                        before.task_id == task.id
                            && before.mark == there.mark
                            && now.has_nothing_new_only_here(before)
                    });
                    (arrived, arrived && !has_all)
                });
                let seen = async {
                    let worktree = git.open_worktree(task.id).await?;
                    git.inspect(&worktree).await
                };
                let (edited, checked) = match seen.await {
                    Ok(seen) => (!seen.dirty_files.is_empty(), true),
                    Err(crewdeck_git::Error::NotFound(_)) => (false, true),
                    Err(_) => (false, false),
                };
                let what = match (arrived, edited) {
                    _ if now.is_none() => Some("Commits that could not be read"),
                    (true, false) => None,
                    (true, true) => Some("Edits that were not committed"),
                    (false, false) => Some("Newer commits"),
                    (false, true) => Some("Newer commits, and edits that were not committed"),
                };
                let lost = what.map(|what| format!("{what} in {}", task.title));
                let may_miss = may_miss.then(|| MAY_MISS_COMMITS.to_owned());
                let unchecked = (!checked).then(|| {
                    format!(
                        "The task folder of {} could not be checked, look at it before removing that computer's folder",
                        task.title
                    )
                });
                let named = lost.into_iter().chain(may_miss).chain(unchecked);
                in_git.extend(named.map(|text| Missed {
                    at_ms,
                    kind: MissedKind::Commits,
                    task_key: Some(work.project.task_key(task.number)),
                    text,
                }));
            }
        }
        let mut missed = read(&self.store, move |reader| reader.missed_since(since)).await?;
        missed.extend(in_git);
        let here = name_of_this_computer();
        missed.extend(taken_over.into_iter().map(|name| Missed {
            at_ms,
            kind: MissedKind::Task,
            task_key: None,
            text: format!(
                "The work of {name} was not in the copy. Its files are still on the old computer ({here}), in the folder {TAKEN_FOLDER} of crewdeck's data folder"
            ),
        }));
        Ok(missed)
    }

    pub async fn view(&self) -> Result<CopiesView, CommandError> {
        let holders = self.holders().await?;
        let report = self.report();
        let nothing_leaves = if self.not_heard(&holders).is_empty() {
            None
        } else {
            self.may_leave().await.err().map(|stays| stays.0)
        };
        let is_stopped = self.is_stopped();
        let earlier_work = if is_stopped {
            self.earlier_work().await?
        } else {
            None
        };
        let heard = self.heard();
        Ok(CopiesView {
            holders: holders
                .into_iter()
                .filter(|_| !is_stopped)
                .map(|holder| CopyHolder {
                    heard: heard.contains_key(&holder.device_id),
                    device_id: holder.device_id,
                    name: holder.name,
                    copied_at_ms: holder.copied_at_ms,
                })
                .collect(),
            nothing_leaves,
            taken_over: report,
            earlier_work,
        })
    }

    async fn earlier_work(&self) -> Result<Option<String>, CommandError> {
        let names = read(&self.store, |reader| reader.names_of_taken_over()).await?;
        if names.is_empty() {
            return Ok(None);
        }
        let names = names.join(" and ");
        Ok(Some(
            if self.opens_taken_over_work.load(Ordering::Acquire) {
                format!(
                    "Finish the work of {names} before you start crewdeck again here, because it is then gone from crewdeck and its files stay in the folder {TAKEN_FOLDER} of crewdeck's data folder"
                )
            } else {
                format!(
                    "The work of {names} can no longer be finished in crewdeck here, and its files stay in the folder {TAKEN_FOLDER} of crewdeck's data folder"
                )
            },
        ))
    }

    pub async fn forget_holder(&self, device_id: DeviceId) -> Result<(), CommandError> {
        self.store
            .writer()
            .forget_copy_holder(device_id)
            .await
            .map_err(|error| command_error(&error))?;
        self.forget_snapshot(device_id).await;
        if self.not_heard(&self.holders().await?).is_empty() {
            self.let_go().await?;
        }
        Ok(())
    }

    pub fn close_report(&self) -> Result<(), CommandError> {
        match self.report() {
            Some(report) if !report.stopped => {
                std::fs::remove_file(report_file(&self.data_dir)).map_err(refused)
            }
            _ => Ok(()),
        }
    }
}

fn current<'a>(
    snapshots: &'a mut HashMap<DeviceId, Snapshot>,
    from: DeviceId,
    copy: &str,
) -> Result<&'a mut Snapshot, CommandError> {
    snapshots
        .get_mut(&from)
        .filter(|snapshot| snapshot.copy == copy)
        .ok_or_else(|| refused("this copy is no longer the newest one; start again"))
}

fn make_snapshot(store: &Store, file: &Path) -> Result<Pages, CommandError> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(refused)?;
    }
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(refused(error)),
        _ => {}
    }
    store.copy_to(file).map_err(|error| command_error(&error))?;
    Pages::of(file).map_err(refused)
}
