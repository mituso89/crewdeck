mod address;
mod policy;
pub(crate) mod work_items;

use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_types::{PULL_REQUEST_CLOSED_REASON, PULL_REQUEST_MERGED_REASON, SecretText};
use reqwest::Method;
use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::connection::{Connection, Connections};
use crate::host::{
    BranchRule, CodeHost, HostCall, HostWords, MergeReply, NewPullRequest, TemplatePlace,
};
use crate::pr::{
    CheckResult, MergeAnswer, MergeReadiness, PullRequest, PullRequestState, ReviewDecision,
};
use crate::web::{self, Failure, WebApi};
use crate::{Error, Result};
use policy::{Evaluation, Status};

pub(crate) use address::{
    Repository, is_azure_host, is_request_url, organization_address, project_name,
};

#[cfg(feature = "scripted-azure")]
const NO_SERVER_PORT: u16 = 0;
const HOST: &str = "Azure DevOps";
const API_FOLDER: &str = "_apis";
const VERSION: (&str, &str) = ("api-version", "7.1");
const EVALUATIONS_VERSION: (&str, &str) = ("api-version", "7.1-preview.1");
const NO_SIGN_IN_PAGE: HeaderName = HeaderName::from_static("x-tfs-fedauthredirect");
const BRANCH: &str = "refs/heads/";
const WAITING_FOR_AUTHOR: i32 = -5;

impl HostWords {
    pub const AZURE_DEVOPS: Self = Self {
        host: HOST,
        request: "pull request",
        request_title: "Pull request",
        number_mark: '!',
        closed_reason: PULL_REQUEST_CLOSED_REASON,
        merged_reason: PULL_REQUEST_MERGED_REASON,
    };
}

#[derive(Debug, Clone)]
pub(crate) struct AzureDevOps {
    pub(crate) connections: Connections,
    pub(crate) timeout: Duration,
}

struct Project {
    api: WebApi,
    repository: String,
}

impl CodeHost for AzureDevOps {
    fn words(&self) -> HostWords {
        HostWords::AZURE_DEVOPS
    }

    fn merges_in_background(&self) -> bool {
        true
    }

    fn reports_behind(&self) -> bool {
        false
    }

    fn find<'a>(
        &'a self,
        _dir: &'a Path,
        repo: &'a str,
        branch: &'a str,
        base: Option<&'a str>,
    ) -> HostCall<'a, Result<Option<String>>> {
        Box::pin(async move {
            let source = format!("{BRANCH}{branch}");
            let target = base.map(|base| format!("{BRANCH}{base}"));
            let mut query = vec![
                ("searchCriteria.status", "active"),
                ("searchCriteria.sourceRefName", source.as_str()),
            ];
            if let Some(target) = &target {
                query.push(("searchCriteria.targetRefName", target));
            }
            let open: List<RawListed> = self
                .project(repo)
                .await?
                .get("/pullrequests", &query)
                .await?;
            Ok(open
                .value
                .into_iter()
                .find(|request| request.fork_source.is_none() && request.source_ref_name == source)
                .map(|request| address::request_url(repo, request.pull_request_id)))
        })
    }

    fn create<'a>(
        &'a self,
        _dir: &'a Path,
        repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>> {
        Box::pin(async move {
            let mut request = json!({
                "sourceRefName": format!("{BRANCH}{}", new.branch),
                "targetRefName": format!("{BRANCH}{}", new.base),
                "title": new.title,
                "description": new.body,
            });
            if new.draft {
                request["isDraft"] = json!(true);
            }
            if let Some(label) = new.label {
                request["labels"] = json!([{ "name": label }]);
            }
            let created: RawCreated = self
                .project(repo)
                .await?
                .send(Method::POST, "/pullrequests", &request)
                .await?;
            Ok(address::request_url(repo, created.pull_request_id))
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
                .send::<RawCompletion>(
                    Method::PATCH,
                    &format!("/pullrequests/{number}"),
                    &json!({
                        "status": "completed",
                        "lastMergeSourceCommit": { "commitId": head },
                        "completionOptions": {
                            "mergeStrategy": "squash",
                            "bypassPolicy": false,
                            "deleteSourceBranch": false,
                            "transitionWorkItems": false,
                        },
                    }),
                )
                .await;
            match sent {
                Ok(completion) if completion.was_dropped() => {
                    MergeReply::Refused(Error::MergeNotStarted {
                        host: HOST,
                        failure: completion.failure(),
                    })
                }
                Ok(_) => MergeReply::Accepted,
                Err(failure) => merge_reply(failure),
            }
        })
    }

    fn mark_ready<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(self.change(url, json!({ "isDraft": false })))
    }

    fn close<'a>(&'a self, _dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(self.change(url, json!({ "status": "abandoned" })))
    }

    fn template(&self) -> TemplatePlace {
        TemplatePlace {
            paths: &[
                ".azuredevops/pull_request_template.md",
                ".vsts/pull_request_template.md",
                "docs/pull_request_template.md",
                "pull_request_template.md",
            ],
            most_bytes: 3_500,
        }
    }

    fn branch_rule<'a>(
        &'a self,
        _dir: &'a Path,
        _url: &'a str,
    ) -> HostCall<'a, Result<BranchRule>> {
        Box::pin(async { Ok(BranchRule::Unknown) })
    }
}

impl AzureDevOps {
    pub(crate) fn new(connections: Connections) -> Self {
        Self {
            connections,
            timeout: web::ANSWER_TIMEOUT,
        }
    }

    async fn project(&self, page: &str) -> Result<Project> {
        let Connection { address, token } = self.connections.of_page(page).await?;
        let Repository { project, name, .. } = Repository::from_page(&address, page)
            .ok_or_else(|| malformed(format!("`{page}` is not the address of a repository")))?;
        Ok(Project {
            api: api(
                &address,
                &format!("{project}/{API_FOLDER}"),
                &token,
                self.timeout,
            )?,
            repository: format!("git/repositories/{name}"),
        })
    }

    async fn request(&self, url: &str) -> Result<(Project, u64)> {
        let (page, number) = address::split_request_url(url)
            .ok_or_else(|| malformed(format!("`{url}` is not the address of a pull request")))?;
        Ok((self.project(page).await?, number))
    }

    async fn change(&self, url: &str, change: Value) -> Result<()> {
        let (project, number) = self.request(url).await?;
        let _: RawCreated = project
            .send(Method::PATCH, &format!("/pullrequests/{number}"), &change)
            .await?;
        Ok(())
    }

    async fn view(&self, url: &str) -> Result<PullRequest> {
        let (project, number) = self.request(url).await?;
        let raw: RawRequest = project.get(&format!("/pullrequests/{number}"), &[]).await?;
        let state = request_state(&raw.status);
        let merged_from = raw
            .last_merge_source_commit
            .as_ref()
            .map(|commit| commit.commit_id.clone())
            .filter(|commit| !commit.is_empty());
        let branch_head = if state == PullRequestState::Open && raw.fork_source.is_none() {
            project.branch_head(&raw.source_ref_name).await?
        } else {
            None
        };
        let head = branch_head
            .or_else(|| merged_from.clone())
            .ok_or_else(|| malformed("the pull request has no commit".to_owned()))?;
        let is_current = merged_from.as_ref() == Some(&head);
        let rules = if state == PullRequestState::Open {
            project.rules(&raw, number, &head).await?
        } else {
            Rules::default()
        };
        let changes_requested = raw
            .reviewers
            .iter()
            .any(|reviewer| reviewer.vote <= WAITING_FOR_AUTHOR);
        Ok(PullRequest {
            number,
            merge_failed: state == PullRequestState::Open
                && is_current
                && raw.merge_status.as_deref().is_some_and(is_failure),
            url: url.to_owned(),
            readiness: MergeReadiness {
                draft: raw.is_draft,
                merges_by_itself: raw.auto_complete_set_by.is_some(),
                needs_queue: false,
                conflicts: raw.merge_status.as_deref() == Some("conflicts"),
                may_merge: true,
                squash_allowed: policy::squash_allowed(&rules.evaluations),
                review: if changes_requested {
                    ReviewDecision::ChangesRequested
                } else {
                    policy::review(&rules.evaluations)
                },
                answer: merge_answer(&raw, is_current),
            },
            title: raw.title,
            state,
            head,
            branch: short_branch(&raw.source_ref_name),
            base: short_branch(&raw.target_ref_name),
            cross_repository: raw.fork_source.is_some(),
            checks: rules.checks,
            words: HostWords::AZURE_DEVOPS,
        })
    }
}

impl Project {
    async fn get<T: DeserializeOwned>(
        &self,
        what: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Failure> {
        let query = [query, &[VERSION]].concat();
        self.api
            .get(&format!("{}{what}", self.repository), &query)
            .await
    }

    async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        what: &str,
        body: &Value,
    ) -> Result<T, Failure> {
        let path = format!("{}{what}", self.repository);
        self.api.ask(method, &path, &[VERSION], Some(body)).await
    }

    async fn rules(&self, raw: &RawRequest, number: u64, head: &str) -> Result<Rules> {
        let artifact = format!(
            "vstfs:///CodeReview/CodeReviewId/{}/{number}",
            raw.repository.project.id
        );
        let about_request = [("artifactId", artifact.as_str()), EVALUATIONS_VERSION];
        let on_request = format!("/pullRequests/{number}/statuses");
        let on_commit = format!("/commits/{head}/statuses");
        let (evaluations, on_request, on_commit) = tokio::try_join!(
            self.api
                .get::<List<Evaluation>>("policy/evaluations", &about_request),
            self.get::<List<Status>>(&on_request, &[]),
            self.get::<List<Status>>(&on_commit, &[("latestOnly", "true"), ("top", "1000")]),
        )?;
        let on_request = self.of_commit(on_request.value, number, head).await?;
        let checks = policy::checks(&evaluations.value, on_request, on_commit.value);
        Ok(Rules {
            evaluations: evaluations.value,
            checks,
        })
    }

    async fn of_commit(
        &self,
        statuses: Vec<Status>,
        number: u64,
        head: &str,
    ) -> Result<Vec<Status>> {
        if statuses.iter().all(|status| status.iteration().is_none()) {
            return Ok(statuses);
        }
        let pushes: List<Iteration> = self
            .get(&format!("/pullRequests/{number}/iterations"), &[])
            .await?;
        let current = pushes
            .value
            .iter()
            .filter(|push| push.source_ref_commit.commit_id == head)
            .map(|push| push.id)
            .max();
        Ok(statuses
            .into_iter()
            .filter(|status| status.iteration().is_none_or(|push| Some(push) == current))
            .collect())
    }

    async fn branch_head(&self, reference: &str) -> Result<Option<String>> {
        let Some(name) = reference.strip_prefix("refs/") else {
            return Ok(None);
        };
        let refs: List<RawRef> = self.get("/refs", &[("filter", name)]).await?;
        Ok(refs
            .value
            .into_iter()
            .find(|found| found.name == reference)
            .map(|found| found.object_id))
    }
}

pub(crate) async fn check_token(
    address: &str,
    token: &SecretText,
    timeout: Duration,
) -> Result<()> {
    let _: List<Value> = api(address, API_FOLDER, token, timeout)?
        .get("git/repositories", &[VERSION])
        .await?;
    Ok(())
}

fn api(address: &str, folder: &str, token: &SecretText, timeout: Duration) -> Result<WebApi> {
    #[cfg(feature = "scripted-azure")]
    let address = &scripted_server(address);
    let sign_in = format!("Basic {}", BASE64.encode(format!(":{}", token.reveal())));
    Ok(WebApi::new(
        HOST,
        address,
        folder,
        AUTHORIZATION,
        &SecretText::new(sign_in),
        timeout,
    )?
    .with_header(NO_SIGN_IN_PAGE, HeaderValue::from_static("Suppress")))
}

#[cfg(feature = "scripted-azure")]
fn scripted_server(address: &str) -> String {
    let port = address
        .strip_prefix("dev.azure.com/scripted-")
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap_or(NO_SERVER_PORT);
    format!("http://127.0.0.1:{port}/scripted-{port}")
}

fn malformed(detail: String) -> Error {
    Error::MalformedAnswer { host: HOST, detail }
}

fn merge_reply(failure: Failure) -> MergeReply {
    if !failure.proves_nothing_happened() {
        return MergeReply::Unclear;
    }
    MergeReply::Refused(match failure.error {
        Error::NotPermitted { host, stderr, .. } => Error::HostRefused {
            host,
            status: 403,
            stderr,
        },
        error => error,
    })
}

#[derive(Default)]
struct Rules {
    evaluations: Vec<Evaluation>,
    checks: Vec<CheckResult>,
}

#[derive(Debug, Deserialize)]
struct List<T> {
    value: Vec<T>,
}

fn merge_answer(raw: &RawRequest, is_current: bool) -> MergeAnswer {
    match raw.merge_status.as_deref() {
        None | Some("queued" | "notSet") => MergeAnswer::Undecided,
        Some(_) if !is_current => MergeAnswer::Undecided,
        Some("succeeded") => MergeAnswer::Ready,
        Some(status) => match merge_state(status, raw.merge_failure_message.as_deref()) {
            state if state == "rejectedByPolicy" => MergeAnswer::Blocked,
            state => MergeAnswer::Other(state),
        },
    }
}

fn merge_state(status: &str, message: Option<&str>) -> String {
    let message = crate::text::command_message(message.unwrap_or_default());
    match message.trim_end_matches('.') {
        "" => status.to_owned(),
        message => format!("{status}: {message}"),
    }
}

fn is_failure(merge_status: &str) -> bool {
    matches!(merge_status, "conflicts" | "rejectedByPolicy" | "failure")
}

fn request_state(status: &str) -> PullRequestState {
    match status {
        "active" => PullRequestState::Open,
        "abandoned" => PullRequestState::Closed,
        "completed" => PullRequestState::Merged,
        other => PullRequestState::Other(other.to_owned()),
    }
}

fn short_branch(reference: &str) -> String {
    reference
        .strip_prefix(BRANCH)
        .unwrap_or(reference)
        .to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCreated {
    pull_request_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCompletion {
    status: String,
    merge_status: Option<String>,
    merge_failure_message: Option<String>,
    completion_queue_time: Option<String>,
}

impl RawCompletion {
    fn failure(&self) -> Option<String> {
        self.merge_status
            .as_deref()
            .filter(|status| is_failure(status))
            .map(|status| merge_state(status, self.merge_failure_message.as_deref()))
    }

    fn was_dropped(&self) -> bool {
        self.status == "active"
            && self.merge_status.as_deref().is_some_and(|status| {
                is_failure(status)
                    || (status == "succeeded" && self.completion_queue_time.is_none())
            })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawListed {
    pull_request_id: u64,
    source_ref_name: String,
    fork_source: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRequest {
    status: String,
    title: String,
    #[serde(default)]
    is_draft: bool,
    merge_status: Option<String>,
    merge_failure_message: Option<String>,
    source_ref_name: String,
    target_ref_name: String,
    last_merge_source_commit: Option<RawCommit>,
    fork_source: Option<Value>,
    auto_complete_set_by: Option<Value>,
    #[serde(default)]
    reviewers: Vec<RawReviewer>,
    repository: RawRepository,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommit {
    commit_id: String,
}

#[derive(Debug, Deserialize)]
struct RawReviewer {
    #[serde(default)]
    vote: i32,
}

#[derive(Debug, Deserialize)]
struct RawRepository {
    project: RawProject,
}

#[derive(Debug, Deserialize)]
struct RawProject {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRef {
    name: String,
    object_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Iteration {
    id: i64,
    source_ref_commit: RawCommit,
}

#[cfg(all(test, feature = "scripted-azure"))]
mod tests {
    use super::scripted_server;

    #[test]
    fn with_the_scripted_server_no_address_leads_to_the_real_host() {
        assert_eq!(
            scripted_server("dev.azure.com/scripted-4321"),
            "http://127.0.0.1:4321/scripted-4321"
        );
        for address in [
            "dev.azure.com/example",
            "dev.azure.com/scripted-",
            "dev.azure.com/scripted-1.example.com",
            "dev.azure.com/scripted-1@example.com",
            "example.visualstudio.com",
        ] {
            assert_eq!(
                scripted_server(address),
                "http://127.0.0.1:0/scripted-0",
                "{address}"
            );
        }
    }
}
