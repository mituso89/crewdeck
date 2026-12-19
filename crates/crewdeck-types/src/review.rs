use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentSessionId, TaskEvent, TaskEventKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewVerdict {
    LooksGood,
    NeedsChanges,
}

impl ReviewVerdict {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LooksGood => "looksGood",
            Self::NeedsChanges => "needsChanges",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFinding {
    pub file: String,
    pub line: Option<u32>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    pub head: String,
    pub base: String,
    pub builder_model: String,
    pub reviewer_model: String,
    pub same_model: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub head: String,
    pub verdict: ReviewVerdict,
    pub reviewer_model: String,
    pub same_model: bool,
    pub summary: String,
    pub findings: Vec<ReviewFinding>,
}

impl Review {
    #[must_use]
    pub fn summary_line(&self) -> String {
        let verdict = match self.verdict {
            ReviewVerdict::LooksGood => "looks good".to_owned(),
            ReviewVerdict::NeedsChanges => {
                let count = self.findings.len();
                let noun = if count == 1 { "finding" } else { "findings" };
                format!("needs changes ({count} {noun})")
            }
        };
        let head: String = self.head.chars().take(12).collect();
        let mut line = format!("Review: {verdict} · {} · head {head}", self.reviewer_model);
        if self.same_model {
            line.push_str(" (same model as the builder)");
        }
        line
    }
}

pub fn latest_review(events: &[TaskEvent]) -> Option<(AgentSessionId, &Review)> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::Reviewed { session_id, review } => Some((*session_id, review)),
        _ => None,
    })
}

pub fn latest_review_request(events: &[TaskEvent]) -> Option<(AgentSessionId, &ReviewRequest)> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::ReviewRequested {
            session_id,
            request,
        } => Some((*session_id, request)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Review, ReviewFinding, ReviewRequest, ReviewVerdict, latest_review, latest_review_request,
    };
    use crate::{AgentSessionId, TaskEvent, TaskEventKind, TaskId};

    fn event(seq: i64, kind: TaskEventKind) -> TaskEvent {
        TaskEvent {
            seq,
            task_id: TaskId::new(),
            at_ms: seq,
            kind,
        }
    }

    fn review(head: &str, verdict: ReviewVerdict, findings: usize) -> Review {
        Review {
            head: head.to_owned(),
            verdict,
            reviewer_model: "opus".to_owned(),
            same_model: false,
            summary: "summary".to_owned(),
            findings: (0..findings)
                .map(|index| ReviewFinding {
                    file: format!("file{index}.rs"),
                    line: Some(1),
                    note: "note".to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn summary_line_states_the_verdict_model_and_short_head() {
        let review = review("1234567890abcdef", ReviewVerdict::LooksGood, 0);
        assert_eq!(
            review.summary_line(),
            "Review: looks good · opus · head 1234567890ab"
        );
    }

    #[test]
    fn summary_line_counts_findings() {
        let one = review("1234567890abcdef", ReviewVerdict::NeedsChanges, 1);
        assert_eq!(
            one.summary_line(),
            "Review: needs changes (1 finding) · opus · head 1234567890ab"
        );
        let two = review("1234567890abcdef", ReviewVerdict::NeedsChanges, 2);
        assert_eq!(
            two.summary_line(),
            "Review: needs changes (2 findings) · opus · head 1234567890ab"
        );
    }

    #[test]
    fn summary_line_discloses_the_same_model() {
        let mut review = review("1234567890abcdef", ReviewVerdict::LooksGood, 0);
        review.same_model = true;
        assert_eq!(
            review.summary_line(),
            "Review: looks good · opus · head 1234567890ab (same model as the builder)"
        );
    }

    #[test]
    fn latest_review_and_request_follow_sequence_order() {
        let first = AgentSessionId::new();
        let second = AgentSessionId::new();
        let first_review = review("aaaaaaaaaaaaaaaaaaaa", ReviewVerdict::LooksGood, 0);
        let second_review = review("bbbbbbbbbbbbbbbbbbbb", ReviewVerdict::NeedsChanges, 1);
        let events = vec![
            event(
                1,
                TaskEventKind::Reviewed {
                    session_id: first,
                    review: first_review,
                },
            ),
            event(
                2,
                TaskEventKind::ReviewRequested {
                    session_id: first,
                    request: ReviewRequest {
                        head: "head".to_owned(),
                        base: "base".to_owned(),
                        builder_model: "swe".to_owned(),
                        reviewer_model: "opus".to_owned(),
                        same_model: false,
                    },
                },
            ),
            event(
                3,
                TaskEventKind::Reviewed {
                    session_id: second,
                    review: second_review.clone(),
                },
            ),
        ];
        let (session_id, found) = latest_review(&events).unwrap();
        assert_eq!(session_id, second);
        assert_eq!(found, &second_review);
        let (session_id, request) = latest_review_request(&events).unwrap();
        assert_eq!(session_id, first);
        assert_eq!(request.head, "head");
    }
}
