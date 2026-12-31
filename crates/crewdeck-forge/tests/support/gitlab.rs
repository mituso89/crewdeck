#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use crewdeck_store::Store;
use crewdeck_types::{CodeHostKind, KeyAnswer, KeyLink, KeyRefusal, KeySource, Keys, SecretText};
use serde_json::{Value, json};

pub const TOKEN: &str = "glpat-throwaway-test-token";
pub const PROJECT: &str = "acme/tools/demo";
const API_PROJECT: &str = "/api/v4/projects/acme%2Ftools%2Fdemo";
const FIRST_NUMBER: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnMerge {
    Merge,
    Answer(u16),
    MergeAndLoseTheAnswer,
    AcceptAndMove,
    Hang,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub body: Value,
}

pub struct Script {
    remote: PathBuf,
    pub requests: Vec<Value>,
    pub project: Value,
    pub statuses: Value,
    pub parents: Vec<String>,
    pub on_merge: OnMerge,
    pub lose_create_answer: bool,
    pub refuse_create: Vec<Value>,
    pub refuse_all: Option<(u16, Value)>,
    pub calls: Vec<Call>,
}

#[derive(Clone)]
pub struct FakeGitLab {
    pub address: String,
    script: Arc<Mutex<Script>>,
}

impl FakeGitLab {
    pub async fn start(remote: PathBuf) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let fake = Self {
            address,
            script: Arc::new(Mutex::new(Script {
                remote,
                requests: Vec::new(),
                project: json!({
                    "squash_option": "default_off",
                    "merge_trains_enabled": null,
                    "merge_method": "merge",
                    "remove_source_branch_after_merge": true
                }),
                statuses: json!([]),
                parents: Vec::new(),
                on_merge: OnMerge::Merge,
                lose_create_answer: false,
                refuse_create: Vec::new(),
                refuse_all: None,
                calls: Vec::new(),
            })),
        };
        let app = Router::new().fallback(answer).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        fake
    }

    pub fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap()
    }

    pub fn origin(&self) -> String {
        format!("{}/{PROJECT}.git", self.address)
    }

    pub fn request_url(&self) -> String {
        format!("{}/{PROJECT}/-/merge_requests/{FIRST_NUMBER}", self.address)
    }

    pub fn set(&self, field: &str, value: Value) {
        self.script().requests[0][field] = value;
    }

    pub fn calls(&self, method: &Method, end: &str) -> Vec<Call> {
        self.script()
            .calls
            .iter()
            .filter(|call| call.method == *method && call.path.ends_with(end))
            .cloned()
            .collect()
    }

    pub async fn connect(&self, store: &Store) -> Keys {
        let link = KeyLink {
            service: "GitLab".to_owned(),
            name: self.address.clone(),
        };
        store
            .writer()
            .save_code_host(CodeHostKind::GitLab, self.address.clone(), link.clone())
            .await
            .unwrap();
        Keys::new(Arc::new(OneKey(link)))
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

pub fn pipeline(sha: &str, status: &str) -> Value {
    json!({
        "id": 31, "iid": 1, "project_id": 5, "sha": sha, "ref": "crewdeck/task/one",
        "status": status, "source": "push",
        "web_url": "https://gitlab.example.test/acme/tools/demo/-/pipelines/31"
    })
}

async fn answer(State(fake): State<FakeGitLab>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 1024 * 1024)
        .await
        .unwrap_or_else(|_| Bytes::new());
    let call = Call {
        method: parts.method,
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().unwrap_or_default().to_owned(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    let token = parts.headers.get("private-token");
    let signed_in = token.is_some_and(|token| token == TOKEN);
    let (reply, wait) = fake.script().answer(&call, signed_in);
    if wait {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    reply
}

fn said(status: u16, answer: &Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        answer.to_string(),
    )
        .into_response()
}

impl Script {
    fn answer(&mut self, call: &Call, signed_in: bool) -> (Response, bool) {
        self.calls.push(call.clone());
        if !signed_in {
            return (said(401, &json!({"message": "401 Unauthorized"})), false);
        }
        if let Some((status, answer)) = &self.refuse_all {
            return (said(*status, answer), false);
        }
        let Some(path) = call.path.strip_prefix(API_PROJECT) else {
            let answer = match (call.path.as_str(), call.query.as_str()) {
                ("/api/v4/user", _) => said(200, &json!({"id": 11, "username": "tester"})),
                ("/api/v4/users", "username=mona") => said(200, &json!([{"id": 12}])),
                ("/api/v4/users", _) => said(200, &json!([])),
                _ => said(404, &json!({"message": "404 Project Not Found"})),
            };
            return (answer, false);
        };
        let reply = match (call.method.as_str(), path) {
            ("GET", "") => said(200, &self.project),
            ("GET", "/merge_requests") => {
                let open = self
                    .requests
                    .iter()
                    .filter(|request| request["state"] == "opened" && asks_for(call, request))
                    .collect::<Vec<_>>();
                said(200, &json!(open))
            }
            ("POST", "/merge_requests") => return self.create(call),
            ("GET", path) if path.starts_with("/merge_requests/") => match self.at(path) {
                Some(at) => said(200, &self.requests[at]),
                None => said(404, &json!({"message": "404 Not found"})),
            },
            ("PUT", path) if path.ends_with("/merge") => return self.merge(call, path),
            ("PUT", path) => self.change(call, path),
            ("GET", path) if path.ends_with("/statuses") => said(200, &self.statuses),
            ("GET", path) if path.starts_with("/repository/commits/") => {
                said(200, &json!({"parent_ids": self.parents}))
            }
            _ => said(404, &json!({"error": "404 Not Found"})),
        };
        (reply, false)
    }

    fn at(&self, path: &str) -> Option<usize> {
        let number = path
            .strip_prefix("/merge_requests/")?
            .split('/')
            .next()?
            .parse()
            .ok()?;
        self.requests
            .iter()
            .position(|request| request["iid"].as_u64() == Some(number))
    }

    fn create(&mut self, call: &Call) -> (Response, bool) {
        if let Some(message) = self.refuse_create.pop() {
            return (said(400, &json!({"message": message})), false);
        }
        let branch = call.body["source_branch"].as_str().unwrap();
        let same_branch = |request: &&Value| {
            request["state"] == "opened"
                && request["source_branch"] == branch
                && request["target_branch"] == call.body["target_branch"]
        };
        if let Some(open) = self.requests.iter().find(same_branch) {
            let message = format!(
                "Another open merge request already exists for this source branch: !{}",
                open["iid"]
            );
            return (said(409, &json!({"message": [message]})), false);
        }
        let sha = remote_git(&self.remote, &["rev-parse", branch]);
        let number = FIRST_NUMBER + self.requests.len();
        let title = call.body["title"].as_str().unwrap();
        let request = json!({
            "iid": number, "title": title, "state": "opened", "draft": title.starts_with("Draft:"), "sha": sha,
            "source_branch": branch, "target_branch": call.body["target_branch"],
            "source_project_id": 5, "target_project_id": 5, "has_conflicts": false,
            "detailed_merge_status": "mergeable", "merge_when_pipeline_succeeds": false,
            "user": {"can_merge": true}, "head_pipeline": pipeline(&sha, "success"),
            "web_url": format!("https://another-name.example.test/acme/tools/demo/-/merge_requests/{number}")
        });
        self.requests.push(request.clone());
        if self.lose_create_answer {
            return (said(502, &json!("Bad gateway")), false);
        }
        (said(201, &request), false)
    }

    fn change(&mut self, call: &Call, path: &str) -> Response {
        let Some(at) = self.at(path) else {
            return said(404, &json!({"message": "404 Not found"}));
        };
        let request = &mut self.requests[at];
        if let Some(title) = call.body["title"].as_str() {
            request["title"] = json!(title);
            request["draft"] = json!(title.starts_with("Draft:"));
        }
        if call.body["state_event"] == "close" {
            request["state"] = json!("closed");
        }
        said(200, request)
    }

    fn merge(&mut self, call: &Call, path: &str) -> (Response, bool) {
        let at = self.at(path).unwrap();
        let request = &mut self.requests[at];
        if let OnMerge::Answer(status) = self.on_merge {
            return (
                said(status, &json!({"message": "refused by the test"})),
                false,
            );
        }
        if self.on_merge == OnMerge::Hang {
            return (said(200, request), true);
        }
        if call.body["sha"] != request["sha"] {
            let answer = json!({"message": "SHA does not match HEAD of source branch: other"});
            return (said(409, &answer), false);
        }
        if self.on_merge == OnMerge::AcceptAndMove {
            request["sha"] = json!("e".repeat(40));
            return (said(200, request), false);
        }
        squash_and_merge(&self.remote, request);
        request["state"] = json!("merged");
        request["detailed_merge_status"] = json!("not_open");
        if self.on_merge == OnMerge::MergeAndLoseTheAnswer {
            return (said(504, &json!("Gateway timeout")), false);
        }
        (said(200, request), false)
    }
}

fn asks_for(call: &Call, request: &Value) -> bool {
    let asks = |name: &str| {
        let branch = request[name].as_str().unwrap().replace('/', "%2F");
        call.query
            .split('&')
            .filter_map(|part| part.split_once('='))
            .filter(|(asked, _)| *asked == name)
            .all(|(_, wanted)| wanted == branch)
    };
    asks("source_branch") && asks("target_branch")
}

fn squash_and_merge(remote: &Path, request: &Value) {
    let text = |field: &str| request[field].as_str().unwrap();
    let (head, title) = (text("sha"), text("title"));
    let target = format!("refs/heads/{}", text("target_branch"));
    let start = remote_git(remote, &["merge-base", &target, head]);
    let work = format!("{head}^{{tree}}");
    let squashed = remote_git(remote, &["commit-tree", "-p", &start, "-m", title, &work]);
    let tree = remote_git(remote, &["merge-tree", "--write-tree", &target, &squashed]);
    let merged = remote_git(
        remote,
        &[
            "commit-tree",
            "-p",
            &target,
            "-p",
            &squashed,
            "-m",
            "Merge branch",
            &tree,
        ],
    );
    remote_git(remote, &["update-ref", &target, &merged]);
}

fn remote_git(remote: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(remote)
        .args(["-c", "user.name=GitLab"])
        .args(["-c", "user.email=gitlab@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
