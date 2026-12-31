use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_forge::HostWords;
use crewdeck_git::{ChangedFile, DiffLimits, FileVersion, Git};
use crewdeck_store::{MergeBatch, Store};
use crewdeck_types::{
    CardId, CommandError, FileNote, MergeFile, MergeFileDiff, MergeFileRequest, MergeFiles,
    MergeReview, TaskEvent, TaskEventKind, latest_review_at,
};

use crate::read;

const MAX_FILES: usize = 300;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const DIFF_LIMITS: DiffLimits = DiffLimits {
    lines: 3_000,
    bytes: 512 * 1024,
    line_bytes: 2_000,
};

pub async fn merge_review(
    store: &Arc<Store>,
    card_id: CardId,
) -> Result<Option<MergeReview>, CommandError> {
    read(store, move |reader| {
        let Some(card) = reader.card(card_id)? else {
            return Ok(None);
        };
        let events = reader.events(card.task_id)?;
        let batch = reader.merge_batch_on_card(card_id)?;
        let Some(Offered { head, .. }) = offered_commits(&events, batch.as_ref(), card_id) else {
            return Ok(None);
        };
        let review = latest_review_at(&events, head).map(|(_, review)| review);
        Ok(Some(MergeReview {
            head: head.to_owned(),
            reviewed: review.is_some(),
            findings: review
                .map(|review| review.findings.clone())
                .unwrap_or_default(),
        }))
    })
    .await
}

struct Offered<'a> {
    base_head: Option<&'a str>,
    head: &'a str,
    pull_request: Option<&'a str>,
}

fn offered_commits<'a>(
    events: &'a [TaskEvent],
    batch: Option<&'a MergeBatch>,
    card_id: CardId,
) -> Option<Offered<'a>> {
    if let Some(batch) = batch {
        return Some(Offered {
            base_head: Some(&batch.change.base_head),
            head: &batch.change.head,
            pull_request: None,
        });
    }
    events
        .iter()
        .find_map(|event| match event.kind.on_any_target() {
            TaskEventKind::LocalMergeCardPosted {
                card_id: posted,
                base_head,
                head,
                ..
            } if *posted == card_id => Some(Offered {
                base_head: base_head.as_deref(),
                head,
                pull_request: None,
            }),
            TaskEventKind::PullRequestMergeCardPosted {
                card_id: posted,
                base_head,
                head,
                url,
                ended: None,
                ..
            } if *posted == card_id => Some(Offered {
                base_head: base_head.as_deref(),
                head,
                pull_request: Some(url),
            }),
            _ => None,
        })
}

pub async fn merge_files(
    store: &Arc<Store>,
    card_id: CardId,
) -> Result<Option<MergeFiles>, CommandError> {
    let Some(offer) = offer(store, card_id).await? else {
        return Ok(None);
    };
    let (_, changed) = in_time(changed_files(&offer)).await?;
    let secrets = changed.iter().filter(|file| file.has_secret_name()).count();
    let mut files = changed
        .iter()
        .enumerate()
        .map(|(index, file)| merge_file(count(index), file))
        .collect::<Vec<_>>();
    let sum = |of: fn(&MergeFile) -> u64| files.iter().map(of).fold(0, u64::saturating_add);
    let (added, removed) = (sum(|file| file.added), sum(|file| file.removed));
    files.sort_by_key(|file| !file.secret);
    files.truncate(MAX_FILES);
    Ok(Some(MergeFiles {
        total: count(changed.len()),
        added,
        removed,
        secrets: count(secrets),
        files,
    }))
}

pub async fn merge_file_diff(
    store: &Arc<Store>,
    input: MergeFileRequest,
) -> Result<MergeFileDiff, CommandError> {
    let missing = || CommandError {
        message: "this file is not part of the change on this card".to_owned(),
    };
    let offer = offer(store, input.card_id).await?.ok_or_else(missing)?;
    in_time(async {
        let (git, files) = changed_files(&offer).await?;
        let file = usize::try_from(input.index)
            .ok()
            .and_then(|index| files.get(index))
            .ok_or_else(missing)?;
        git.file_diff(file, DIFF_LIMITS)
            .await
            .map_err(|error| git_error(&error))
    })
    .await
}

struct Offer {
    repo: PathBuf,
    base_head: Option<String>,
    head: String,
    seen_on: Option<&'static str>,
}

async fn offer(store: &Arc<Store>, card_id: CardId) -> Result<Option<Offer>, CommandError> {
    read(store, move |reader| {
        let Some(card) = reader.card(card_id)? else {
            return Ok(None);
        };
        let events = reader.events(card.task_id)?;
        let batch = reader.merge_batch_on_card(card_id)?;
        let Some(Offered {
            base_head,
            head,
            pull_request,
        }) = offered_commits(&events, batch.as_ref(), card_id)
        else {
            return Ok(None);
        };
        let Some(task) = reader.task(card.task_id)? else {
            return Ok(None);
        };
        Ok(reader.project(task.project_id)?.map(|project| Offer {
            repo: project.repo_path.into(),
            base_head: base_head.map(str::to_owned),
            head: head.to_owned(),
            seen_on: pull_request.map(|url| HostWords::of_request(url).host),
        }))
    })
    .await
}

async fn changed_files(offer: &Offer) -> Result<(Git, Vec<ChangedFile>), CommandError> {
    let base_head = offer.base_head.as_deref().ok_or_else(|| CommandError {
        message: if let Some(host) = offer.seen_on {
            format!(
                "The change up to commit {} is not on this computer, so look at it on {host}.",
                offer.head
            )
        } else {
            "This card was made by an older crewdeck and does not name the target commit. Ask the assistant for a new merge card.".to_owned()
        },
    })?;
    let repo = crewdeck_git::repo_root(&offer.repo)
        .await
        .map_err(|error| git_error(&error))?;
    let git = Git::new(repo, "");
    let files = git
        .changed_files(base_head, &offer.head)
        .await
        .map_err(|error| git_error(&error))?;
    Ok((git, files))
}

async fn in_time<T>(
    work: impl Future<Output = Result<T, CommandError>>,
) -> Result<T, CommandError> {
    tokio::time::timeout(GIT_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| {
            Err(CommandError {
                message: format!(
                    "git did not finish reading this change within {} seconds",
                    GIT_TIMEOUT.as_secs()
                ),
            })
        })
}

fn git_error(error: &crewdeck_git::Error) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn merge_file(index: u32, file: &ChangedFile) -> MergeFile {
    MergeFile {
        index,
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        change: file.kind,
        note: note(file),
        binary: file.is_binary(),
        added: file.counts.as_ref().map_or(0, |counts| counts.added),
        removed: file.counts.as_ref().map_or(0, |counts| counts.removed),
        secret: file.has_secret_name(),
    }
}

fn note(file: &ChangedFile) -> Option<FileNote> {
    let mode = |version: &Option<FileVersion>| version.as_ref().map(|version| version.mode.clone());
    let (old, new) = (mode(&file.old), mode(&file.new));
    match (old.as_deref(), new.as_deref().or(old.as_deref())?) {
        (_, "120000") => Some(FileNote::SymbolicLink),
        (_, "160000") => Some(FileNote::Submodule),
        (Some("100755"), "100644") => Some(FileNote::NoLongerExecutable),
        (old, "100755") if old != Some("100755") => Some(FileNote::NowExecutable),
        _ => None,
    }
}
