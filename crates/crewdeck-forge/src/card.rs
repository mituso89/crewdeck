use crewdeck_store::PullRequestCardDetails;
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, DecisionOption, TaskEvent, TaskEventKind,
    unsettled_pull_request_merge,
};

use crate::{
    CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID, Error, MERGE_OPTION_ID, PullRequest,
    PullRequestState, TaskState,
};

const SHORT_HEAD_CHARS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRequestRecord {
    pub(crate) url: String,
    pub(crate) head: String,
    pub(crate) number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeCardRecord {
    pub(crate) url: String,
    pub(crate) head: String,
    pub(crate) base: Option<String>,
    pub(crate) checks: Option<Vec<String>>,
}

pub(crate) struct CardDraft {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) shape: CardShape,
    pub(crate) details: PullRequestCardDetails,
    pub(crate) problem: Option<String>,
}

impl CardDraft {
    pub(crate) fn new(
        state: &TaskState,
        record: &PullRequestRecord,
        status: Result<&PullRequest, &Error>,
    ) -> Self {
        let shown = latest_merge_card(&state.events);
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
                    .unwrap_or_else(|| "unknown".to_owned()),
                shown.and_then(|card| card.checks).unwrap_or_default(),
            ),
        };
        let problem = match status {
            Ok(status) => status_problem(state, record, status),
            Err(error) => Some(unread_problem(state, record, error)),
        };
        let title = match &problem {
            None => format!("Merge \"{}\"?", state.task.title),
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
            checks,
        };
        Self {
            title,
            body: body(record.number, &details, review, problem.as_deref()),
            shape: shape(problem.is_none()),
            details,
            problem,
        }
    }

    pub(crate) fn matches(&self, open: &Card, shown: &MergeCardRecord) -> bool {
        open.title == self.title
            && open.body_html == self.body
            && open.shape == self.shape
            && shown.url == self.details.url
            && shown.head == self.details.head
            && shown.base.as_ref() == Some(&self.details.base)
            && shown.checks.as_ref() == Some(&self.details.checks)
    }
}

fn unread_problem(state: &TaskState, record: &PullRequestRecord, error: &Error) -> String {
    let error = sentence(error);
    if unsettled_pull_request_merge(&state.events, &record.url, &record.head).is_some() {
        let unsettled = unsettled_reason(&state.events, &record.url, &record.head);
        format!("{unsettled} {error}")
    } else {
        error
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

fn status_problem(
    state: &TaskState,
    record: &PullRequestRecord,
    status: &PullRequest,
) -> Option<String> {
    if status.head != record.head {
        let actual = short_head(&status.head);
        return Some(if status.state == PullRequestState::Merged {
            format!(
                "The pull request was merged on GitHub at commit {actual}, which is not this task's reviewed commit."
            )
        } else {
            format!(
                "The pull request is now at commit {actual}, which did not come from this task's reviewed work. Someone else may have pushed to its branch."
            )
        });
    }
    if status.state == PullRequestState::Open
        && unsettled_pull_request_merge(&state.events, &record.url, &record.head).is_some()
    {
        return Some(unsettled_reason(&state.events, &record.url, &record.head));
    }
    status.readiness_problem().or_else(|| {
        (state.project.care == CareLevel::Default && state.review_html.is_none()).then(|| {
            format!(
                "Commit {} has no matching review yet.",
                short_head(&record.head)
            )
        })
    })
}

pub(crate) fn unsettled_reason(events: &[TaskEvent], url: &str, head: &str) -> String {
    let accepted = events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeAccepted { url: accepted, head: accepted_head, .. }
                if accepted == url && accepted_head == head
        )
    });
    let what = if accepted {
        "GitHub accepted the merge but does not show the pull request as merged yet."
    } else {
        "crewdeck asked GitHub to merge this commit, but the answer was lost."
    };
    format!(
        "{what} crewdeck will not send the merge again. Copy the pull request's address into a browser to see its state; if it is still open there, you can merge it on GitHub."
    )
}

fn shape(ready: bool) -> CardShape {
    let first = if ready {
        DecisionOption {
            id: MERGE_OPTION_ID.to_owned(),
            label: "Merge".to_owned(),
            recommended: true,
        }
    } else {
        DecisionOption {
            id: CHECK_AGAIN_OPTION_ID.to_owned(),
            label: "Check again".to_owned(),
            recommended: false,
        }
    };
    CardShape::Decision {
        options: vec![
            first,
            DecisionOption {
                id: DISCARD_OPTION_ID.to_owned(),
                label: "Discard".to_owned(),
                recommended: false,
            },
        ],
        answer: None,
        expired_at_ms: None,
    }
}

fn body(
    number: u64,
    details: &PullRequestCardDetails,
    review: &str,
    problem: Option<&str>,
) -> String {
    let lead = problem
        .map(|problem| format!("<p>{}</p>", escape_html(problem)))
        .unwrap_or_default();
    let checks = if details.checks.is_empty() {
        "<li>No checks reported</li>".to_owned()
    } else {
        details
            .checks
            .iter()
            .map(|check| format!("<li>{}</li>", escape_html(check)))
            .collect::<String>()
    };
    let base = escape_html(&details.base);
    let choice = if problem.is_none() {
        format!(
            "Merge squashes exactly this commit into <code>{base}</code> on GitHub. Your own checkout is not changed; pull to get the merged work. "
        )
    } else {
        String::new()
    };
    format!(
        "{lead}{review}<p>Pull request #{number} into <code>{base}</code></p>{address}<p>Checks:</p><ul>{checks}</ul><p class=\"faint\">commit <code>{}</code></p><p>{choice}Discard removes the task's worktree and branch on this computer only. The pull request and its branch stay on GitHub; close or delete them there if you do not want them.</p>",
        escape_html(&details.head),
        address = address_html(&details.url),
    )
}

#[must_use]
pub fn address_html(url: &str) -> String {
    format!(
        "<p>Pull request address, to copy into a browser: <code>{}</code></p>",
        escape_html(url)
    )
}

pub(crate) fn latest_pull_request(events: &[TaskEvent]) -> Option<PullRequestRecord> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened {
            url, head, number, ..
        } => Some(PullRequestRecord {
            url: url.clone(),
            head: head.clone(),
            number: *number,
        }),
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
            checks,
        } => Some((
            *card_id,
            MergeCardRecord {
                url: url.clone(),
                head: head.clone(),
                base: base.clone(),
                checks: checks.clone(),
            },
        )),
        _ => None,
    })
}

fn latest_merge_card(events: &[TaskEvent]) -> Option<MergeCardRecord> {
    merge_card_records(events).next().map(|(_, record)| record)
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
    let (id, _) = merge_card_records(events).next()?;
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

fn is_open(card: &Card) -> bool {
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

fn escape_html(text: &str) -> String {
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
