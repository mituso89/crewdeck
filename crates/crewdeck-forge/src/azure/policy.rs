use serde::Deserialize;
use serde_json::Value;

use crate::pr::{CheckResult, CheckState, ReviewDecision};

const MERGE_STRATEGY: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";
const REVIEWS: [&str; 2] = [
    "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd",
    "fd2167ab-b0be-447a-8ec8-39368250530e",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evaluation {
    status: String,
    configuration: Configuration,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    #[serde(default)]
    is_blocking: bool,
    #[serde(default = "enabled")]
    is_enabled: bool,
    #[serde(default)]
    is_deleted: bool,
    #[serde(rename = "type")]
    kind: PolicyType,
    #[serde(default)]
    settings: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyType {
    id: String,
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    #[serde(default)]
    id: i64,
    state: Option<String>,
    context: Option<StatusContext>,
    target_url: Option<String>,
    iteration_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct StatusContext {
    name: Option<String>,
    genre: Option<String>,
}

fn enabled() -> bool {
    true
}

impl Evaluation {
    fn counts(&self) -> bool {
        self.configuration.is_enabled && !self.configuration.is_deleted
    }

    fn is(&self, kinds: &[&str]) -> bool {
        kinds
            .iter()
            .any(|kind| self.configuration.kind.id.eq_ignore_ascii_case(kind))
    }

    fn setting(&self, name: &str) -> Option<&str> {
        self.configuration
            .settings
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }

    fn allows(&self, name: &str) -> bool {
        self.configuration
            .settings
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    fn name(&self) -> String {
        ["displayName", "defaultDisplayName", "statusName"]
            .iter()
            .find_map(|name| self.setting(name))
            .or(self.configuration.kind.display_name.as_deref())
            .unwrap_or("unknown policy")
            .to_owned()
    }
}

impl Status {
    pub(super) fn iteration(&self) -> Option<i64> {
        self.iteration_id.filter(|id| *id > 0)
    }

    fn name(&self) -> String {
        let context = self.context.as_ref();
        let genre = context.and_then(|context| context.genre.as_deref());
        let name = context.and_then(|context| context.name.as_deref());
        match (genre.filter(|genre| !genre.is_empty()), name) {
            (Some(genre), Some(name)) => format!("{genre}/{name}"),
            (None, Some(name)) => name.to_owned(),
            _ => "unknown status".to_owned(),
        }
    }
}

pub(super) fn squash_allowed(evaluations: &[Evaluation]) -> bool {
    evaluations
        .iter()
        .filter(|policy| {
            policy.counts() && policy.configuration.is_blocking && policy.is(&[MERGE_STRATEGY])
        })
        .all(|policy| policy.allows("allowSquash") || policy.allows("useSquashMerge"))
}

pub(super) fn review(evaluations: &[Evaluation]) -> ReviewDecision {
    let is_open = evaluations.iter().any(|policy| {
        policy.counts()
            && policy.configuration.is_blocking
            && policy.is(&REVIEWS)
            && !matches!(policy.status.as_str(), "approved" | "notApplicable")
    });
    if is_open {
        ReviewDecision::Required
    } else {
        ReviewDecision::Settled
    }
}

pub(super) fn checks(
    evaluations: &[Evaluation],
    on_request: Vec<Status>,
    on_commit: Vec<Status>,
) -> Vec<CheckResult> {
    let mut checks = evaluations
        .iter()
        .filter(|policy| {
            policy.counts()
                && policy.status != "notApplicable"
                && !policy.is(&REVIEWS)
                && !policy.is(&[MERGE_STRATEGY])
        })
        .map(|policy| CheckResult {
            name: policy.name(),
            state: match policy.status.as_str() {
                "approved" => CheckState::Passed,
                "rejected" | "broken" => CheckState::Failed,
                "queued" | "running" => CheckState::Pending,
                _ => CheckState::Unknown,
            },
            url: None,
        })
        .collect::<Vec<_>>();
    for status in latest(on_request).into_iter().chain(latest(on_commit)) {
        let state = match status.state.as_deref() {
            Some("notApplicable") => continue,
            Some("succeeded") => CheckState::Passed,
            Some("failed" | "error") => CheckState::Failed,
            Some("pending") => CheckState::Pending,
            _ => CheckState::Unknown,
        };
        let check = CheckResult {
            name: status.name(),
            state,
            url: status.target_url,
        };
        if !checks
            .iter()
            .any(|known| known.name == check.name && known.state == check.state)
        {
            checks.push(check);
        }
    }
    checks
}

fn latest(statuses: Vec<Status>) -> Vec<Status> {
    let mut kept: Vec<Status> = Vec::with_capacity(statuses.len());
    for status in statuses {
        match kept
            .iter_mut()
            .find(|known| known.context == status.context)
        {
            Some(known) if known.id > status.id => {}
            Some(known) => *known = status,
            None => kept.push(status),
        }
    }
    kept
}
