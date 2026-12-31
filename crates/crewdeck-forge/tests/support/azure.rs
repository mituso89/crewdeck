#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use crewdeck_store::Store;
use crewdeck_types::{CodeHostKind, KeyAnswer, KeyLink, KeyRefusal, KeySource, Keys, SecretText};
use serde_json::{Value, json};

pub const TOKEN: &str = "example-token-1";
const SIGN_IN: &str = "Basic OmV4YW1wbGUtdG9rZW4tMQ==";
const PROJECT: &str = "My%20Shop";
const REPOSITORY: &str = "/My%20Shop/_apis/git/repositories/web";
const QUEUED_AT: &str = "2026-12-29T00:00:00Z";
const PROJECT_ID: &str = "11111111-2222-3333-4444-555555555555";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnComplete {
    Merge,
    MergeLater {
        reads: u32,
    },
    FailLater {
        reads: u32,
        status: &'static str,
    },
    MergeLaterAfterPush {
        reads: u32,
    },
    AnswerFailure {
        status: &'static str,
        message: &'static str,
    },
    Drop,
    MergeThenFail,
    Fail,
    Forbid,
    Move,
}

#[derive(Debug)]
pub struct Azure {
    organization: String,
    pub remote: PathBuf,
    pub request: Option<Value>,
    pub earlier: Vec<Value>,
    pub created: Vec<Value>,
    pub changes: Vec<(u64, Value)>,
    pub on_complete: OnComplete,
    pub fail_create: bool,
    pub evaluations: Vec<Value>,
    pub request_statuses: Vec<Value>,
    pub commit_statuses: Vec<Value>,
    pub iterations: Vec<Value>,
    pub fork_first: bool,
    pub accepts_token: bool,
    pub shows_sign_in_page: bool,
    pub completions: Vec<Value>,
    pub calls: Vec<String>,
    queued: Option<(u32, Option<&'static str>)>,
}

#[derive(Debug, Clone)]
pub struct FakeAzure {
    pub address: String,
    state: Arc<Mutex<Azure>>,
}

impl FakeAzure {
    pub async fn start(remote: PathBuf) -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let organization = format!("scripted-{}", listener.local_addr().unwrap().port());
        let address = format!("dev.azure.com/{organization}");
        let state = Arc::new(Mutex::new(Azure {
            organization,
            remote,
            request: None,
            earlier: Vec::new(),
            created: Vec::new(),
            changes: Vec::new(),
            on_complete: OnComplete::Merge,
            fail_create: false,
            evaluations: Vec::new(),
            request_statuses: Vec::new(),
            commit_statuses: Vec::new(),
            iterations: Vec::new(),
            fork_first: false,
            accepts_token: true,
            shows_sign_in_page: false,
            completions: Vec::new(),
            calls: Vec::new(),
            queued: None,
        }));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&state));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { address, state }
    }

    pub fn origin(&self) -> String {
        format!("https://{}/{PROJECT}/_git/web", self.address)
    }

    pub fn request_url(&self) -> String {
        format!("{}/pullrequest/7", self.origin())
    }

    pub async fn connect(&self, store: &Store) -> Keys {
        let link = KeyLink {
            service: "Azure DevOps".to_owned(),
            name: self.address.clone(),
        };
        store
            .writer()
            .save_code_host(
                CodeHostKind::AzureDevOps,
                self.address.clone(),
                link.clone(),
            )
            .await
            .unwrap();
        Keys::new(Arc::new(OneKey(link)))
    }

    pub fn lock(&self) -> MutexGuard<'_, Azure> {
        self.state.lock().unwrap()
    }

    pub fn set(&self, field: &str, value: Value) {
        self.lock().request.as_mut().unwrap()[field] = value;
    }
}

struct OneKey(KeyLink);

impl KeySource for OneKey {
    fn key<'a>(&'a self, link: &'a KeyLink) -> KeyAnswer<'a> {
        Box::pin(async move {
            if *link == self.0 {
                Ok(SecretText::new(TOKEN.to_owned()))
            } else {
                Err(KeyRefusal::Missing(link.clone()))
            }
        })
    }
}

impl Azure {
    fn head(&self) -> String {
        let branch = &self.request.as_ref().unwrap()["sourceRefName"];
        self.commit_at(branch.as_str().unwrap())
    }

    fn commit_at(&self, branch: &str) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["rev-parse", branch])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn push_main_to_the_branch(&self) {
        let branch = self.request.as_ref().unwrap()["sourceRefName"]
            .as_str()
            .unwrap()
            .to_owned();
        let updated = Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["update-ref", &branch, "refs/heads/main"])
            .status()
            .unwrap();
        assert!(updated.success());
    }

    fn complete(&mut self) {
        let request = self.request.as_mut().unwrap();
        request["status"] = json!("completed");
        request["mergeStatus"] = json!("succeeded");
    }

    fn queue(&mut self, reads: u32, failure: Option<&'static str>) {
        self.queued = Some((reads, failure));
        let request = self.request.as_mut().unwrap();
        request["mergeStatus"] = json!("queued");
        request["completionQueueTime"] = json!(QUEUED_AT);
    }

    fn end_queued(&mut self, failure: Option<&'static str>) {
        self.queued = None;
        let request = self.request.as_mut().unwrap();
        match failure {
            None => self.complete(),
            Some(status) => request["mergeStatus"] = json!(status),
        }
    }

    fn patch(&mut self, body: Value) -> Response {
        let sent = body["lastMergeSourceCommit"]["commitId"].clone();
        self.completions.push(body);
        if self.on_complete == OnComplete::Move || sent != json!(self.head()) {
            return refusal(
                StatusCode::CONFLICT,
                "TF401192: The source branch has been modified since the last merge attempt.",
                "GitPullRequestStaleException",
            );
        }
        match self.on_complete {
            OnComplete::Merge | OnComplete::Move => self.complete(),
            OnComplete::MergeLater { reads } => self.queue(reads, None),
            OnComplete::FailLater { reads, status } => self.queue(reads, Some(status)),
            OnComplete::MergeLaterAfterPush { reads } => {
                self.queue(reads, None);
                self.push_main_to_the_branch();
            }
            OnComplete::AnswerFailure { status, message } => {
                let mut answer = self.request.clone().unwrap();
                answer["mergeStatus"] = json!(status);
                answer["mergeFailureMessage"] = json!(message);
                answer["completionQueueTime"] = json!(QUEUED_AT);
                return axum::Json(answer).into_response();
            }
            OnComplete::Drop => {}
            OnComplete::MergeThenFail => {
                self.complete();
                return StatusCode::BAD_GATEWAY.into_response();
            }
            OnComplete::Fail => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            OnComplete::Forbid => {
                self.request.as_mut().unwrap()["mergeStatus"] = json!("rejectedByPolicy");
                return refusal(
                    StatusCode::FORBIDDEN,
                    "This pull request requires an explicit override to bypass policies that aren't currently passing.",
                    "GitPullRequestUpdateRejectedByPolicyException",
                );
            }
        }
        axum::Json(self.request.clone().unwrap()).into_response()
    }

    fn read(&mut self) -> Value {
        match self.queued {
            Some((0, failure)) => self.end_queued(failure),
            Some((left, failure)) => self.queued = Some((left - 1, failure)),
            None => {}
        }
        self.request.clone().unwrap()
    }

    fn create(&mut self, body: &Value) -> Response {
        self.created.push(body.clone());
        self.earlier.extend(self.request.take());
        self.request = Some(json!({
            "pullRequestId": 7 + self.earlier.len(),
            "status": "active",
            "title": body["title"],
            "description": body["description"],
            "isDraft": body["isDraft"] == true,
            "mergeStatus": "succeeded",
            "sourceRefName": body["sourceRefName"],
            "targetRefName": body["targetRefName"],
            "reviewers": [],
            "repository": { "id": "r", "name": "web", "project": { "id": PROJECT_ID } },
        }));
        let head = self.head();
        self.request.as_mut().unwrap()["lastMergeSourceCommit"] = json!({ "commitId": head });
        if self.fail_create {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        axum::Json(self.request.clone().unwrap()).into_response()
    }

    fn change(&mut self, number: u64, change: Value) -> Response {
        let current = self.earlier.iter_mut().chain(&mut self.request);
        let request = current
            .into_iter()
            .find(|request| request["pullRequestId"] == number)
            .unwrap();
        for (field, value) in change.as_object().unwrap() {
            request[field] = value.clone();
        }
        let answer = axum::Json(request.clone()).into_response();
        self.changes.push((number, change));
        answer
    }

    fn listed(&self, query: &str) -> Vec<Value> {
        let asks = |request: &Value, name: &str, field: &str| {
            let reference = request[field].as_str().unwrap().replace('/', "%2F");
            query
                .split('&')
                .filter_map(|part| part.split_once('='))
                .filter(|(asked, _)| *asked == format!("searchCriteria.{name}"))
                .all(|(_, wanted)| wanted == reference)
        };
        let Some(request) = self.earlier.iter().chain(&self.request).find(|request| {
            request["status"] == "active"
                && asks(request, "sourceRefName", "sourceRefName")
                && asks(request, "targetRefName", "targetRefName")
        }) else {
            return Vec::new();
        };
        let mut fork = request.clone();
        fork["pullRequestId"] = json!(6);
        fork["forkSource"] = json!({ "name": "refs/heads/other" });
        if self.fork_first {
            vec![fork, request.clone()]
        } else {
            vec![request.clone()]
        }
    }
}

fn refusal(status: StatusCode, message: &str, kind: &str) -> Response {
    (
        status,
        axum::Json(json!({ "$id": "1", "message": message, "typeKey": kind, "errorCode": 0 })),
    )
        .into_response()
}

fn list(values: &[Value]) -> Response {
    axum::Json(json!({ "count": values.len(), "value": values })).into_response()
}

async fn answer(
    State(state): State<Arc<Mutex<Azure>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut azure = state.lock().unwrap();
    let query = uri.query().unwrap_or_default();
    let path = uri
        .path()
        .strip_prefix(&format!("/{}", azure.organization))
        .unwrap_or_else(|| panic!("another organization {uri}"));
    azure.calls.push(format!("{method} {path}?{query}"));
    assert!(query.contains("api-version=7.1"), "{uri}");
    if azure.shows_sign_in_page {
        let page = "<html>Sign in</html>";
        return (StatusCode::NON_AUTHORITATIVE_INFORMATION, page).into_response();
    }
    if !azure.accepts_token || headers.get(header::AUTHORIZATION).unwrap() != SIGN_IN {
        return if headers.contains_key("x-tfs-fedauthredirect") {
            StatusCode::UNAUTHORIZED.into_response()
        } else {
            (StatusCode::FOUND, [(header::LOCATION, "/_signin")]).into_response()
        };
    }
    if path == "/_apis/git/repositories" {
        return list(&[]);
    }
    if path == "/My%20Shop/_apis/policy/evaluations" {
        assert!(
            query.contains("vstfs%3A%2F%2F%2FCodeReview%2FCodeReviewId%2F")
                && query.contains(PROJECT_ID),
            "{query}"
        );
        return list(&azure.evaluations);
    }
    let path = path
        .strip_prefix(REPOSITORY)
        .unwrap_or_else(|| panic!("unexpected address {uri}"));
    let body = || serde_json::from_slice::<Value>(&body).unwrap();
    let earlier = azure.earlier.len();
    let earlier = (0..earlier).find(|index| {
        let id = &azure.earlier[*index]["pullRequestId"];
        path == format!("/pullrequests/{id}")
    });
    let current = azure
        .request
        .as_ref()
        .map(|request| request["pullRequestId"].clone())
        .unwrap_or_default();
    let current_page = format!("/pullrequests/{current}");
    let current_rules = format!("/pullRequests/{current}/");
    if let Some(rest) = path.strip_prefix(&current_rules) {
        return match rest {
            "statuses" => list(&azure.request_statuses),
            "iterations" => list(&azure.iterations),
            _ => panic!("unexpected call {uri}"),
        };
    }
    match (method, path) {
        (Method::GET, "/pullrequests") => list(&azure.listed(query)),
        (Method::POST, "/pullrequests") => azure.create(&body()),
        (Method::GET, _) if earlier.is_some() => {
            axum::Json(azure.earlier[earlier.unwrap()].clone()).into_response()
        }
        (Method::GET, path) if path.starts_with("/pullRequests/") => list(&[]),
        (Method::GET, path) if path == current_page => axum::Json(azure.read()).into_response(),
        (Method::PATCH, path) if body().get("completionOptions").is_none() => {
            let number = path.rsplit_once('/').unwrap().1.parse().unwrap();
            azure.change(number, body())
        }
        (Method::PATCH, path) if path == current_page => azure.patch(body()),
        (Method::GET, "/refs") => {
            let filter = query
                .split('&')
                .find_map(|part| part.strip_prefix("filter="))
                .unwrap()
                .replace("%2F", "/");
            let name = format!("refs/{filter}");
            let longer = format!("{name}-more");
            let head = azure.commit_at(&name);
            list(&[
                json!({ "name": longer, "objectId": "0".repeat(40) }),
                json!({ "name": name, "objectId": head }),
            ])
        }
        (Method::GET, path) if path.starts_with("/commits/") => {
            let mut requests = azure.earlier.iter().chain(&azure.request);
            let is_head = |request: &Value| {
                path.contains(&azure.commit_at(request["sourceRefName"].as_str().unwrap()))
            };
            assert!(requests.any(is_head), "{path}");
            list(&azure.commit_statuses)
        }
        (method, _) => panic!("unexpected call {method} {uri}"),
    }
}
