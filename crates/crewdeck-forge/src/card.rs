use crewdeck_git::Git;
use crewdeck_store::PullRequestCardDetails;
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, CheckStanding, DecisionOption, PullRequestEnd,
    PullRequestNeed, TaskEvent, TaskEventKind, TaskPullRequest, unsettled_pull_request_merge,
};

use crate::ending::{Ended, Ending, EndingKind, TaskWork};
use crate::host::HostWords;
use crate::pr::{Problem, Refusal};
use crate::{
    CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID, Error, FINISH_OPTION_ID, MERGE_OPTION_ID,
    PullRequest, PullRequestState, TaskState,
};

const SHORT_HEAD_CHARS: usize = 12;
pub(crate) const UNKNOWN_BASE: &str = "unknown";
const CHECKS_GRACE_MS: i64 = 60_000;
const IGNORED_FILES_NOTICE: &str =
    "Ignored files are never copied to the kept ref; any in the task worktree are removed with it.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRequestRecord {
    pub(crate) url: String,
    pub(crate) head: String,
    pub(crate) task_head: String,
    pub(crate) number: u64,
    pub(crate) pushed_at_ms: i64,
}

impl PullRequestRecord {
    pub(crate) fn commit_for<'a>(&'a self, task_head: &'a str) -> &'a str {
        if task_head == self.task_head {
            &self.head
        } else {
            task_head
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FirstWork {
    pub(crate) head: String,
    pub(crate) into_second: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeCardRecord {
    pub(crate) url: String,
    pub(crate) head: String,
    pub(crate) base: Option<String>,
    pub(crate) base_head: Option<String>,
    pub(crate) checks: Option<Vec<String>>,
    pub(crate) task_head: Option<String>,
    pub(crate) ended: Option<PullRequestEnd>,
    pub(crate) need: Option<PullRequestNeed>,
}

pub(crate) struct CardDraft {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) shape: CardShape,
    pub(crate) details: PullRequestCardDetails,
    pub(crate) problem: Option<String>,
}

impl CardDraft {
    pub(crate) fn open(
        state: &TaskState,
        record: &PullRequestRecord,
        status: Result<&PullRequest, &Error>,
        work: &TaskWork,
        now_ms: i64,
    ) -> Self {
        let shown = latest_merge_card(&state.events).map(|(_, shown)| shown);
        let (head, base, checks) = match status {
            Ok(status) => (
                status.head.clone(),
                status.base.clone(),
                status.check_lines(),
            ),
            Err(_) => (
                record.head.clone(),
                shown
                    .as_ref()
                    .and_then(|card| card.base.clone())
                    .unwrap_or_else(|| UNKNOWN_BASE.to_owned()),
                shown
                    .filter(|card| card.head == record.head)
                    .and_then(|card| card.checks)
                    .unwrap_or_default(),
            ),
        };
        let problem = match status {
            Ok(status) => merge_problem(state, record, status, work, now_ms),
            Err(error) => Some(unread_problem(state, record, error)),
        };
        let need = match &problem {
            None => Some(PullRequestNeed::Merge),
            Some(problem) => problem.need,
        };
        let problem = problem.map(|problem| problem.text);
        let title = match &problem {
            None if state.is_on_second_target => {
                format!("Merge \"{}\" into {base}?", state.task.title)
            }
            None => format!("Merge \"{}\"?", state.task.title),
            Some(_) if state.is_on_second_target => {
                format!("Not ready to merge into {base}: {}", state.task.title)
            }
            Some(_) => format!("Not ready to merge: {}", state.task.title),
        };
        let review = state
            .review_html
            .as_deref()
            .filter(|_| head == record.head)
            .unwrap_or_default();
        let details = PullRequestCardDetails {
            url: record.url.clone(),
            head,
            base,
            base_head: None,
            checks,
            task_head: work.head.clone(),
            ended: None,
            need,
        };
        Self {
            title,
            body: body(
                state,
                record,
                &details,
                review,
                &work.checks.html(),
                problem.as_deref(),
            ),
            shape: shape(&if problem.is_none() {
                [(MERGE_OPTION_ID, "Merge"), (DISCARD_OPTION_ID, "Discard")]
            } else {
                [
                    (CHECK_AGAIN_OPTION_ID, "Check again"),
                    (DISCARD_OPTION_ID, "Discard"),
                ]
            }),
            details,
            problem,
        }
    }

    pub(crate) fn ended(
        state: &TaskState,
        ending: &Ending,
        ended: &Ended,
        work: &TaskWork,
    ) -> Self {
        let mut reason = ending.summary();
        if let Some(blocked) = &work.blocked {
            reason.push_str(&format!(
                " crewdeck cannot clean up the task on this computer yet: {blocked}."
            ));
        }
        let label = match (ending.kind, &work.blocked) {
            (EndingKind::Merged, Some(_)) => "Merged, but not cleaned up",
            _ => ending.label(),
        };
        let finish = (
            FINISH_OPTION_ID,
            if ending.kind == EndingKind::Merged {
                "Finish"
            } else {
                "Finish and keep the commits"
            },
        );
        let shape = if ended.end == PullRequestEnd::Closed {
            shape(&[(CHECK_AGAIN_OPTION_ID, "Check again"), finish])
        } else {
            shape(&[finish])
        };
        Self {
            title: format!("{label}: {}", state.task.title),
            body: ended_body(state, ending, &reason),
            shape,
            details: PullRequestCardDetails {
                url: ending.url.clone(),
                head: ending.head.clone(),
                base: ended.base.clone(),
                base_head: None,
                checks: Vec::new(),
                task_head: ending.task_head.clone(),
                ended: Some(ended.end),
                need: Some(match ended.end {
                    PullRequestEnd::Closed => PullRequestNeed::Closed,
                    PullRequestEnd::Merged => PullRequestNeed::Finish,
                }),
            },
            problem: Some(reason),
        }
    }

    pub(crate) fn matches(&self, open: &Card, shown: &MergeCardRecord) -> bool {
        open.title == self.title
            && open.body_html == self.body
            && open.shape == self.shape
            && shown.url == self.details.url
            && shown.head == self.details.head
            && shown.base.as_ref() == Some(&self.details.base)
            && shown.base_head == self.details.base_head
            && shown.checks.as_ref() == Some(&self.details.checks)
            && shown.task_head.as_ref() == Some(&self.details.task_head)
            && shown.ended == self.details.ended
            && shown.need == self.details.need
    }
}

fn unread_problem(state: &TaskState, record: &PullRequestRecord, error: &Error) -> Problem {
    let text = sentence(error);
    if unsettled_pull_request_merge(&state.events, &record.url, &record.head).is_some() {
        let unsettled = unsettled_reason(state, &record.url, &record.head);
        Problem::needs(PullRequestNeed::Attention, format!("{unsettled} {text}"))
    } else if error.needs_the_user() {
        Problem::needs(PullRequestNeed::Attention, text)
    } else {
        Problem::waiting(text)
    }
}

pub(crate) fn sentence(error: &Error) -> String {
    let text = error.to_string();
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

pub(crate) fn merge_problem(
    state: &TaskState,
    record: &PullRequestRecord,
    status: &PullRequest,
    work: &TaskWork,
    now_ms: i64,
) -> Option<Problem> {
    if status.head != record.head {
        if let Some(first) = &state.first_work
            && first.head == status.head
        {
            return Some(newer_work_problem(first, status, work));
        }
        return Some(Problem::needs(
            PullRequestNeed::Attention,
            format!(
                "The {} is now at commit {}, which did not come from this task's reviewed work. Someone else may have pushed to its branch.",
                state.words.request,
                short_head(&status.head)
            ),
        ));
    }
    if status.state == PullRequestState::Open
        && unsettled_pull_request_merge(&state.events, &record.url, &record.head).is_some()
    {
        return Some(Problem::needs(
            PullRequestNeed::Attention,
            unsettled_reason(state, &record.url, &record.head),
        ));
    }
    let just_pushed = now_ms - record.pushed_at_ms < CHECKS_GRACE_MS;
    status
        .refusal()
        .filter(|_| state.is_on_second_target)
        .map(|refusal| refused_by_host(refusal, status, work.stands_on_target))
        .or_else(|| status.problem())
        .map(|problem| Problem {
            need: problem
                .need
                .filter(|need| !(just_pushed && *need == PullRequestNeed::Attention)),
            ..problem
        })
        .or_else(|| {
            (state.project.care == CareLevel::Default && state.review_html.is_none()).then(|| {
                Problem::waiting(format!(
                    "Commit {} has no matching review yet.",
                    short_head(&record.head)
                ))
            })
        })
        .or_else(|| local_problem(state, record, work))
        .or_else(|| {
            (status.checks.is_empty() && just_pushed).then(|| {
                Problem::waiting(
                    "No checks are reported for this commit yet. crewdeck waits about a minute after a push for checks to start.",
                )
            })
        })
}

fn refused_by_host(
    refusal: Refusal,
    status: &PullRequest,
    stands_on_target: Option<bool>,
) -> Problem {
    let HostWords { host, request, .. } = status.words;
    let base = &status.base;
    let (need, reason) = match refusal {
        Refusal::Conflict => (
            PullRequestNeed::Conflict,
            format!("{host} says that this {request} conflicts with {base}."),
        ),
        Refusal::Behind => (
            PullRequestNeed::Attention,
            format!("{host} merges this {request} only from the newest commit of {base}."),
        ),
    };
    let next = match stands_on_target {
        Some(false) => format!(
            " crewdeck puts the finished work of this task on that newest commit, on a branch for {base} only, and checks it again. The task branch stays as it is, so do not update the branch on {host}. If that work conflicts there or needs a review, press Check again, and the assistant goes on."
        ),
        Some(true) => format!(
            " Its commit already stands on the newest commit of {base}, so crewdeck makes no new one. Look at the {request} on {host}."
        ),
        None => String::new(),
    };
    Problem::needs(need, format!("{reason}{next}"))
}

fn newer_work_problem(first: &FirstWork, status: &PullRequest, work: &TaskWork) -> Problem {
    let text = format!(
        "The task's newer work, commit {}, is in the {} now, but it is not ready for {} yet",
        short_head(&status.head),
        status.words.request,
        status.base
    );
    if work.head != status.head {
        return Problem::waiting(format!("{text}."));
    }
    Problem {
        text: match work.checks.hold_back_reason(&first.into_second) {
            Some(reason) => format!("{text}: {reason}."),
            None => format!("{text}."),
        },
        need: (work.checks.standing() == CheckStanding::Failed)
            .then_some(PullRequestNeed::FailedCheck),
    }
}

fn local_problem(
    state: &TaskState,
    record: &PullRequestRecord,
    work: &TaskWork,
) -> Option<Problem> {
    let held_back = work
        .checks
        .hold_back_reason(state.commit_for(record, &work.head));
    let need =
        (work.checks.standing() == CheckStanding::Failed).then_some(PullRequestNeed::FailedCheck);
    if work.head != record.task_head {
        let text = format!(
            "The task on this computer is now at commit {}, which is not in the {}.",
            short_head(&work.head),
            state.words.request
        );
        return Some(Problem {
            text: match held_back {
                Some(reason) => format!("{text} crewdeck does not push it yet: {reason}."),
                None => text,
            },
            need,
        });
    }
    let text = match (&work.blocked, held_back.as_ref().or(work.untested.as_ref())) {
        (Some(blocked), _) => format!("The work on this computer is not ready: {blocked}."),
        (None, Some(reason)) => format!("crewdeck does not merge this yet: {reason}."),
        (None, None) => return None,
    };
    Some(Problem { text, need })
}

pub(crate) fn unsettled_reason(state: &TaskState, url: &str, head: &str) -> String {
    let HostWords { host, request, .. } = state.words;
    let sent = unsettled_pull_request_merge(&state.events, url, head);
    let accepted = state.events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeAccepted { card_id, .. } if Some(*card_id) == sent
        )
    });
    let what = if accepted {
        format!("{host} accepted the merge but does not show the {request} as merged yet.")
    } else {
        format!("crewdeck asked {host} to merge this commit, but the answer was lost.")
    };
    format!(
        "{what} crewdeck will not send the merge again. Copy the {request}'s address into a browser to see its state; if it is still open there, you can merge it on {host}."
    )
}

fn shape(options: &[(&str, &str)]) -> CardShape {
    CardShape::Decision {
        options: options
            .iter()
            .map(|(id, label)| DecisionOption {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                recommended: *id == MERGE_OPTION_ID,
            })
            .collect(),
        answer: None,
        expired_at_ms: None,
    }
}

fn body(
    state: &TaskState,
    record: &PullRequestRecord,
    details: &PullRequestCardDetails,
    review: &str,
    own_checks: &str,
    problem: Option<&str>,
) -> String {
    let HostWords {
        host,
        request,
        request_title,
        number_mark,
        ..
    } = state.words;
    let lead = problem
        .map(|problem| format!("<p>{}</p>", escape_html(problem)))
        .unwrap_or_default();
    let checks = if !details.checks.is_empty() {
        let lines = details
            .checks
            .iter()
            .map(|check| format!("<li>{}</li>", escape_html(check)))
            .collect::<String>();
        format!("<p>Checks:</p><ul>{lines}</ul>")
    } else if problem.is_none() {
        "<p>This repository reported no checks for this commit.</p>".to_owned()
    } else {
        "<p>Checks: none reported</p>".to_owned()
    };
    let local = if details.head == record.commit_for(&details.task_head) {
        String::new()
    } else {
        format!(
            "<p>The task on this computer is at commit <code>{}</code>. Discard keeps it at <code>{}</code> without merging it.</p>",
            escape_html(&details.task_head),
            escape_html(&Git::kept_ref(state.task.id))
        )
    };
    let base = escape_html(&details.base);
    let choice = match (problem, state.is_on_second_target) {
        (None, false) => format!(
            "Merge squashes exactly this commit into <code>{base}</code> on {host}. Your own checkout is not changed; pull to get the merged work. After the merge, the task's worktree and branch on this computer are removed too. "
        ),
        (None, true) => format!(
            "Merge squashes exactly this commit into <code>{base}</code> on {host}. The task then goes to the tester and stays open; its first {request} is offered after the tester confirms. "
        ),
        (Some(_), _) => String::new(),
    };
    let left = if state.is_on_second_target {
        format!(
            "Both {request}s and their branches stay on {host}; close or delete them there if you do not want them."
        )
    } else {
        format!(
            "The {request} and its branch stay on {host}; close or delete them there if you do not want them."
        )
    };
    format!(
        "{lead}{review}<p>{request_title} {number_mark}{} into <code>{base}</code></p>{address}{checks}{own_checks}<p class=\"faint\">commit <code>{}</code></p>{local}<p>{choice}Discard removes the task's worktree and branch on this computer only. {left}</p><p>{IGNORED_FILES_NOTICE}</p>",
        record.number,
        escape_html(&details.head),
        address = state.words.address_html(&details.url),
    )
}

fn ended_body(state: &TaskState, ending: &Ending, reason: &str) -> String {
    let task_id = state.task.id;
    let HostWords { host, request, .. } = state.words;
    let reopen = if ending.kind == EndingKind::Closed {
        format!(" If you reopen it on {host}, crewdeck offers to merge it again.")
    } else {
        String::new()
    };
    format!(
        "<p>{}</p>{}<p>crewdeck does not open a second {request} for this task.{reopen}</p><p>The crewmate can go on until you choose. Finishing closes it, keeps the commits of <code>{}</code> at <code>{}</code>, and removes the task worktree and branch on this computer. Uncommitted changes are never removed. {IGNORED_FILES_NOTICE}</p>",
        escape_html(reason),
        state.words.address_html(&ending.url),
        escape_html(&Git::branch_name(task_id)),
        escape_html(&Git::kept_ref(task_id)),
    )
}

#[must_use]
pub fn address_html(url: &str) -> String {
    HostWords::of_request(url).address_html(url)
}

impl HostWords {
    fn address_html(self, url: &str) -> String {
        format!(
            "<p>{} address, to copy into a browser: <code>{}</code></p>",
            self.request_title,
            escape_html(url)
        )
    }
}

pub(crate) fn latest_pull_request(events: &[TaskEvent]) -> Option<PullRequestRecord> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened {
            url, head, number, ..
        } => Some(PullRequestRecord {
            url: url.clone(),
            head: head.clone(),
            task_head: head.clone(),
            number: *number,
            pushed_at_ms: event.at_ms,
        }),
        _ => None,
    })
}

pub(crate) fn first_work(
    events: &[TaskEvent],
    of_second: &[TaskEvent],
    requests: &[TaskPullRequest],
) -> Option<FirstWork> {
    let head = latest_pull_request(events)?.head;
    let shown = latest_pull_request(of_second)?.url;
    let target = &requests
        .iter()
        .find(|request| request.url.as_ref() == Some(&shown))?
        .target;
    let into_second = events
        .iter()
        .skip_while(|event| {
            !matches!(&event.kind, TaskEventKind::PullRequestOpened { head: opened, .. } if *opened == head)
        })
        .filter_map(|event| match &event.kind {
            TaskEventKind::ChecksStarted { base, head, .. } if base == target => Some(head),
            _ => None,
        })
        .last()
        .unwrap_or(&head)
        .clone();
    Some(FirstWork { head, into_second })
}

pub(crate) fn recorded_merge(events: &[TaskEvent]) -> Option<&str> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMerged { head, .. } => Some(head.as_str()),
        _ => None,
    })
}

fn merge_card_records(
    events: &[TaskEvent],
) -> impl Iterator<Item = (CardId, MergeCardRecord)> + '_ {
    events.iter().rev().filter_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted {
            card_id,
            url,
            head,
            base,
            base_head,
            checks,
            task_head,
            ended,
            need,
        } => Some((
            *card_id,
            MergeCardRecord {
                url: url.clone(),
                head: head.clone(),
                base: base.clone(),
                base_head: base_head.clone(),
                checks: checks.clone(),
                task_head: task_head.clone(),
                ended: *ended,
                need: *need,
            },
        )),
        _ => None,
    })
}

pub(crate) fn latest_merge_card(events: &[TaskEvent]) -> Option<(CardId, MergeCardRecord)> {
    merge_card_records(events).next()
}

#[must_use]
pub fn shown_target(events: &[TaskEvent]) -> Option<String> {
    latest_merge_card(events)
        .and_then(|(_, shown)| shown.base)
        .filter(|base| base != UNKNOWN_BASE)
}

pub(crate) fn shown_change_start(events: &[TaskEvent], base: &str, head: &str) -> Option<String> {
    latest_merge_card(events)
        .map(|(_, shown)| shown)
        .filter(|shown| shown.base.as_deref() == Some(base) && shown.head == head)
        .and_then(|shown| shown.base_head)
}

pub(crate) fn agreed_finish(events: &[TaskEvent], cards: &[Card]) -> Option<MergeCardRecord> {
    let (id, shown) = latest_merge_card(events)?;
    cards
        .iter()
        .any(|card| card.id == id && decision_answer(card) == Some(FINISH_OPTION_ID))
        .then_some(shown)
}

pub(crate) fn pressed_finish(state: &TaskState, ended: &Ended, task_head: &str) -> bool {
    agreed_finish(&state.events, &state.cards).is_some_and(|shown| {
        shown.ended == Some(ended.end)
            && shown.head == ended.head
            && shown.task_head.as_deref() == Some(task_head)
    })
}

pub(crate) fn pressed_merge(state: &TaskState, merged: &str) -> bool {
    let Some((id, shown)) = latest_merge_card(&state.events) else {
        return false;
    };
    let was_sent = state.events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeSent { card_id, .. } if *card_id == id
        )
    });
    was_sent && shown.head == merged && refusal_reason(&state.events, id).is_none()
}

pub(crate) fn was_discarded(events: &[TaskEvent], id: CardId) -> bool {
    events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::LocalDiscarded { card_id, .. } if *card_id == id
        )
    })
}

pub(crate) fn merge_card_record(events: &[TaskEvent], card_id: CardId) -> Option<MergeCardRecord> {
    merge_card_records(events)
        .find(|(id, _)| *id == card_id)
        .map(|(_, record)| record)
}

pub(crate) fn open_merge_card(
    events: &[TaskEvent],
    cards: &[Card],
) -> Option<(Card, MergeCardRecord)> {
    merge_card_records(events).find_map(|(id, record)| {
        cards
            .iter()
            .find(|card| card.id == id && is_open(card))
            .map(|card| (card.clone(), record))
    })
}

pub(crate) fn answer_in_progress(events: &[TaskEvent], cards: &[Card]) -> Option<Card> {
    let (id, _) = latest_merge_card(events)?;
    let card = cards.iter().find(|card| card.id == id)?;
    let waiting = match decision_answer(card)? {
        MERGE_OPTION_ID => !events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::PullRequestMergeSent { card_id, .. }
                | TaskEventKind::PullRequestMergeRefused { card_id, .. }
                    if *card_id == id
            )
        }),
        DISCARD_OPTION_ID => !events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::LocalMergeRefused { card_id, .. } if *card_id == id
            )
        }),
        _ => false,
    };
    waiting.then(|| card.clone())
}

pub(crate) fn unfinished_discard(events: &[TaskEvent], cards: &[Card]) -> Option<CardId> {
    answer_in_progress(events, cards)
        .filter(|card| decision_answer(card) == Some(DISCARD_OPTION_ID))
        .map(|card| card.id)
}

pub(crate) fn refusal_reason(events: &[TaskEvent], id: CardId) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeRefused {
            card_id, reason, ..
        } if *card_id == id => Some(reason.clone()),
        _ => None,
    })
}

pub(crate) fn has_merged(events: &[TaskEvent], url: &str, head: &str) -> bool {
    events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::PullRequestMerged { url: merged, head: merged_head }
                if merged == url && merged_head == head
        )
    })
}

pub(crate) fn is_open(card: &Card) -> bool {
    matches!(
        &card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: None,
            ..
        }
    )
}

pub(crate) fn decision_answer(card: &Card) -> Option<&str> {
    match &card.shape {
        CardShape::Decision { answer, .. } => answer.as_deref(),
        CardShape::Note => None,
    }
}

pub(crate) fn short_head(head: &str) -> String {
    head.chars().take(SHORT_HEAD_CHARS).collect()
}

pub(crate) fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}
