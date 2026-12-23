use std::collections::HashMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentKind, AgentSession, AgentSessionId, SessionRole, SessionState, TaskEvent, TaskEventKind,
    WorkerLocation,
};

const UNKNOWN_BUILDER_MODEL_NOTE: &str =
    "builder model unknown (cloud), different model not proven";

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
    pub builder_model: Option<String>,
    pub reviewer_model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub head: String,
    pub verdict: ReviewVerdict,
    pub reviewer_model: String,
    pub summary: String,
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub builder_model_unknown: bool,
}

impl Review {
    #[must_use]
    pub fn summary_line(&self, reviewer_agent: AgentKind) -> String {
        let count = self.findings.len();
        let noun = if count == 1 { "finding" } else { "findings" };
        let verdict = match self.verdict {
            ReviewVerdict::LooksGood if count == 0 => "looks good".to_owned(),
            ReviewVerdict::LooksGood => format!("looks good ({count} {noun})"),
            ReviewVerdict::NeedsChanges => format!("needs changes ({count} {noun})"),
        };
        let head: String = self.head.chars().take(12).collect();
        let line = format!(
            "Review: {verdict} · {} on {} · head {head}",
            self.reviewer_model,
            reviewer_agent.title()
        );
        if self.builder_model_unknown {
            format!("{line} · {UNKNOWN_BUILDER_MODEL_NOTE}")
        } else {
            line
        }
    }

    #[must_use]
    pub fn summary_html(&self, reviewer_agent: AgentKind) -> String {
        format!("<p>{}</p>", escape_html(&self.summary_line(reviewer_agent)))
    }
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

pub fn latest_review<'a>(
    events: &'a [TaskEvent],
    sessions: &'a [AgentSession],
) -> Option<(&'a AgentSession, &'a Review)> {
    let (session_id, review) = events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::Reviewed { session_id, review } => Some((*session_id, review)),
        _ => None,
    })?;
    let reviewer = sessions.iter().find(|session| session.id == session_id)?;
    Some((reviewer, review))
}

#[must_use]
pub fn latest_review_at<'a>(
    events: &'a [TaskEvent],
    head: &str,
) -> Option<(AgentSessionId, &'a Review)> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::Reviewed { session_id, review } if review.head == head => {
            Some((*session_id, review))
        }
        _ => None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuilderModel<'a> {
    Known(&'a str),
    UnknownInCloud,
}

impl<'a> BuilderModel<'a> {
    #[must_use]
    pub fn known(self) -> Option<&'a str> {
        match self {
            Self::Known(model) => Some(model),
            Self::UnknownInCloud => None,
        }
    }
}

pub fn builder_session(sessions: &[AgentSession]) -> Option<&AgentSession> {
    sessions
        .iter()
        .rev()
        .find(|session| {
            session.role == SessionRole::Builder
                && matches!(session.state, SessionState::Active | SessionState::Dead)
        })
        .or_else(|| {
            sessions
                .iter()
                .rev()
                .find(|session| session.role == SessionRole::Builder)
        })
}

#[must_use]
pub fn reviewer_agent_for_builder(builder: AgentKind) -> AgentKind {
    match builder {
        AgentKind::Claude | AgentKind::Codex => AgentKind::Devin,
        AgentKind::Devin => builder,
    }
}

pub fn builder_model_identity<'a>(
    sessions: &[AgentSession],
    model_identities: &'a HashMap<AgentSessionId, String>,
) -> Option<BuilderModel<'a>> {
    let builder = builder_session(sessions)?;
    match model_identities.get(&builder.id) {
        Some(model) => Some(BuilderModel::Known(model)),
        None if builder.worker_location == WorkerLocation::Cloud => {
            Some(BuilderModel::UnknownInCloud)
        }
        None => None,
    }
}

pub fn verified_review_at<'a>(
    events: &'a [TaskEvent],
    sessions: &'a [AgentSession],
    model_identities: &HashMap<AgentSessionId, String>,
    head: &str,
) -> Option<(&'a AgentSession, &'a Review)> {
    let (reviewer_id, review) = latest_review_at(events, head)?;
    let reviewer = sessions.iter().find(|session| session.id == reviewer_id)?;
    if reviewer.role != SessionRole::Reviewer {
        return None;
    }
    let builder = builder_session(sessions)?;
    if reviewer.agent != reviewer_agent_for_builder(builder.agent) {
        return None;
    }
    let reviewer_model = model_identities.get(&reviewer_id)?;
    if reviewer_model != &review.reviewer_model {
        return None;
    }
    let builder_model = builder_model_identity(sessions, model_identities)?;
    (Some(reviewer_model.as_str()) != builder_model.known()).then_some((reviewer, review))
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
        Review, ReviewFinding, ReviewRequest, ReviewVerdict, latest_review, latest_review_at,
        latest_review_request, reviewer_agent_for_builder, verified_review_at,
    };
    use crate::{
        AgentKind, AgentSession, AgentSessionId, SessionRole, SessionState, TaskEvent,
        TaskEventKind, TaskId,
    };

    fn event(seq: i64, kind: TaskEventKind) -> TaskEvent {
        TaskEvent {
            seq,
            task_id: Some(TaskId::new()),
            at_ms: seq,
            kind,
        }
    }

    fn review(head: &str, verdict: ReviewVerdict, findings: usize) -> Review {
        Review {
            head: head.to_owned(),
            verdict,
            reviewer_model: "opus".to_owned(),
            summary: "summary".to_owned(),
            findings: (0..findings)
                .map(|index| ReviewFinding {
                    file: format!("file{index}.rs"),
                    line: Some(1),
                    note: "note".to_owned(),
                })
                .collect(),
            builder_model_unknown: false,
        }
    }

    #[test]
    fn claude_and_codex_builders_are_reviewed_by_devin() {
        assert_eq!(
            reviewer_agent_for_builder(AgentKind::Devin),
            AgentKind::Devin
        );
        assert_eq!(
            reviewer_agent_for_builder(AgentKind::Claude),
            AgentKind::Devin
        );
        assert_eq!(
            reviewer_agent_for_builder(AgentKind::Codex),
            AgentKind::Devin
        );
    }

    #[test]
    fn summary_line_states_the_verdict_model_and_short_head() {
        let review = review("1234567890abcdef", ReviewVerdict::LooksGood, 0);
        assert_eq!(
            review.summary_line(AgentKind::Devin),
            "Review: looks good · opus on Devin · head 1234567890ab"
        );
    }

    #[test]
    fn summary_line_says_when_the_builder_model_is_unknown() {
        let mut review = review("1234567890abcdef", ReviewVerdict::LooksGood, 0);
        review.builder_model_unknown = true;
        assert_eq!(
            review.summary_line(AgentKind::Devin),
            "Review: looks good · opus on Devin · head 1234567890ab · builder model unknown (cloud), different model not proven"
        );
    }

    #[test]
    fn a_review_verifies_for_an_unknown_builder_only_in_the_cloud() {
        let task_id = TaskId::new();
        let mut builder = session(task_id, SessionRole::Builder);
        let reviewer = session(task_id, SessionRole::Reviewer);
        let events = [event(
            1,
            TaskEventKind::Reviewed {
                session_id: reviewer.id,
                review: review("head", ReviewVerdict::LooksGood, 0),
            },
        )];
        let identities = [(reviewer.id, "opus".to_owned())].into();
        let local = [builder.clone(), reviewer.clone()];
        assert!(verified_review_at(&events, &local, &identities, "head").is_none());
        builder.worker_location = crate::WorkerLocation::Cloud;
        let cloud = [builder, reviewer];
        assert!(verified_review_at(&events, &cloud, &identities, "head").is_some());
    }

    #[test]
    fn summary_html_escapes_the_summary_line() {
        let mut review = review("1234567890abcdef", ReviewVerdict::LooksGood, 0);
        review.reviewer_model = "op&us<'\"".to_owned();
        assert_eq!(
            review.summary_html(AgentKind::Devin),
            "<p>Review: looks good · op&amp;us&lt;&#39;&quot; on Devin · head 1234567890ab</p>"
        );
    }

    #[test]
    fn a_review_belongs_only_to_its_exact_head() {
        let session_id = session(TaskId::new(), SessionRole::Reviewer).id;
        let reviewed = |seq, review| event(seq, TaskEventKind::Reviewed { session_id, review });
        let events = [
            reviewed(1, review("old", ReviewVerdict::NeedsChanges, 2)),
            reviewed(2, review("new", ReviewVerdict::LooksGood, 1)),
        ];
        assert_eq!(
            latest_review_at(&events, "new").unwrap().1.findings.len(),
            1
        );
        assert_eq!(
            latest_review_at(&events, "old").unwrap().1.findings.len(),
            2
        );
        assert!(latest_review_at(&events, "newer").is_none());
    }

    #[test]
    fn summary_line_counts_findings() {
        let fine = review("1234567890abcdef", ReviewVerdict::LooksGood, 1);
        assert_eq!(
            fine.summary_line(AgentKind::Devin),
            "Review: looks good (1 finding) · opus on Devin · head 1234567890ab"
        );
        let one = review("1234567890abcdef", ReviewVerdict::NeedsChanges, 1);
        assert_eq!(
            one.summary_line(AgentKind::Devin),
            "Review: needs changes (1 finding) · opus on Devin · head 1234567890ab"
        );
        let two = review("1234567890abcdef", ReviewVerdict::NeedsChanges, 2);
        assert_eq!(
            two.summary_line(AgentKind::Devin),
            "Review: needs changes (2 findings) · opus on Devin · head 1234567890ab"
        );
    }

    fn session(task_id: TaskId, role: SessionRole) -> AgentSession {
        AgentSession {
            id: AgentSessionId::new(),
            task_id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp".to_owned(),
            worktree_path: None,
            state: SessionState::Active,
            role,
            worker_location: crate::WorkerLocation::Local,
            created_at_ms: 1,
        }
    }

    #[test]
    fn verified_review_requires_resolved_different_builder_and_reviewer_models() {
        let task_id = TaskId::new();
        let builder = session(task_id, SessionRole::Builder);
        let reviewer = session(task_id, SessionRole::Reviewer);
        let found_review = review("head", ReviewVerdict::LooksGood, 0);
        let events = vec![event(
            1,
            TaskEventKind::Reviewed {
                session_id: reviewer.id,
                review: found_review.clone(),
            },
        )];
        let sessions = vec![builder.clone(), reviewer.clone()];
        let mut identities = std::collections::HashMap::from([
            (builder.id, "swe-2-1-medium".to_owned()),
            (reviewer.id, "opus".to_owned()),
        ]);

        let verified = verified_review_at(&events, &sessions, &identities, "head");
        assert_eq!(verified, Some((&reviewer, &found_review)));

        identities.insert(reviewer.id, "swe-2-1-medium".to_owned());
        assert_eq!(
            verified_review_at(&events, &sessions, &identities, "head"),
            None
        );
        identities.insert(reviewer.id, "gemini".to_owned());
        assert_eq!(
            verified_review_at(&events, &sessions, &identities, "head"),
            None
        );
        identities.insert(reviewer.id, "opus".to_owned());
        identities.remove(&builder.id);
        assert_eq!(
            verified_review_at(&events, &sessions, &identities, "head"),
            None
        );
    }

    #[test]
    fn verified_review_rejects_a_claude_or_codex_reviewer_for_that_work() {
        for (builder_agent, builder_model) in [
            (AgentKind::Claude, "opus"),
            (AgentKind::Codex, "gpt-6-luna"),
        ] {
            let task_id = TaskId::new();
            let mut builder = session(task_id, SessionRole::Builder);
            builder.agent = builder_agent;
            let mut reviewer = session(task_id, SessionRole::Reviewer);
            reviewer.agent = builder_agent;
            let mut found_review = review("head", ReviewVerdict::LooksGood, 0);
            found_review.reviewer_model = "swe-2".to_owned();
            let events = vec![event(
                1,
                TaskEventKind::Reviewed {
                    session_id: reviewer.id,
                    review: found_review.clone(),
                },
            )];
            let identities = std::collections::HashMap::from([
                (builder.id, builder_model.to_owned()),
                (reviewer.id, "swe-2".to_owned()),
            ]);

            let sessions = vec![builder.clone(), reviewer.clone()];
            assert_eq!(
                verified_review_at(&events, &sessions, &identities, "head"),
                None
            );

            let mut confined = reviewer;
            confined.agent = AgentKind::Devin;
            let sessions = vec![builder, confined.clone()];
            assert_eq!(
                verified_review_at(&events, &sessions, &identities, "head"),
                Some((&confined, &found_review))
            );
        }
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
                        builder_model: Some("swe".to_owned()),
                        reviewer_model: "opus".to_owned(),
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
        let task_id = TaskId::new();
        let mut first_session = session(task_id, SessionRole::Reviewer);
        first_session.id = first;
        let mut second_session = session(task_id, SessionRole::Reviewer);
        second_session.id = second;
        let sessions = vec![first_session, second_session.clone()];
        let (reviewer, found) = latest_review(&events, &sessions).unwrap();
        assert_eq!(reviewer, &second_session);
        assert_eq!(found, &second_review);
        let (session_id, request) = latest_review_request(&events).unwrap();
        assert_eq!(session_id, first);
        assert_eq!(request.head, "head");
    }
}
