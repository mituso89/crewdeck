use std::collections::HashSet;

use crewdeck_store::Reader;
use crewdeck_types::{
    AgentSessionId, Card, CardId, CardShape, HookEvent, HookMessage, HookResult,
    MERGE_REQUEST_CLOSED_REASON, MERGE_REQUEST_MERGED_REASON, PULL_REQUEST_CLOSED_REASON,
    PULL_REQUEST_MERGED_REASON, Project, PullRequestNeed, SessionRole, SessionState, Task,
    TaskEvent, TaskEventKind, TaskId, TaskState,
};

use crate::{Folders, Result, Subject};

const FAILED_CHECK_END: &str = ": failed";

pub(crate) struct Story {
    pub(crate) project: Project,
    task: Task,
    events: Vec<TaskEvent>,
    cards: Vec<Card>,
    builders: Vec<AgentSessionId>,
}

enum Happening<'a> {
    Started,
    Waiting {
        card: &'a Card,
        url: Option<&'a str>,
    },
    PullRequestOpened {
        url: &'a str,
    },
    CheckFailed {
        checks: Vec<&'a str>,
        url: Option<&'a str>,
    },
    Finished {
        result: HookResult,
        url: Option<&'a str>,
    },
    Stopped,
}

impl Happening<'_> {
    fn event(&self) -> HookEvent {
        match self {
            Self::Started => HookEvent::TaskStarted,
            Self::Waiting { .. } => HookEvent::CardWaiting,
            Self::PullRequestOpened { .. } => HookEvent::PullRequestOpened,
            Self::CheckFailed { .. } => HookEvent::CheckFailed,
            Self::Finished { .. } => HookEvent::TaskFinished,
            Self::Stopped => HookEvent::CrewmateStopped,
        }
    }
}

struct MergeCard<'a> {
    url: &'a str,
    head: &'a str,
    checks: &'a [String],
    need: Option<PullRequestNeed>,
}

fn merge_card(event: &TaskEvent) -> Option<(CardId, MergeCard<'_>)> {
    match event.kind.on_any_target() {
        TaskEventKind::PullRequestMergeCardPosted {
            card_id,
            url,
            head,
            checks,
            need,
            ..
        } => Some((
            *card_id,
            MergeCard {
                url,
                head,
                checks: checks.as_deref().unwrap_or_default(),
                need: *need,
            },
        )),
        _ => None,
    }
}

impl Story {
    pub(crate) fn read(reader: &Reader, task_id: TaskId) -> crewdeck_store::Result<Option<Self>> {
        let Some(task) = reader.task(task_id)? else {
            return Ok(None);
        };
        let Some(project) = reader.project(task.project_id)? else {
            return Ok(None);
        };
        let builders = reader
            .sessions(task_id)?
            .into_iter()
            .filter(|session| session.role == SessionRole::Builder)
            .map(|session| session.id)
            .collect();
        Ok(Some(Self {
            events: reader.events(task_id)?,
            cards: reader.cards(task_id)?,
            project,
            task,
            builders,
        }))
    }

    pub(crate) fn hook_events(&self, seq: i64) -> Vec<HookEvent> {
        self.happenings(seq).iter().map(Happening::event).collect()
    }

    pub(crate) fn message(
        &self,
        seq: i64,
        event: HookEvent,
        folders: &Folders,
    ) -> Result<Option<HookMessage>> {
        let Some(at_ms) = self.at(seq).map(|index| self.events[index].at_ms) else {
            return Ok(None);
        };
        let Some(happening) = self
            .happenings(seq)
            .into_iter()
            .find(|happening| happening.event() == event)
        else {
            return Ok(None);
        };
        let subject = Subject::new(&self.project, &self.task, folders.names(), at_ms)?;
        Ok(Some(match happening {
            Happening::Started => subject.task_started(),
            Happening::Waiting { card, url } => subject.card_waiting(card, url)?,
            Happening::PullRequestOpened { url } => subject.pull_request_opened(url)?,
            Happening::CheckFailed { checks, url } => subject.check_failed(&checks, url)?,
            Happening::Finished { result, url } => subject.task_finished(result, url)?,
            Happening::Stopped => subject.crewmate_stopped(),
        }))
    }

    fn at(&self, seq: i64) -> Option<usize> {
        self.events.iter().position(|event| event.seq == seq)
    }

    fn happenings(&self, seq: i64) -> Vec<Happening<'_>> {
        let Some(index) = self.at(seq) else {
            return Vec::new();
        };
        let (before, rest) = self.events.split_at(index);
        let happening = match self.events[index].kind.on_any_target() {
            TaskEventKind::SessionRecorded { session_id } if self.builders.contains(session_id) => {
                let known = before.iter().any(|event| {
                    matches!(&event.kind, TaskEventKind::SessionRecorded { session_id: old } if old == session_id)
                });
                (!known).then_some(Happening::Started)
            }
            TaskEventKind::CardEmitted { card_id } => self.waiting(*card_id, before, rest),
            TaskEventKind::PullRequestMergeCardPosted { .. } => {
                failed_on_pull_request(&self.events[index], before)
            }
            TaskEventKind::ChecksEnded { head, failed, .. }
                if !self.events[index].combined_review =>
            {
                failed_required(head, failed, before)
            }
            TaskEventKind::PullRequestOpened { url, .. } => {
                let known = before.iter().any(|event| {
                    matches!(event.kind.on_any_target(), TaskEventKind::PullRequestOpened { url: old, .. } if old == url)
                });
                (!known).then_some(Happening::PullRequestOpened { url })
            }
            TaskEventKind::StateChanged { to, reason, .. } => {
                result(*to, reason.as_deref(), before).map(|result| Happening::Finished {
                    result,
                    url: opened_url(before),
                })
            }
            TaskEventKind::SessionStateChanged {
                session_id,
                to: SessionState::Dead,
                ..
            } if self.builders.contains(session_id) => Some(Happening::Stopped),
            _ => None,
        };
        happening.into_iter().collect()
    }

    fn waiting<'a>(
        &'a self,
        card_id: CardId,
        before: &[TaskEvent],
        rest: &'a [TaskEvent],
    ) -> Option<Happening<'a>> {
        let card = self.cards.iter().find(|card| card.id == card_id)?;
        if !matches!(card.shape, CardShape::Decision { .. }) {
            return None;
        }
        let shown = rest
            .iter()
            .filter_map(merge_card)
            .find(|(shown_on, _)| *shown_on == card_id)
            .map(|(_, shown)| shown);
        match shown {
            None => Some(Happening::Waiting { card, url: None }),
            Some(shown) => is_new_need(&shown, before).then_some(Happening::Waiting {
                card,
                url: Some(shown.url),
            }),
        }
    }
}

fn is_new_need(shown: &MergeCard<'_>, before: &[TaskEvent]) -> bool {
    if shown.need.is_none() {
        return false;
    }
    before
        .iter()
        .rev()
        .filter_map(merge_card)
        .map(|(_, last)| last)
        .find(|last| last.need.is_some() && last.url == shown.url)
        .is_none_or(|last| last.need != shown.need || last.head != shown.head)
}

fn failed_checks(checks: &[String]) -> impl Iterator<Item = &str> {
    checks
        .iter()
        .filter_map(|line| line.strip_suffix(FAILED_CHECK_END))
}

fn new_failures<'a>(
    failed: impl Iterator<Item = &'a str>,
    told: impl Iterator<Item = &'a str>,
) -> Option<Vec<&'a str>> {
    let told = told.collect::<HashSet<_>>();
    let mut failed = failed
        .filter(|check| !told.contains(check))
        .collect::<Vec<_>>();
    failed.dedup();
    (!failed.is_empty()).then_some(failed)
}

fn failed_on_pull_request<'a>(
    event: &'a TaskEvent,
    before: &'a [TaskEvent],
) -> Option<Happening<'a>> {
    let (_, shown) = merge_card(event)?;
    let told = before
        .iter()
        .filter_map(merge_card)
        .filter(|(_, old)| old.head == shown.head)
        .flat_map(|(_, old)| failed_checks(old.checks));
    new_failures(failed_checks(shown.checks), told).map(|checks| Happening::CheckFailed {
        checks,
        url: Some(shown.url),
    })
}

fn failed_required<'a>(
    head: &str,
    failed: &'a [String],
    before: &'a [TaskEvent],
) -> Option<Happening<'a>> {
    let told = before
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::ChecksEnded {
                head: old, failed, ..
            } if old == head => Some(failed),
            _ => None,
        })
        .flatten()
        .map(String::as_str);
    new_failures(failed.iter().map(String::as_str), told).map(|checks| Happening::CheckFailed {
        checks,
        url: opened_url(before),
    })
}

fn opened_url(before: &[TaskEvent]) -> Option<&str> {
    before.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened { url, .. } => Some(url.as_str()),
        _ => None,
    })
}

fn result(to: TaskState, reason: Option<&str>, before: &[TaskEvent]) -> Option<HookResult> {
    match to {
        TaskState::Queued | TaskState::Running | TaskState::Waiting => return None,
        TaskState::Failed => return Some(HookResult::Failed),
        TaskState::Cancelled => return Some(HookResult::Cancelled),
        TaskState::Done => {}
    }
    if opened_url(before).is_some() {
        match reason {
            Some(PULL_REQUEST_CLOSED_REASON | MERGE_REQUEST_CLOSED_REASON) => {
                return Some(HookResult::Closed);
            }
            Some(PULL_REQUEST_MERGED_REASON | MERGE_REQUEST_MERGED_REASON) => {
                return Some(HookResult::Merged);
            }
            _ => {}
        }
    }
    let ended_by = before.iter().rev().find_map(|event| match event.kind {
        TaskEventKind::LocalMerged { .. } => Some(HookResult::Landed),
        TaskEventKind::LocalDiscarded { .. } => Some(HookResult::Discarded),
        TaskEventKind::MovedAway { .. } => Some(HookResult::Moved),
        _ => None,
    });
    Some(ended_by.unwrap_or(HookResult::Done))
}
