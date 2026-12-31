use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Card, CardId, ProjectId, TaskEvent, TaskEventKind, UnknownVariant};

pub const TESTER_CONFIRMED_OPTION: &str = "tester-confirmed";
pub const TESTER_PROBLEM_OPTION: &str = "tester-problem";
pub const OPEN_FOR_TESTER_OPTION: &str = "open-for-tester";
pub const WITHOUT_TESTER_OPTION: &str = "without-tester";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecondTarget {
    pub project_id: ProjectId,
    pub branch: String,
    pub first_draft: bool,
    pub first_label: Option<String>,
    pub first_assignee: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPullRequest {
    pub target: String,
    pub branch: String,
    pub head: String,
    pub task_head: String,
    pub draft: bool,
    pub url: Option<String>,
    pub state: TaskPullRequestState,
    pub tester_card_id: Option<CardId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskPullRequestState {
    Open,
    Merged,
    Closed,
}

impl TaskPullRequestState {
    pub const ALL: [Self; 3] = [Self::Open, Self::Merged, Self::Closed];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }
}

impl fmt::Display for TaskPullRequestState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskPullRequestState {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

impl TaskEventKind {
    #[must_use]
    pub fn on_any_target(&self) -> &Self {
        match self {
            Self::OnSecondTarget { step } => step,
            kind => kind,
        }
    }

    fn is_pull_request_step(&self) -> bool {
        matches!(
            self,
            Self::PullRequestOpened { .. }
                | Self::PullRequestMergeCardPosted { .. }
                | Self::PullRequestMergeSent { .. }
                | Self::PullRequestMerged { .. }
                | Self::PullRequestMergeAccepted { .. }
                | Self::PullRequestMergeDropped { .. }
                | Self::PullRequestMergeRefused { .. }
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UntestedCard<'a> {
    pub card: &'a Card,
    pub target: &'a str,
    pub head: &'a str,
}

pub fn untested_cards<'a>(
    events: &'a [TaskEvent],
    cards: &'a [Card],
) -> impl Iterator<Item = UntestedCard<'a>> {
    events.iter().rev().filter_map(|event| match &event.kind {
        TaskEventKind::UntestedWorkCardPosted {
            card_id,
            target,
            head,
        } => cards
            .iter()
            .find(|card| card.id == *card_id)
            .map(|card| UntestedCard { card, target, head }),
        _ => None,
    })
}

#[must_use]
pub fn first_target<'a>(events: &[TaskEvent], requests: &'a [TaskPullRequest]) -> Option<&'a str> {
    let first = events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened { url, .. } => Some(url),
        _ => None,
    })?;
    requests
        .iter()
        .find(|request| request.url.as_ref() == Some(first))
        .map(|request| request.target.as_str())
}

#[must_use]
pub fn second_target_events(events: &[TaskEvent]) -> Vec<TaskEvent> {
    let opened = |event: &TaskEvent| match &event.kind {
        TaskEventKind::OnSecondTarget { step } => match step.as_ref() {
            TaskEventKind::PullRequestOpened { url, .. } => Some(url.clone()),
            _ => None,
        },
        _ => None,
    };
    let latest = events.iter().rev().find_map(opened);
    let start = events
        .iter()
        .find(|event| latest.is_some() && opened(event) == latest)
        .map_or(i64::MAX, |event| event.seq);
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::OnSecondTarget { step } => (event.seq >= start).then(|| TaskEvent {
                kind: step.as_ref().clone(),
                ..event.clone()
            }),
            kind if kind.is_pull_request_step() => None,
            _ => Some(event.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: TaskEventKind) -> TaskEvent {
        TaskEvent {
            seq,
            task_id: None,
            at_ms: seq,
            kind,
            combined_review: false,
        }
    }

    fn opened(url: &str) -> TaskEventKind {
        TaskEventKind::PullRequestOpened {
            url: url.to_owned(),
            head: "a".to_owned(),
            number: 1,
            branch: "b".to_owned(),
        }
    }

    fn merged(url: &str) -> TaskEventKind {
        TaskEventKind::PullRequestMerged {
            url: url.to_owned(),
            head: "a".to_owned(),
        }
    }

    fn second(step: TaskEventKind) -> TaskEventKind {
        TaskEventKind::OnSecondTarget {
            step: Box::new(step),
        }
    }

    #[test]
    fn the_second_target_sees_only_its_latest_pull_request_and_the_shared_events() {
        let note = TaskEventKind::Created {
            title: "t".to_owned(),
        };
        let events = [
            note.clone(),
            opened("first"),
            second(opened("round one")),
            second(merged("round one")),
            second(opened("round two")),
            second(opened("round two")),
            merged("first"),
        ];
        let events = (1..).zip(events).map(|(seq, kind)| event(seq, kind));

        let seen = second_target_events(&events.collect::<Vec<_>>());

        assert_eq!(
            seen.into_iter()
                .map(|event| (event.seq, event.kind))
                .collect::<Vec<_>>(),
            [
                (1, note),
                (5, opened("round two")),
                (6, opened("round two"))
            ]
        );
    }

    #[test]
    fn a_step_on_the_second_target_keeps_its_wire_form() {
        let kind = second(merged("u"));
        let text = serde_json::to_value(&kind).unwrap();
        assert_eq!(
            text,
            serde_json::json!({
                "type": "onSecondTarget",
                "step": { "type": "pullRequestMerged", "url": "u", "head": "a" }
            })
        );
        assert_eq!(serde_json::from_value::<TaskEventKind>(text).unwrap(), kind);
        assert_eq!(kind.on_any_target(), &merged("u"));
    }

    #[test]
    fn the_state_string_form_matches_serde() {
        for state in TaskPullRequestState::ALL {
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
            assert_eq!(state.as_str().parse::<TaskPullRequestState>(), Ok(state));
        }
        assert!("gone".parse::<TaskPullRequestState>().is_err());
    }
}
