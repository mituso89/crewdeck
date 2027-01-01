use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crewdeck_store::Store;
use crewdeck_types::{CommandError, ComputerCopy, DeviceId};
use tokio::sync::Notify;

use super::link::Link;
use super::place::{Place, Signals};
use super::problem::LinkProblem;
use super::ssh::SshSetup;
use super::{Taken, locked};
use crate::copies::{
    CopyAnswer, CopyAsk, CopyFolder, CopyList, KeptCommits, WorkThere, ask_copy, copy_now,
    name_of_this_computer,
};

const LOOK_EVERY: Duration = Duration::from_secs(20);
const SHORTEST_GAP: Duration = Duration::from_secs(1);
const LONGEST_GAP: Duration = Duration::from_secs(10);
const GAP_FOR_EACH_COPY: u32 = 3;
const BEHIND_AFTER: Duration = Duration::from_secs(15);
const FIRST_TELL_AGAIN: Duration = Duration::from_secs(5);
const LAST_TELL_AGAIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CopyShown {
    keeps: bool,
    copied_at_ms: Option<i64>,
    is_behind: bool,
    problem: Option<String>,
    left_out: Vec<String>,
}

pub(super) struct KeptCopy {
    pub folder: CopyFolder,
    pub due: Notify,
    in_use: tokio::sync::Mutex<()>,
    switched: Notify,
    shown: Mutex<CopyShown>,
}

impl KeptCopy {
    pub fn new(folder: CopyFolder, kept: Option<Option<i64>>) -> Self {
        let list = kept.and_then(|_| folder.list());
        Self {
            due: Notify::new(),
            in_use: tokio::sync::Mutex::default(),
            switched: Notify::new(),
            shown: Mutex::new(CopyShown {
                keeps: kept.is_some(),
                copied_at_ms: list.as_ref().and_then(|_| kept.flatten()),
                is_behind: true,
                problem: None,
                left_out: list
                    .as_ref()
                    .map_or_else(Vec::new, |list| list.all_left_out()),
            }),
            folder,
        }
    }

    fn shown(&self) -> MutexGuard<'_, CopyShown> {
        locked(&self.shown)
    }

    pub fn keeps(&self) -> bool {
        self.shown().keeps
    }

    pub fn copied_at_ms(&self) -> Option<i64> {
        self.shown().copied_at_ms
    }

    pub fn switch(&self, keeps: bool) {
        *self.shown() = CopyShown {
            keeps,
            is_behind: true,
            ..CopyShown::default()
        };
        self.switched.notify_waiters();
        self.due.notify_one();
    }

    pub async fn remove_folder(&self) -> std::io::Result<()> {
        let _in_use = self.in_use.lock().await;
        self.folder.remove()
    }

    async fn copy(
        &self,
        link: &Link,
        device_id: DeviceId,
    ) -> Option<Result<CopyList, CommandError>> {
        let switched = self.switched.notified();
        tokio::pin!(switched);
        switched.as_mut().enable();
        let _in_use = self.in_use.lock().await;
        if !self.keeps() {
            return None;
        }
        tokio::select! {
            copied = copy_now(link, device_id, &self.folder) => Some(copied),
            () = switched => None,
        }
    }

    pub fn view(&self, is_live: bool) -> ComputerCopy {
        let mut shown = self.shown().clone();
        shown.problem = shown.problem.filter(|_| is_live);
        if !shown.keeps {
            return ComputerCopy::Off;
        }
        let Some(copied_at_ms) = shown.copied_at_ms else {
            return ComputerCopy::NotYet {
                problem: shown.problem,
            };
        };
        if is_live && !shown.is_behind && shown.problem.is_none() {
            return ComputerCopy::InSync {
                copied_at_ms,
                left_out: shown.left_out,
            };
        }
        ComputerCopy::From {
            copied_at_ms,
            problem: shown.problem,
            left_out: shown.left_out,
        }
    }
}

impl Place {
    fn show_copy(&self, change: impl FnOnce(&mut CopyShown)) {
        let changed = {
            let mut shown = self.copy.shown();
            let before = shown.clone();
            change(&mut shown);
            *shown != before
        };
        if changed {
            Signals::tell(&self.signals.connections);
        }
    }

    pub(super) fn copy_falls_behind(&self) {
        self.show_copy(|shown| shown.is_behind = true);
    }

    pub(super) async fn say_no_copy(&self, device_id: DeviceId) {
        if let Some(link) = self.live_link() {
            let _ = ask_copy(&link, device_id, CopyAsk::NoCopy).await;
        }
    }

    pub(super) async fn keep_copy(
        &self,
        link: &Link,
        device_id: DeviceId,
        store: &Store,
        take_overs: &TakeOvers,
    ) {
        while !self.is_live() {
            self.copy.due.notified().await;
        }
        loop {
            let told = take_overs.tell_all(link, device_id, &self.signals).await;
            if let Err(error) = told {
                self.show_copy(|shown| shown.problem = Some(error.message));
                tokio::time::sleep(FIRST_TELL_AGAIN).await;
                continue;
            }
            let started = Instant::now();
            if self.copy.keeps() {
                let copying = self.copy.copy(link, device_id);
                tokio::pin!(copying);
                let at_ms = store.clock().now_ms();
                let copied = tokio::select! {
                    copied = &mut copying => copied,
                    () = tokio::time::sleep(BEHIND_AFTER) => {
                        self.copy_falls_behind();
                        copying.await
                    }
                };
                match copied {
                    None => continue,
                    Some(Ok(list)) => {
                        self.show_copy(|shown| {
                            shown.copied_at_ms = Some(at_ms);
                            shown.is_behind = false;
                            shown.problem = None;
                            shown.left_out = list.all_left_out();
                        });
                        let writer = store.writer();
                        let saved = writer.record_copy_kept(self.computer.id, at_ms).await;
                        if let Err(error) = saved {
                            eprintln!(
                                "crewdeck: the time of the copy of {} could not be saved: {error}",
                                self.computer.name
                            );
                        }
                    }
                    Some(Err(error)) => {
                        self.show_copy(|shown| shown.problem = Some(error.message));
                    }
                }
            } else {
                let told = ask_copy(link, device_id, CopyAsk::NoCopy).await;
                if told.is_ok() {
                    self.copy.due.notified().await;
                    while !self.copy.keeps() && take_overs.not_told().is_empty() {
                        self.copy.due.notified().await;
                    }
                    continue;
                }
            }
            let gap = (started.elapsed() * GAP_FOR_EACH_COPY).clamp(SHORTEST_GAP, LONGEST_GAP);
            tokio::time::sleep(gap).await;
            let _ = tokio::time::timeout(LOOK_EVERY, self.copy.due.notified()).await;
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct TakeOvers(Arc<Mutex<Vec<Weak<Taken>>>>);

impl TakeOvers {
    pub fn add(&self, taken: &Arc<Taken>) {
        let mut all = locked(&self.0);
        all.retain(|taken| taken.strong_count() > 0);
        all.push(Arc::downgrade(taken));
    }

    fn not_told(&self) -> Vec<Arc<Taken>> {
        let all = locked(&self.0);
        let open = all.iter().filter_map(Weak::upgrade);
        open.filter(|taken| !taken.told().done).collect()
    }

    async fn tell_all(
        &self,
        link: &Link,
        device_id: DeviceId,
        signals: &Signals,
    ) -> Result<(), CommandError> {
        for taken in self.not_told() {
            if let CopyAnswer::Stopped { there } =
                ask_copy(link, device_id, took_over(&taken)).await?
            {
                taken.note_told(there)?;
                Signals::tell(&signals.connections);
            }
        }
        Ok(())
    }
}

fn took_over(taken: &Taken) -> CopyAsk {
    let list = taken.list();
    CopyAsk::TookOver {
        of: list.device_id,
        name: name_of_this_computer(),
        number: list.take_over_number + 1,
        copied_at_ms: Some(list.made_at_ms),
        works: list
            .works
            .iter()
            .filter(|work| !matches!(work.commits, KeptCommits::Secret { .. }))
            .map(|work| WorkThere {
                task_id: work.task_id,
                mark: work.mark.clone(),
            })
            .collect(),
    }
}

async fn tell_once(setup: &SshSetup, device_id: DeviceId, taken: &Taken) -> Result<(), String> {
    let address = taken.told().address;
    let link = Link::open(setup, &address)
        .await
        .map_err(|problem| problem.in_words_alone(&address))?;
    let answer = ask_copy(&link, device_id, took_over(taken))
        .await
        .map_err(|error| error.message)?;
    match answer {
        CopyAnswer::Stopped { there } => taken.note_told(there).map_err(|error| {
            format!(
                "The answer of {address} could not be saved: {}",
                error.message
            )
        }),
        CopyAnswer::OtherComputer => Err(format!("Another crewdeck answered at {address}.")),
        _ => Err(LinkProblem::broken(&address).message),
    }
}

pub(super) async fn tell_the_old_one(
    setup: SshSetup,
    device_id: DeviceId,
    taken: Arc<Taken>,
    signals: Signals,
) {
    let mut again = FIRST_TELL_AGAIN;
    while !taken.told().done {
        let changed = match tell_once(&setup, device_id, &taken).await {
            Ok(()) => true,
            Err(why) => taken.note_not_told(why),
        };
        if changed {
            Signals::tell(&signals.connections);
        }
        if taken.told().done {
            return;
        }
        tokio::time::sleep(again).await;
        again = (again * 2).min(LAST_TELL_AGAIN);
    }
}
