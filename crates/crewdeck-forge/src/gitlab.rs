use std::path::Path;
use std::time::Duration;

use crewdeck_types::{MERGE_REQUEST_CLOSED_REASON, MERGE_REQUEST_MERGED_REASON, SecretText};
use reqwest::Method;
use reqwest::header::HeaderName;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::connection::{Connection, Connections};
use crate::host::{
    BranchRule, CodeHost, HostCall, HostWords, MergeReply, NewPullRequest, TemplatePlace,
};
use crate::pr::{
    CheckResult, CheckState, MergeAnswer, MergeReadiness, PullRequest, PullRequestState,
    ReviewDecision,
};
use crate::web::{self, Failure, WebApi, encoded};
use crate::{Error, Result};

const HOST: &str = "GitLab";
const API_FOLDER: &str = "api/v4";
const TOKEN_HEADER: HeaderName = HeaderName::from_static("private-token");
const REQUEST_PATH: &str = "/-/merge_requests/";
const PIPELINE: &str = "pipeline";
const BRANCH_NOT_SHOWN: &str = "source_branch: does not exist";
const DRAFT_MARK: &str = "Draft:";
const DRAFT_MARKS: [&str; 3] = [DRAFT_MARK, "[Draft]", "(Draft)"];
const YOURSELF: &str = "@me";
const REFUSED_MERGE: [u16; 8] = [400, 401, 403, 404, 405, 409, 422, 429];

impl HostWords {
    pub const GITLAB: Self = Self {
        host: HOST,
        request: "merge request",
        request_title: "Merge request",
        number_mark: '!',
        closed_reason: MERGE_REQUEST_CLOSED_REASON,
        merged_reason: MERGE_REQUEST_MERGED_REASON,
    };
}

#[derive(Debug, Clone)]
pub(crate) struct GitLab {
    pub(crate) connections: Connections,
    pub(crate) timeout: Duration,
}

struct Project {
    api: WebApi,
    path: String,
}

impl CodeHost for GitLab {
    fn words(&self) -> HostWords {
        HostWords::GITLAB
    }

    fn merges_in_background(&self) -> bool {
        false
    }

    fn reports_behind(&self) -> bool {
        true
    }

    fn find<'a>(
        &'a self,
        _dir: &'a Path,
        repo: &'a str,
        branch: &'a str,
        base: Option<&'a str>,
    ) -> HostCall<'a, Result<Option<String>>> {
        Box::pin(async move {
            let mut query = vec![
                ("state", "opened"),
                ("source_branch", branch),
                ("per_page", "100"),
            ];
            query.extend(base.map(|base| ("target_branch", base)));
            let open: Vec<RawListed> = self
                .project(repo)
                .await?
                .get("merge_requests", &query)
                .await?;
            Ok(open
                .into_iter()
                .find(|request| request.source_project_id == Some(request.target_project_id))
                .map(|request| request_url(repo, request.iid)))
        })
    }

    fn create<'a>(
        &'a self,
        _dir: &'a Path,
        repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>> {
        Box::pin(async move {
            let project = self.project(repo).await?;
            let mut request = json!({
                "source_branch": new.branch,
                "target_branch": new.base,
                "title": new.title,
                "description": new.body,
            });
            if new.draft {
                request["title"] = json!(format!("{DRAFT_MARK} {}", new.title));
            }
            if let Some(label) = new.label {
                request["labels"] = json!(label);
            }
            if let Some(assignee) = new.assignee {
                request["assignee_id"] = json!(project.user_id(assignee).await?);
            }
            let created: RawCreated = project
                .api
                .ask(
                    Method::POST,
                    &project.at("merge_requests"),
                    &[],
                    Some(&request),
                )
                .await
                .map_err(|failure| create_refusal(failure, new.branch))?;
            Ok(request_url(repo, created.iid))
        })
    }

    fn read<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<PullRequest>> {
        Box::pin(self.view(url))
    }

    fn merge<'a>(
        &'a self,
        _dir: &'a Path,
        url: &'a str,
        head: &'a str,
    ) -> HostCall<'a, MergeReply> {
        Box::pin(async move {
            let (project, number) = match self.request(url).await {
                Ok(found) => found,
                Err(error) => return MergeReply::Refused(error),
            };
            let sent = project
                .api
                .send(
                    Method::PUT,
                    &project.at(&format!("merge_requests/{number}/merge")),
                    &[],
                    Some(&json!({
                        "sha": head,
                        "squash": true,
                        "should_remove_source_branch": false,
                    })),
                )
                .await;
            match sent {
                Ok(_) => MergeReply::Accepted,
                Err(failure) => merge_reply(failure),
            }
        })
    }

    fn mark_ready<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            let (project, number) = self.request(url).await?;
            let what = format!("merge_requests/{number}");
            let raw: RawRequest = project.get(&what, &[]).await?;
            if raw.draft {
                let title = json!({ "title": without_draft_marks(&raw.title) });
                project.change(&what, &title).await?;
            }
            Ok(())
        })
    }

    fn close<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            let (project, number) = self.request(url).await?;
            let closed = json!({ "state_event": "close" });
            project
                .change(&format!("merge_requests/{number}"), &closed)
                .await
        })
    }

    fn template(&self) -> TemplatePlace {
        TemplatePlace {
            paths: &[".gitlab/merge_request_templates/default.md"],
            most_bytes: 50_000,
        }
    }

    fn branch_rule<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<BranchRule>> {
        Box::pin(async move {
            let (project, _) = self.request(url).await?;
            Ok(project.rules().await?.branch_rule())
        })
    }
}

impl GitLab {
    pub(crate) fn new(connections: Connections) -> Self {
        Self {
            connections,
            timeout: web::ANSWER_TIMEOUT,
        }
    }

    async fn project(&self, page: &str) -> Result<Project> {
        let Connection { address, token } = self.connections.of_page(page).await?;
        let web = crate::connection::web_address(&address);
        let path = page.strip_prefix(&web).unwrap_or(page).trim_matches('/');
        Ok(Project {
            api: api(&address, &token, self.timeout)?,
            path: encoded(path),
        })
    }

    async fn request(&self, url: &str) -> Result<(Project, u64)> {
        let (page, number) = split_request_url(url).ok_or_else(|| Error::MalformedAnswer {
            host: HOST,
            detail: format!("`{url}` is not the address of a merge request"),
        })?;
        Ok((self.project(page).await?, number))
    }

    async fn view(&self, url: &str) -> Result<PullRequest> {
        let (project, number) = self.request(url).await?;
        let raw: RawRequest = project
            .get(&format!("merge_requests/{number}"), &[])
            .await?;
        let head = raw
            .sha
            .clone()
            .filter(|sha| !sha.is_empty())
            .ok_or_else(|| Error::MalformedAnswer {
                host: HOST,
                detail: "the merge request has no commit".to_owned(),
            })?;
        let state = request_state(&raw.state);
        let (rules, checks) = if state == PullRequestState::Open {
            let rules = project.rules().await?;
            let checks = project.checks(&raw, &head).await?;
            (rules, checks)
        } else {
            (RawProject::default(), Vec::new())
        };
        Ok(PullRequest {
            number,
            url: url.to_owned(),
            readiness: readiness(&raw, &rules),
            title: raw.title,
            state,
            head,
            branch: raw.source_branch,
            base: raw.target_branch,
            cross_repository: raw.source_project_id != Some(raw.target_project_id),
            merge_failed: false,
            checks,
            words: HostWords::GITLAB,
        })
    }
}

impl Project {
    async fn rules(&self) -> Result<RawProject> {
        Ok(self
            .api
            .get(&format!("projects/{}", self.path), &[])
            .await?)
    }

    fn at(&self, what: &str) -> String {
        format!("projects/{}/{what}", self.path)
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        what: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        Ok(self.api.get(&self.at(what), query).await?)
    }

    async fn change(&self, what: &str, change: &Value) -> Result<()> {
        self.api
            .send(Method::PUT, &self.at(what), &[], Some(change))
            .await
            .map(drop)
            .map_err(|failure| failure.error)
    }

    async fn user_id(&self, name: &str) -> Result<u64> {
        if name == YOURSELF {
            let user: RawUserId = self.api.get("user", &[]).await?;
            return Ok(user.id);
        }
        let found: Vec<RawUserId> = self.api.get("users", &[("username", name)]).await?;
        found
            .first()
            .map(|user| user.id)
            .ok_or_else(|| Error::AssigneeUnknown {
                host: HOST,
                assignee: name.to_owned(),
            })
    }

    async fn checks(&self, raw: &RawRequest, head: &str) -> Result<Vec<CheckResult>> {
        let pipeline = match &raw.head_pipeline {
            Seen::Hidden => return Ok(vec![check(PIPELINE, CheckState::Unknown, None)]),
            Seen::Shown(None) => return Ok(Vec::new()),
            Seen::Shown(Some(pipeline)) => pipeline,
        };
        if !self.is_for(pipeline, head).await? {
            return Ok(Vec::new());
        }
        let state = pipeline_state(&pipeline.status);
        if state == CheckState::Failed {
            let failed = self.failed_jobs(pipeline).await?;
            if !failed.is_empty() {
                return Ok(failed);
            }
        }
        let name = if pipeline.status == "manual" {
            "pipeline, which waits for a manual job"
        } else {
            PIPELINE
        };
        Ok(vec![check(name, state, pipeline.web_url.clone())])
    }

    async fn is_for(&self, pipeline: &RawPipeline, head: &str) -> Result<bool> {
        if pipeline.sha == head {
            return Ok(true);
        }
        let tests_merged_result = pipeline.git_ref.as_deref().is_some_and(|name| {
            name.starts_with("refs/merge-requests/") && name.ends_with("/merge")
        });
        if !tests_merged_result {
            return Ok(false);
        }
        let merged: RawCommit = self
            .get(
                &format!("repository/commits/{}", encoded(&pipeline.sha)),
                &[("stats", "false")],
            )
            .await?;
        Ok(merged.parent_ids.iter().any(|parent| parent == head))
    }

    async fn failed_jobs(&self, pipeline: &RawPipeline) -> Result<Vec<CheckResult>> {
        let jobs: Vec<RawStatus> = self
            .get(
                &format!("repository/commits/{}/statuses", encoded(&pipeline.sha)),
                &[
                    ("pipeline_id", &pipeline.id.to_string()),
                    ("per_page", "100"),
                ],
            )
            .await?;
        Ok(jobs
            .into_iter()
            .filter(|job| !job.allow_failure && pipeline_state(&job.status) == CheckState::Failed)
            .map(|job| check(&job.name, CheckState::Failed, job.target_url))
            .collect())
    }
}

pub(crate) async fn account(
    address: &str,
    token: &SecretText,
    timeout: Duration,
) -> Result<String> {
    let user: RawUser = api(address, token, timeout)?.get("user", &[]).await?;
    Ok(user.username)
}

fn api(address: &str, token: &SecretText, timeout: Duration) -> Result<WebApi> {
    WebApi::new(HOST, address, API_FOLDER, TOKEN_HEADER, token, timeout)
}

pub(crate) fn is_request_url(url: &str) -> bool {
    split_request_url(url).is_some()
}

fn split_request_url(url: &str) -> Option<(&str, u64)> {
    let (page, number) = url.rsplit_once(REQUEST_PATH)?;
    Some((page, number.parse().ok()?))
}

fn request_url(repo: &str, number: u64) -> String {
    format!("{repo}{REQUEST_PATH}{number}")
}

fn without_draft_marks(title: &str) -> &str {
    let mut rest = title.trim_start();
    while let Some(mark) = DRAFT_MARKS.into_iter().find(|mark| {
        rest.get(..mark.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(mark))
    }) {
        rest = rest[mark.len()..].trim_start();
    }
    rest
}

fn create_refusal(failure: Failure, branch: &str) -> Error {
    match failure.error {
        Error::HostRefused {
            host,
            status: 400,
            stderr,
        } if stderr.contains(BRANCH_NOT_SHOWN) => Error::BranchNotShown {
            host,
            branch: branch.to_owned(),
        },
        error => error,
    }
}

fn merge_reply(failure: Failure) -> MergeReply {
    match failure.status {
        Some(401) => MergeReply::Refused(Error::NotPermitted {
            host: HOST,
            by: HOST,
            stderr: "this merge is not allowed with the saved access token".to_owned(),
        }),
        Some(status) if REFUSED_MERGE.contains(&status) => MergeReply::Refused(failure.error),
        None if !failure.was_sent => MergeReply::Refused(failure.error),
        _ => MergeReply::Unclear,
    }
}

fn check(name: &str, state: CheckState, url: Option<String>) -> CheckResult {
    CheckResult {
        name: name.to_owned(),
        state,
        url,
    }
}

fn request_state(state: &str) -> PullRequestState {
    match state {
        "opened" | "locked" => PullRequestState::Open,
        "closed" => PullRequestState::Closed,
        "merged" => PullRequestState::Merged,
        other => PullRequestState::Other(other.to_owned()),
    }
}

fn pipeline_state(status: &str) -> CheckState {
    match status {
        "success" => CheckState::Passed,
        "failed" | "canceled" => CheckState::Failed,
        "created"
        | "waiting_for_resource"
        | "preparing"
        | "waiting_for_callback"
        | "pending"
        | "running"
        | "canceling"
        | "scheduled" => CheckState::Pending,
        _ => CheckState::Unknown,
    }
}

fn readiness(raw: &RawRequest, project: &RawProject) -> MergeReadiness {
    let status = raw.detailed_merge_status.as_deref().unwrap_or("unknown");
    MergeReadiness {
        draft: raw.draft,
        merges_by_itself: raw.merge_when_pipeline_succeeds,
        needs_queue: project.merge_trains_enabled.unwrap_or_default(),
        conflicts: raw.has_conflicts || status == "conflict",
        may_merge: raw.user.can_merge,
        squash_allowed: project.squash_option.as_deref() != Some("never"),
        review: match status {
            "not_approved" => ReviewDecision::Required,
            "requested_changes" => ReviewDecision::ChangesRequested,
            _ => ReviewDecision::Settled,
        },
        answer: if raw.state == "locked" {
            MergeAnswer::Undecided
        } else {
            merge_answer(status)
        },
    }
}

fn merge_answer(status: &str) -> MergeAnswer {
    match status {
        "mergeable" => MergeAnswer::Ready,
        "approvals_syncing" | "checking" | "ci_still_running" | "preparing" | "unchecked" => {
            MergeAnswer::Undecided
        }
        "need_rebase" => MergeAnswer::Behind,
        other => MergeAnswer::Other(other.replace('_', " ")),
    }
}

#[derive(Debug, Deserialize)]
struct RawUser {
    username: String,
}

#[derive(Debug, Deserialize)]
struct RawUserId {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct RawListed {
    iid: u64,
    source_project_id: Option<u64>,
    target_project_id: u64,
}

#[derive(Debug, Deserialize)]
struct RawCreated {
    iid: u64,
}

#[derive(Debug, Deserialize)]
struct RawRequest {
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    sha: Option<String>,
    source_branch: String,
    target_branch: String,
    source_project_id: Option<u64>,
    target_project_id: u64,
    #[serde(default)]
    has_conflicts: bool,
    detailed_merge_status: Option<String>,
    #[serde(default)]
    merge_when_pipeline_succeeds: bool,
    #[serde(default)]
    user: RawRights,
    #[serde(default)]
    head_pipeline: Seen<RawPipeline>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRights {
    #[serde(default)]
    can_merge: bool,
}

#[derive(Debug, Default, Deserialize)]
struct RawProject {
    squash_option: Option<String>,
    merge_trains_enabled: Option<bool>,
    merge_method: Option<String>,
}

impl RawProject {
    fn branch_rule(&self) -> BranchRule {
        match self.merge_method.as_deref() {
            Some("merge") => BranchRule::MayBeBehind,
            Some("rebase_merge" | "ff") => BranchRule::MustBeCurrent,
            _ => BranchRule::Unknown,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawPipeline {
    id: u64,
    sha: String,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    status: String,
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawCommit {
    parent_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawStatus {
    name: String,
    status: String,
    #[serde(default)]
    allow_failure: bool,
    target_url: Option<String>,
}

#[derive(Debug, Default)]
enum Seen<T> {
    #[default]
    Hidden,
    Shown(Option<T>),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Seen<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::deserialize(deserializer).map(Self::Shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_good_merge_status_is_ready() {
        let undecided = [
            "approvals_syncing",
            "checking",
            "ci_still_running",
            "preparing",
            "unchecked",
        ];
        let refused = [
            ("ci_must_pass", "ci must pass"),
            ("commits_status", "commits status"),
            ("conflict", "conflict"),
            ("discussions_not_resolved", "discussions not resolved"),
            ("draft_status", "draft status"),
            ("jira_association_missing", "jira association missing"),
            ("locked_lfs_files", "locked lfs files"),
            ("locked_paths", "locked paths"),
            ("merge_request_blocked", "merge request blocked"),
            ("merge_time", "merge time"),
            ("not_approved", "not approved"),
            ("not_open", "not open"),
            ("requested_changes", "requested changes"),
            (
                "security_policy_pipeline_check",
                "security policy pipeline check",
            ),
            ("security_policy_violations", "security policy violations"),
            ("status_checks_must_pass", "status checks must pass"),
            ("title_regex", "title regex"),
            ("a_new_status", "a new status"),
            ("", ""),
        ];
        assert_eq!(merge_answer("mergeable"), MergeAnswer::Ready);
        assert_eq!(merge_answer("need_rebase"), MergeAnswer::Behind);
        for status in undecided {
            assert_eq!(merge_answer(status), MergeAnswer::Undecided, "{status}");
        }
        for (status, expected) in refused {
            assert_eq!(
                merge_answer(status),
                MergeAnswer::Other(expected.to_owned()),
                "{status}"
            );
        }
    }

    #[test]
    fn only_a_successful_pipeline_counts_as_passed() {
        for (status, expected) in [
            ("success", CheckState::Passed),
            ("failed", CheckState::Failed),
            ("canceled", CheckState::Failed),
            ("running", CheckState::Pending),
            ("created", CheckState::Pending),
            ("canceling", CheckState::Pending),
            ("scheduled", CheckState::Pending),
            ("manual", CheckState::Unknown),
            ("skipped", CheckState::Unknown),
            ("a_new_status", CheckState::Unknown),
        ] {
            assert_eq!(pipeline_state(status), expected, "{status}");
        }
    }

    #[test]
    fn a_draft_loses_every_mark_and_keeps_its_title() {
        for (title, expected) in [
            ("Draft: Fix it", "Fix it"),
            ("draft: [Draft]  (draft) Fix it", "Fix it"),
            ("Fix the Draft: page", "Fix the Draft: page"),
            ("\u{e9}t\u{e9}", "\u{e9}t\u{e9}"),
        ] {
            assert_eq!(without_draft_marks(title), expected);
        }
    }

    #[test]
    fn a_hidden_pipeline_is_told_apart_from_none() {
        let read = |mut request: Value| {
            let fields = json!({
                "title": "t", "state": "opened", "source_branch": "b", "target_branch": "main",
                "target_project_id": 1,
            });
            request
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            serde_json::from_value::<RawRequest>(request)
                .unwrap()
                .head_pipeline
        };
        assert!(matches!(read(json!({})), Seen::Hidden));
        assert!(matches!(
            read(json!({"head_pipeline": null})),
            Seen::Shown(None)
        ));
    }

    #[test]
    fn a_merge_is_refused_only_when_gitlab_surely_did_not_merge() {
        let reply = |status: Option<u16>, was_sent: bool| {
            merge_reply(Failure {
                error: Error::TimedOut { host: HOST },
                status,
                was_sent,
            })
        };
        for status in [400, 401, 403, 404, 405, 409, 422, 429] {
            assert!(
                matches!(reply(Some(status), true), MergeReply::Refused(_)),
                "{status}"
            );
        }
        for status in [301, 408, 418, 500, 502, 503, 504] {
            assert!(
                matches!(reply(Some(status), true), MergeReply::Unclear),
                "{status}"
            );
        }
        assert!(matches!(reply(None, false), MergeReply::Refused(_)));
        assert!(matches!(reply(None, true), MergeReply::Unclear));
    }

    #[test]
    fn a_merge_request_address_names_its_project_and_number() {
        let url = "https://gitlab.com/acme/tools/demo/-/merge_requests/12";
        let (page, number) = split_request_url(url).unwrap();
        assert_eq!(page, "https://gitlab.com/acme/tools/demo");
        assert_eq!(request_url(page, number), url);
        assert_eq!(encoded("acme/tools/demo.x"), "acme%2Ftools%2Fdemo.x");
        for other in [
            "https://github.com/acme/demo/pull/1",
            "https://gitlab.com/acme/demo/-/merge_requests/new",
            "https://gitlab.com/acme/demo/-/issues/1",
        ] {
            assert!(!is_request_url(other), "{other}");
        }
    }
}
