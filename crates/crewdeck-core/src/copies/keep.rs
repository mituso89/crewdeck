use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_types::{CommandError, DeviceId};

use super::folder::{CopyFolder, CopyList, KeptCommits, KeptWork};
use super::pages::{NewPages, Pages, in_parts};
use super::wire::{CommitsPart, CopiedWork, CopyAnswer, CopyAsk, CopyPlan};
use super::{PART_MAX_BYTES, name_of_this_computer};
use crate::computers::{Link, LinkAsk, LinkResult};

const COPY_ANSWER_WAIT: Duration = Duration::from_secs(300);
const PLACES_OF_A_COMMIT: [usize; 2] = [40, 64];
const CHANGED_ON_THE_WAY: &str = "the copy changed on its way, so crewdeck starts it again";

fn failed(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

pub(crate) async fn ask_copy(
    link: &Link,
    from: DeviceId,
    ask: CopyAsk,
) -> Result<CopyAnswer, CommandError> {
    let is_take_over = matches!(ask, CopyAsk::TookOver { .. });
    let ask = LinkAsk::Copy {
        from,
        ask: Box::new(ask),
    };
    match link.ask_within(ask, COPY_ANSWER_WAIT).await {
        Ok(LinkResult::Copy { answer }) => match *answer {
            CopyAnswer::Stopped { there } if !is_take_over => Err(failed(there.map_or_else(
                || "crewdeck stopped there, because another computer took over its work".to_owned(),
                |there| {
                    format!(
                        "crewdeck stopped there, because {} took over its work",
                        there.by
                    )
                },
            ))),
            answer => Ok(answer),
        },
        Ok(LinkResult::NotDone { error }) => Err(error),
        Ok(LinkResult::Refused { message, .. }) => Err(failed(message)),
        Ok(
            LinkResult::About { .. }
            | LinkResult::Changed { .. }
            | LinkResult::Reply { .. }
            | LinkResult::Update { .. },
        ) => Err(unexpected()),
        Err(problem) => Err(failed(problem.message)),
    }
}

fn unexpected() -> CommandError {
    failed("the other computer sent something crewdeck did not ask for")
}

fn is_commit(text: &str) -> bool {
    PLACES_OF_A_COMMIT.contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(failed)?
        .map_err(failed)
}

struct Copying<'a> {
    link: &'a Link,
    from: DeviceId,
    folder: &'a CopyFolder,
}

pub(crate) async fn copy_now(
    link: &Link,
    from: DeviceId,
    folder: &CopyFolder,
) -> Result<CopyList, CommandError> {
    Copying { link, from, folder }.run().await
}

impl Copying<'_> {
    async fn ask(&self, ask: CopyAsk) -> Result<CopyAnswer, CommandError> {
        ask_copy(self.link, self.from, ask).await
    }

    async fn run(&self) -> Result<CopyList, CommandError> {
        let commits = self.folder.commits();
        on_disk(move || fs::create_dir_all(commits)).await?;
        let earlier = self.folder.list();
        let has_database = self.folder.database().exists();
        let have = has_database.then(|| {
            earlier
                .as_ref()
                .map_or_else(String::new, |list| list.copy.clone())
        });
        let start = CopyAsk::Start {
            name: name_of_this_computer(),
            have: have.clone(),
        };
        let plan = match self.ask(start).await? {
            CopyAnswer::Plan { plan } => plan,
            CopyAnswer::SendPages { copy } => {
                let database = self.folder.database();
                let pages = on_disk(move || Pages::of(&database)).await;
                let Ok(pages) = pages else {
                    return Err(self.start_again().await);
                };
                let compare = CopyAsk::Compare {
                    copy,
                    pages: pages.written(),
                };
                match self.ask(compare).await? {
                    CopyAnswer::Plan { plan } => plan,
                    _ => return Err(unexpected()),
                }
            }
            _ => return Err(unexpected()),
        };
        if !plan.changed.is_empty() || have.as_ref() != Some(&plan.copy) {
            self.take_pages(&plan, has_database).await?;
        }
        let list = self.take_commits(plan, earlier).await?;
        let (folder, saved) = (self.folder.clone(), list.clone());
        on_disk(move || {
            folder.save_list(&saved)?;
            remove_others(&folder, &saved)
        })
        .await?;
        let copy = list.copy.clone();
        self.ask(CopyAsk::Kept { copy }).await?;
        Ok(list)
    }

    async fn start_again(&self) -> CommandError {
        let database = self.folder.database();
        match on_disk(move || fs::remove_file(database)).await {
            Ok(()) => failed(CHANGED_ON_THE_WAY),
            Err(error) => error,
        }
    }

    async fn take_pages(&self, plan: &CopyPlan, has_database: bool) -> Result<(), CommandError> {
        let in_range = plan.changed.iter().all(|run| {
            run.first
                .checked_add(run.count)
                .is_some_and(|end| end <= plan.page_count)
        });
        if !in_range {
            return Err(unexpected());
        }
        let size = usize::try_from(plan.page_size).map_err(failed)?;
        let count = plan.page_count;
        let database = self.folder.database();
        let new = database.with_extension("db.new");
        let older = has_database.then(|| database.clone());
        let target = new.clone();
        let mut pages =
            on_disk(move || NewPages::start(&target, older.as_deref(), size, count)).await?;
        let most = u32::try_from(PART_MAX_BYTES / u64::from(plan.page_size.max(1)))
            .map_err(failed)?
            .max(1);
        for runs in in_parts(&plan.changed, most) {
            let ask = CopyAsk::Pages {
                copy: plan.copy.clone(),
                runs: runs.clone(),
            };
            let CopyAnswer::Pages { data } = self.ask(ask).await? else {
                return Err(unexpected());
            };
            pages = on_disk(move || {
                pages.write(&runs, &data)?;
                Ok(pages)
            })
            .await?;
        }
        let copy = plan.copy.clone();
        let is_right = on_disk(move || {
            pages.finish()?;
            let is_right = Pages::of(&new)?.id() == copy;
            if is_right {
                fs::rename(&new, &database)?;
            } else {
                fs::remove_file(&new)?;
            }
            Ok(is_right)
        })
        .await?;
        if is_right {
            Ok(())
        } else {
            Err(self.start_again().await)
        }
    }

    async fn take_commits(
        &self,
        plan: CopyPlan,
        earlier: Option<CopyList>,
    ) -> Result<CopyList, CommandError> {
        let mut kept = earlier.map_or_else(Vec::new, |list| list.works);
        let mut works = Vec::new();
        for work in plan.works {
            let same = kept
                .iter()
                .position(|kept| kept.task_id == work.task_id && kept.mark == work.mark);
            match same {
                Some(at) => works.push(KeptWork {
                    key: work.key,
                    ..kept.swap_remove(at)
                }),
                None => works.extend(self.take_work(work).await?),
            }
        }
        Ok(CopyList {
            device_id: plan.device_id,
            copy: plan.copy,
            made_at_ms: plan.made_at_ms,
            take_over_number: plan.take_over_number,
            projects: plan.projects,
            works,
            left_out: plan.left_out,
        })
    }

    async fn take_work(&self, work: CopiedWork) -> Result<Option<KeptWork>, CommandError> {
        let file = self.folder.bundle(work.task_id);
        let new = file.with_extension("new");
        let mut at = 0;
        let (base, head, commits) = loop {
            let ask = CopyAsk::Commits {
                task_id: work.task_id,
                from: at,
            };
            let CopyAnswer::Commits { part } = self.ask(ask).await? else {
                return Err(unexpected());
            };
            match part {
                CommitsPart::Gone => return Ok(None),
                CommitsPart::Secret { file } => {
                    break (String::new(), String::new(), KeptCommits::Secret { file });
                }
                CommitsPart::None { base, head } => break (base, head, KeptCommits::OnlyTheStart),
                CommitsPart::Bundle {
                    base,
                    head,
                    size,
                    data,
                } => {
                    let data = BASE64.decode(data).map_err(failed)?;
                    if data.is_empty() {
                        return Err(unexpected());
                    }
                    let target = new.clone();
                    let end = at + u64::try_from(data.len()).map_err(failed)?;
                    on_disk(move || write_part(&target, at, &data)).await?;
                    at = end;
                    if at >= size {
                        on_disk(move || fs::rename(new, file)).await?;
                        break (base, head, KeptCommits::Bundle);
                    }
                }
            }
        };
        if !matches!(commits, KeptCommits::Secret { .. }) && !is_commit(&head) {
            return Err(unexpected());
        }
        Ok(Some(KeptWork {
            task_id: work.task_id,
            project_id: work.project_id,
            key: work.key,
            mark: work.mark,
            base,
            head,
            commits,
        }))
    }
}

fn write_part(file: &Path, at: u64, data: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(at == 0)
        .open(file)?;
    file.seek(SeekFrom::Start(at))?;
    file.write_all(data)?;
    file.sync_all()
}

fn remove_others(folder: &CopyFolder, list: &CopyList) -> std::io::Result<()> {
    let wanted: Vec<PathBuf> = list
        .works
        .iter()
        .filter(|work| work.commits == KeptCommits::Bundle)
        .map(|work| folder.bundle(work.task_id))
        .collect();
    for entry in fs::read_dir(folder.commits())? {
        let path = entry?.path();
        if !wanted.contains(&path) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
