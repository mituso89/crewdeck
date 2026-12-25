use std::collections::{HashMap, HashSet};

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
    pub asked_model: Option<String>,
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
pub fn can_run_limited(agent: AgentKind) -> bool {
    match agent {
        AgentKind::Devin | AgentKind::Claude => true,
        AgentKind::Codex => false,
    }
}

#[must_use]
pub fn reports_model_each_turn(agent: AgentKind) -> bool {
    match agent {
        AgentKind::Claude => true,
        AgentKind::Devin | AgentKind::Codex => false,
    }
}

#[must_use]
pub fn reviewer_agent(chosen: Option<AgentKind>, assistant: Option<AgentKind>) -> AgentKind {
    chosen.or(assistant).unwrap_or(AgentKind::Devin)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionModels {
    current: HashMap<AgentSessionId, String>,
    earlier: HashMap<AgentSessionId, Vec<String>>,
    refused: HashSet<AgentSessionId>,
}

impl SessionModels {
    #[must_use]
    pub fn get(&self, session_id: &AgentSessionId) -> Option<&String> {
        self.current.get(session_id)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.current.is_empty() && self.earlier.is_empty() && self.refused.is_empty()
    }

    pub fn set_current(&mut self, session_id: AgentSessionId, model: String) {
        self.current.insert(session_id, model);
    }

    pub fn add_earlier(&mut self, session_id: AgentSessionId, model: String) {
        self.earlier.entry(session_id).or_default().push(model);
    }

    pub fn mark_refused(&mut self, session_id: AgentSessionId) {
        self.refused.insert(session_id);
    }

    #[must_use]
    pub fn was_refused(&self, session_id: &AgentSessionId) -> bool {
        self.refused.contains(session_id)
    }

    fn all(&self, session_id: &AgentSessionId) -> impl Iterator<Item = &String> {
        self.earlier
            .get(session_id)
            .into_iter()
            .flatten()
            .chain(self.current.get(session_id))
    }
}

pub fn builder_models<'a>(
    sessions: &'a [AgentSession],
    model_identities: &'a SessionModels,
) -> impl Iterator<Item = &'a String> {
    sessions
        .iter()
        .filter(|session| session.role == SessionRole::Builder)
        .flat_map(|session| model_identities.all(&session.id))
}

#[must_use]
pub fn built_with_model(
    sessions: &[AgentSession],
    model_identities: &SessionModels,
    model: &str,
) -> bool {
    builder_models(sessions, model_identities).any(|builder| same_model(builder, model))
}

#[must_use]
pub fn is_claude_family_name(model: &str) -> bool {
    CLAUDE_FAMILIES.contains(&plain_model(model).as_str())
}

#[must_use]
pub fn names_claude_model(model: &str) -> bool {
    let model = plain_model(model);
    model.starts_with("claude-") || model.split('-').any(|part| CLAUDE_FAMILIES.contains(&part))
}

#[must_use]
pub fn same_model(left: &str, right: &str) -> bool {
    let left = plain_model(left);
    let right = plain_model(right);
    left == right
        || names_same_claude_model(&left, &right)
        || names_same_claude_model(&right, &left)
}

const CLAUDE_FAMILIES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];
const EFFORT_LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn plain_model(model: &str) -> String {
    let model = model.trim().to_ascii_lowercase().replace('.', "-");
    let mut model = model.split('[').next().unwrap_or_default();
    let claude_start = model.rfind("claude-");
    if let Some(start) = claude_start {
        model = model[start..].split('@').next().unwrap_or_default();
    }
    while let Some((name, suffix)) = model.rsplit_once('-') {
        let is_date = suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_digit());
        let is_provider_version = claude_start.is_some() && is_provider_version(suffix);
        if name.is_empty() || !(is_date || is_provider_version || EFFORT_LEVELS.contains(&suffix)) {
            break;
        }
        model = name;
    }
    model.to_owned()
}

fn is_provider_version(suffix: &str) -> bool {
    suffix.strip_prefix('v').is_some_and(|version| {
        version
            .split(':')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

fn names_same_claude_model(short: &str, long: &str) -> bool {
    if CLAUDE_FAMILIES.contains(&short) {
        return long.split('-').any(|part| part == short);
    }
    short.starts_with("claude-")
        && long
            .strip_prefix(short)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|rest| !rest.starts_with(|ch: char| ch.is_ascii_digit()))
}

pub fn builder_model_identity<'a>(
    sessions: &[AgentSession],
    model_identities: &'a SessionModels,
) -> Option<BuilderModel<'a>> {
    let mut tasks = Vec::new();
    for session in sessions {
        if !tasks.contains(&session.task_id) {
            tasks.push(session.task_id);
        }
    }
    let found = tasks
        .into_iter()
        .map(|task_id| {
            let of_task = sessions
                .iter()
                .filter(|session| session.task_id == task_id)
                .cloned()
                .collect::<Vec<_>>();
            task_builder_model(&of_task, model_identities)
        })
        .collect::<Option<Vec<_>>>()?;
    found
        .iter()
        .find(|model| model.known().is_none())
        .or_else(|| found.first())
        .copied()
}

fn task_builder_model<'a>(
    sessions: &[AgentSession],
    model_identities: &'a SessionModels,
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
    model_identities: &SessionModels,
    head: &str,
) -> Option<(&'a AgentSession, &'a Review)> {
    let (reviewer_id, review) = latest_review_at(events, head)?;
    let reviewer = sessions.iter().find(|session| session.id == reviewer_id)?;
    if reviewer.role != SessionRole::Reviewer {
        return None;
    }
    if !can_run_limited(reviewer.agent) {
        return None;
    }
    let reviewer_model = model_identities.get(&reviewer_id)?;
    if reviewer_model != &review.reviewer_model {
        return None;
    }
    builder_model_identity(sessions, model_identities)?;
    (!built_with_model(sessions, model_identities, reviewer_model)).then_some((reviewer, review))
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
        BuilderModel, Review, ReviewFinding, ReviewRequest, ReviewVerdict, SessionModels,
        builder_model_identity, latest_review, latest_review_at, latest_review_request,
        names_claude_model, reviewer_agent, same_model, verified_review_at,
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
            combined_review: false,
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
    fn an_automatic_reviewer_uses_the_assistants_agent() {
        let (devin, claude) = (AgentKind::Devin, AgentKind::Claude);
        assert_eq!(reviewer_agent(None, None), devin);
        assert_eq!(reviewer_agent(None, Some(devin)), devin);
        assert_eq!(reviewer_agent(None, Some(claude)), claude);
        assert_eq!(reviewer_agent(Some(devin), Some(claude)), devin);
        assert_eq!(reviewer_agent(Some(claude), Some(devin)), claude);
    }

    fn builder(task_id: TaskId, location: crate::WorkerLocation) -> AgentSession {
        let id = AgentSessionId::new();
        AgentSession {
            id,
            task_id,
            agent: AgentKind::Devin,
            model: "swe-2".to_owned(),
            used_model: None,
            mode: None,
            acp_session_id: id.to_string(),
            worktree_path: None,
            state: SessionState::Closed,
            role: SessionRole::Builder,
            worker_location: location,
            created_at_ms: 1,
        }
    }

    #[test]
    fn work_of_several_tasks_is_known_only_when_every_builder_is() {
        let first = builder(TaskId::new(), crate::WorkerLocation::Local);
        let second = builder(TaskId::new(), crate::WorkerLocation::Local);
        let cloud = builder(TaskId::new(), crate::WorkerLocation::Cloud);
        let mut models = SessionModels::default();
        models.set_current(first.id, "swe-2".to_owned());
        assert_eq!(
            builder_model_identity(&[first.clone(), second.clone()], &models),
            None
        );
        models.set_current(second.id, "opus".to_owned());
        assert_eq!(
            builder_model_identity(&[first.clone(), second.clone()], &models),
            Some(BuilderModel::Known("swe-2"))
        );
        assert_eq!(
            builder_model_identity(&[first, second, cloud], &models),
            Some(BuilderModel::UnknownInCloud)
        );
    }

    #[test]
    fn different_names_of_one_model_are_the_same_model() {
        for (left, right) in [
            ("swe-2", "swe-2"),
            ("claude-opus-5-5", "claude-opus-5-5[1m]"),
            ("claude-opus-5.5", "Claude-Opus-5-5"),
            ("claude-haiku-5-5", "claude-haiku-5-5-20260901"),
            ("claude-opus-5-5", "claude-opus-5-5-medium"),
            ("opus", "claude-opus-5-5"),
            ("opus[1m]", "opus"),
            ("claude-opus-5-5-medium", "claude-opus-5-5-high"),
            ("claude-opus-5.5-xhigh[1m]", "claude-opus-5-5-low"),
            ("claude-haiku-5-5-20260901-high", "claude-haiku-5-5-max"),
            ("opus-high", "claude-opus-5-5-medium"),
            ("gpt-6-luna", "gpt-6-luna-medium"),
            ("swe-2-high", "swe-2-medium"),
            ("swe-2.1-medium", "swe-2-1"),
            ("us.anthropic.claude-opus-5-5-v1:0", "claude-opus-5-5"),
            ("anthropic.claude-opus-5-5-v1:0", "claude-opus-5-5-medium"),
            ("anthropic.claude-opus-5-5-v1", "claude-opus-5.5"),
            (
                "eu.anthropic.claude-haiku-5-5-20260901-v1:0",
                "claude-haiku-5-5",
            ),
            (
                "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-opus-5-5-v1:0",
                "claude-opus-5-5-high",
            ),
            ("us.anthropic.claude-opus-5-5-v1:0[1m]", "claude-opus-5-5"),
            (
                "us.anthropic.claude-opus-5-5-high-v1:0",
                "claude-opus-5-5-low",
            ),
            (
                "us.anthropic.claude-opus-5-5-v1:0-high[1m]",
                "claude-opus-5-5",
            ),
            ("us.anthropic.claude-opus-5-5-v1:0", "opus"),
            ("claude-opus-5-5@20260901", "claude-opus-5-5"),
            ("claude-opus-5-5@20260901[1m]", "claude-opus-5-5-medium"),
            ("claude-opus-5-5-high@20260901", "claude-opus-5-5"),
            (
                "claude-opus-5-5@20260901",
                "us.anthropic.claude-opus-5-5-v1:0",
            ),
        ] {
            assert!(same_model(left, right), "{left} {right}");
            assert!(same_model(right, left), "{right} {left}");
        }
        for (left, right) in [
            ("swe-2", "swe-2-1-medium"),
            ("claude-opus-5", "claude-opus-5-5"),
            ("claude-opus-5-5", "claude-sonnet-5-5"),
            ("claude-opus-5-5", "claude-opus-5-6"),
            ("claude-opus-5.6[1m]", "claude-opus-5-5"),
            ("opus", "sonnet"),
            ("opus", "claude-sonnet-5-5"),
            ("gpt-6-luna", "opus"),
            ("swe-2-high", "swe-2-1-medium"),
            ("claude-opus-5-high", "claude-opus-5-5-high"),
            ("gpt-6-luna-high", "gpt-6-high"),
            ("us.anthropic.claude-opus-5-v1:0", "claude-opus-5-5"),
            ("claude-opus-5", "us.anthropic.claude-opus-5-5-v1:0"),
            ("claude-opus-5@20260901", "claude-opus-5-5"),
            ("claude-opus-5", "claude-opus-5-5@20260901"),
            ("us.anthropic.claude-opus-5-5-v1:0", "claude-sonnet-5-5"),
            ("claude-opus-5-5@20260901", "claude-sonnet-5-5@20260901"),
            ("us.anthropic.claude-opus-5-5-v1:0", "sonnet"),
            ("swe-2-v1", "swe-2"),
            ("swe-2@20260901", "swe-2"),
        ] {
            assert!(!same_model(left, right), "{left} {right}");
            assert!(!same_model(right, left), "{right} {left}");
        }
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
        let identities = models([(reviewer.id, "opus")]);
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

    fn models<const N: usize>(reported: [(AgentSessionId, &str); N]) -> SessionModels {
        let mut models = SessionModels::default();
        for (session_id, model) in reported {
            models.set_current(session_id, model.to_owned());
        }
        models
    }

    #[test]
    fn claude_models_are_recognised_by_family_or_full_name() {
        for name in [
            "opus",
            "Opus[1m]",
            "fable",
            "claude-opus-5-6",
            "claude-opus-5.6",
            "us.anthropic.claude-opus-5-6-v1:0",
            "claude-next-1",
        ] {
            assert!(names_claude_model(name), "{name}");
        }
        for name in ["swe-2", "gemini", "gpt-6-luna", ""] {
            assert!(!names_claude_model(name), "{name}");
        }
    }

    fn session(task_id: TaskId, role: SessionRole) -> AgentSession {
        AgentSession {
            id: AgentSessionId::new(),
            task_id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            used_model: None,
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
        let identities = models([(builder.id, "swe-2-1-medium"), (reviewer.id, "opus")]);

        let verified = verified_review_at(&events, &sessions, &identities, "head");
        assert_eq!(verified, Some((&reviewer, &found_review)));

        let earlier_builder = session(task_id, SessionRole::Builder);
        let with_earlier = vec![earlier_builder.clone(), builder.clone(), reviewer.clone()];
        let mut replaced = identities.clone();
        replaced.add_earlier(builder.id, "claude-opus-5-5".to_owned());
        for (sessions, identities) in [
            (
                &sessions,
                models([
                    (builder.id, "swe-2-1-medium"),
                    (reviewer.id, "swe-2-1-medium"),
                ]),
            ),
            (
                &sessions,
                models([(builder.id, "swe-2-1-medium"), (reviewer.id, "gemini")]),
            ),
            (&sessions, models([(reviewer.id, "opus")])),
            (&sessions, replaced),
            (
                &with_earlier,
                models([
                    (earlier_builder.id, "claude-opus-5-6"),
                    (builder.id, "swe-2-1-medium"),
                    (reviewer.id, "opus"),
                ]),
            ),
        ] {
            assert_eq!(
                verified_review_at(&events, sessions, &identities, "head"),
                None,
                "{identities:?}"
            );
        }
    }

    #[test]
    fn verified_review_needs_a_devin_or_claude_reviewer_on_another_model() {
        let verified =
            |builder_agent, builder_model: &str, reviewer_agent, reviewer_model: &str| {
                let task_id = TaskId::new();
                let mut builder = session(task_id, SessionRole::Builder);
                builder.agent = builder_agent;
                let mut reviewer = session(task_id, SessionRole::Reviewer);
                reviewer.agent = reviewer_agent;
                let mut found_review = review("head", ReviewVerdict::LooksGood, 0);
                found_review.reviewer_model = reviewer_model.to_owned();
                let events = [event(
                    1,
                    TaskEventKind::Reviewed {
                        session_id: reviewer.id,
                        review: found_review,
                    },
                )];
                let identities =
                    models([(builder.id, builder_model), (reviewer.id, reviewer_model)]);
                verified_review_at(&events, &[builder, reviewer], &identities, "head").is_some()
            };
        let (devin, claude, codex) = (AgentKind::Devin, AgentKind::Claude, AgentKind::Codex);
        assert!(verified(claude, "claude-opus-5-5", devin, "swe-2"));
        assert!(verified(
            claude,
            "claude-opus-5-5",
            claude,
            "claude-sonnet-5-5"
        ));
        assert!(verified(codex, "gpt-6-luna", claude, "claude-sonnet-5-5"));
        assert!(verified(devin, "swe-2", claude, "claude-sonnet-5-5"));
        assert!(!verified(claude, "claude-opus-5-5", codex, "gpt-6-luna"));
        assert!(!verified(
            claude,
            "claude-opus-5-5",
            claude,
            "claude-opus-5-5[1m]"
        ));
        assert!(!verified(claude, "opus", claude, "claude-opus-5-5"));
        assert!(!verified(claude, "claude-opus-5-5", devin, "opus"));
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
                        asked_model: None,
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
