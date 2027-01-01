#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;

use crewdeck_mcp::{McpServer, SessionGrant};
use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardShape, InboxMessageBody, InboxRecipient, ReviewRequest,
    ReviewVerdict, SessionRole, TaskEventKind, TaskId, TaskState,
};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};

struct Rig {
    server: McpServer,
    store: Arc<Store>,
    _dir: tempfile::TempDir,
    project_tasks: Vec<TaskId>,
}

impl Rig {
    async fn start(task_count: usize) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).expect("store"));
        let project = store
            .writer()
            .create_project("proj", "/tmp/proj")
            .await
            .expect("project");
        let mut project_tasks = Vec::new();
        for index in 0..task_count {
            let task = store
                .writer()
                .create_task(project.id, format!("task {index}"), "brief")
                .await
                .expect("task");
            project_tasks.push(task.id);
        }
        let server = McpServer::start(Arc::clone(&store)).await.expect("server");
        Self {
            server,
            store,
            _dir: dir,
            project_tasks,
        }
    }

    fn task(&self, index: usize) -> TaskId {
        self.project_tasks[index]
    }

    async fn session(&self, task_id: TaskId) -> AgentSessionId {
        self.store
            .writer()
            .record_session(
                NewAgentSession {
                    id: AgentSessionId::new(),
                    task_id,
                    agent: AgentKind::Devin,
                    model: Some("swe-2-1-medium".to_owned()),
                    mode: None,
                    acp_session_id: format!("acp-{}", AgentSessionId::new()),
                    worktree_path: None,
                    role: SessionRole::Builder,
                    worker_location: crewdeck_types::WorkerLocation::Local,
                },
                "opening prompt".to_owned(),
            )
            .await
            .expect("session")
            .id
    }

    async fn reviewer(&self, task_id: TaskId, acp: &str) -> AgentSessionId {
        let has_builder = self
            .store
            .reader()
            .expect("reader")
            .sessions(task_id)
            .expect("sessions")
            .iter()
            .any(|session| session.role == SessionRole::Builder);
        if !has_builder {
            self.session(task_id).await;
        }
        self.store
            .writer()
            .record_review_session(
                NewAgentSession {
                    id: AgentSessionId::new(),
                    task_id,
                    agent: AgentKind::Devin,
                    model: Some("opus".to_owned()),
                    mode: None,
                    acp_session_id: acp.to_owned(),
                    worktree_path: None,
                    role: SessionRole::Reviewer,
                    worker_location: crewdeck_types::WorkerLocation::Local,
                },
                ReviewRequest {
                    head: "0123456789abcdef0123456789abcdef01234567".to_owned(),
                    base: "base".to_owned(),
                    builder_model: Some("swe-2-1-medium".to_owned()),
                    reviewer_model: "opus".to_owned(),
                    asked_model: None,
                },
            )
            .await
            .expect("reviewer session")
            .id
    }

    async fn client(&self, grant: &SessionGrant) -> RunningService<rmcp::RoleClient, ()> {
        let config = StreamableHttpClientTransportConfig::with_uri(grant.url.clone())
            .auth_header(grant.key().expose());
        let transport = StreamableHttpClientTransport::from_config(config);
        ().serve(transport).await.expect("mcp client")
    }

    async fn stop(self) {
        self.server.shutdown().await.expect("clean shutdown");
        if let Ok(store) = Arc::try_unwrap(self.store) {
            store.close().await;
        }
    }
}

fn json_args(value: Value) -> rmcp::model::JsonObject {
    let Value::Object(map) = value else {
        panic!("tool arguments must be a JSON object");
    };
    map
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binds_loopback_with_os_picked_port() {
    let rig = Rig::start(1).await;
    let addr = rig.server.local_addr();
    assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
    assert_ne!(addr.port(), 0);
    assert_eq!(rig.server.url(), format!("http://{addr}/mcp"));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lists_exactly_the_four_tools() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;
    let tools = client.list_all_tools().await.expect("list tools");
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["post_card", "read_task", "read_ticket", "report_status"]
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_card_note_round_trip_keeps_body_bytes() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;
    let body = "<script>alert(1)</script><img onerror=x>";
    let result = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "findings",
                "bodyHtml": body,
                "shape": {"kind": "note"}
            }))),
        )
        .await
        .expect("post card");
    assert_eq!(result.is_error, Some(false));
    let card: Card =
        serde_json::from_value(result.structured_content.clone().expect("structured card"))
            .expect("card json");
    assert_eq!(card.body_html, body);
    assert_eq!(card.shape, CardShape::Note);

    let reader = rig.store.reader().expect("reader");
    let cards = reader.cards(rig.task(0)).expect("cards");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].body_html, body);
    let events = reader.events(rig.task(0)).expect("events");
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::CardEmitted { .. })),
        "a CardEmitted event was appended"
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_card_decision_and_read_task_round_trip() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;
    client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "pick one",
                "bodyHtml": "<p>which way</p>",
                "shape": {"kind": "decision", "options": [
                    {"id": "left", "label": "Go left"},
                    {"id": "right", "label": "Go right", "recommended": true}
                ]}
            }))),
        )
        .await
        .expect("decision card");
    client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "notes",
                "bodyHtml": "<p>plain</p>",
                "shape": {"kind": "note"}
            }))),
        )
        .await
        .expect("note card");

    let result = client
        .call_tool(CallToolRequestParams::new("read_task"))
        .await
        .expect("read task");
    let output = result.structured_content.expect("structured output");
    assert_eq!(output["task"]["id"], json!(rig.task(0).to_string()));
    let cards = output["cards"].as_array().expect("cards array");
    assert_eq!(cards.len(), 2);
    let decision = cards
        .iter()
        .find(|card| card["shape"]["kind"] == json!("decision"))
        .expect("decision card");
    assert_eq!(decision["shape"]["answer"], Value::Null);
    assert_eq!(
        decision["shape"]["options"],
        json!([
            {"id": "left", "label": "Go left", "recommended": false},
            {"id": "right", "label": "Go right", "recommended": true}
        ])
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_status_follows_the_state_machine() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;

    for state in ["running", "waiting"] {
        let result = client
            .call_tool(
                CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                    "state": state, "reason": "progress"
                }))),
            )
            .await
            .expect("tool call");
        assert_eq!(result.is_error, Some(false), "{state} succeeds");
    }
    let invalid = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "state": "waiting", "reason": "again"
            }))),
        )
        .await
        .expect("tool call");
    assert_eq!(
        invalid.is_error,
        Some(true),
        "waiting -> waiting is a tool error"
    );
    let reader = rig.store.reader().expect("reader");
    let task = reader.task(rig.task(0)).expect("task").expect("task row");
    assert_eq!(task.state, TaskState::Waiting);
    let events = reader.events(rig.task(0)).expect("events");
    let running = events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::StateChanged { to: TaskState::Running, reason, .. }
                if reason.as_deref() == Some("progress")
        )
    });
    assert!(running, "the StateChanged event records the reason");
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

const INIT_BODY: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#;

fn initialize_post(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    client
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(INIT_BODY)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_requests_without_a_valid_key_are_refused() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = reqwest::Client::new();
    let url = rig.server.url();

    let cases: Vec<Option<String>> = vec![
        None,
        Some("Bearer deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned()),
        Some("Basic xxx".to_owned()),
    ];
    for header in cases {
        let mut request = initialize_post(&client, &url);
        if let Some(header) = header {
            request = request.header("authorization", header);
        }
        let response = request.send().await.expect("response");
        assert_eq!(response.status(), 401);
        assert_eq!(
            response
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer")
        );
    }

    let revoked = rig
        .server
        .register(rig.task(0))
        .await
        .expect("second grant");
    let (key, id) = (revoked.key().expose().to_owned(), revoked.id);
    let before = initialize_post(&client, &url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("response");
    assert_eq!(before.status(), 200, "the key works before revoke");
    rig.server.revoke(id);
    let after = initialize_post(&client, &url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("response");
    assert_eq!(after.status(), 401, "the key is refused after revoke");

    let valid = initialize_post(&client, &url)
        .header("authorization", format!("Bearer {}", grant.key().expose()))
        .send()
        .await
        .expect("response");
    assert_eq!(valid.status(), 200);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grants_are_confined_to_their_own_task() {
    let rig = Rig::start(2).await;
    let grant_a = rig.server.register(rig.task(0)).await.expect("grant a");
    let grant_b = rig.server.register(rig.task(1)).await.expect("grant b");
    let client_a = rig.client(&grant_a).await;
    let client_b = rig.client(&grant_b).await;

    client_a
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "for a",
                "bodyHtml": "<p>alpha</p>",
                "shape": {"kind": "note"}
            }))),
        )
        .await
        .expect("post for a");

    let read_b = client_b
        .call_tool(CallToolRequestParams::new("read_task"))
        .await
        .expect("read b");
    let output = read_b.structured_content.expect("structured");
    assert_eq!(output["task"]["id"], json!(rig.task(1).to_string()));
    assert_eq!(
        output["cards"].as_array().expect("cards").len(),
        0,
        "none of A's cards are visible to B"
    );

    let status_b = client_b
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "state": "running", "reason": "b starts"
            }))),
        )
        .await
        .expect("status b");
    assert_eq!(status_b.is_error, Some(false));
    let reader = rig.store.reader().expect("reader");
    assert_eq!(
        reader.task(rig.task(0)).expect("task").expect("row").state,
        TaskState::Queued,
        "A's task is untouched"
    );
    assert_eq!(
        reader.task(rig.task(1)).expect("task").expect("row").state,
        TaskState::Running
    );

    let sneaky = client_b
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "sneaky",
                "bodyHtml": "<p>x</p>",
                "shape": {"kind": "note"},
                "taskId": rig.task(0).to_string()
            }))),
        )
        .await;
    let refused = match sneaky {
        Ok(result) => result.is_error == Some(true),
        Err(_) => true,
    };
    assert!(refused, "an extra taskId argument is refused");
    assert!(
        reader.cards(rig.task(0)).expect("cards").len() == 1,
        "nothing extra was stored on A's task"
    );
    assert!(
        reader
            .cards(rig.task(0))
            .expect("cards")
            .iter()
            .all(|card| card.title == "for a")
    );

    let sneaky_read = client_b
        .call_tool(
            CallToolRequestParams::new("read_task").with_arguments(json_args(json!({
                "taskId": rig.task(0).to_string()
            }))),
        )
        .await;
    let refused = match sneaky_read {
        Ok(result) => {
            result.is_error == Some(true)
                || result
                    .structured_content
                    .as_ref()
                    .map(|output| output["task"]["id"] == json!(rig.task(1).to_string()))
                    .unwrap_or(false)
        }
        Err(_) => true,
    };
    assert!(refused, "read_task ignores or refuses a foreign taskId");

    client_a.cancel().await.expect("cancel a");
    client_b.cancel().await.expect("cancel b");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_cards_are_tool_errors_and_store_nothing() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;

    let one_option = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "thin",
                "bodyHtml": "<p>x</p>",
                "shape": {"kind": "decision", "options": [{"id": "only", "label": "Only"}]}
            }))),
        )
        .await
        .expect("tool result");
    assert_eq!(one_option.is_error, Some(true), "one option is an error");

    let oversized = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "fat",
                "bodyHtml": "x".repeat(65537),
                "shape": {"kind": "note"}
            }))),
        )
        .await
        .expect("tool result");
    assert_eq!(oversized.is_error, Some(true), "oversized body is an error");

    let reader = rig.store.reader().expect("reader");
    assert_eq!(reader.cards(rig.task(0)).expect("cards").len(), 0);
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_request_body_is_refused() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = reqwest::Client::new();
    let big_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "post_card",
            "arguments": {
                "title": "too big",
                "bodyHtml": "x".repeat(300 * 1024),
                "shape": {"kind": "note"}
            }
        }
    })
    .to_string();
    assert!(big_body.len() > crewdeck_mcp::MAX_REQUEST_BODY_BYTES);
    let response = client
        .post(rig.server.url())
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {}", grant.key().expose()))
        .body(big_body)
        .send()
        .await
        .expect("response");
    let status = response.status();
    assert!(
        !status.is_success(),
        "oversized body is refused, got {status}"
    );
    eprintln!("oversized body status: {status}");
    let reader = rig.store.reader().expect("reader");
    assert_eq!(reader.cards(rig.task(0)).expect("cards").len(), 0);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn register_on_an_unknown_task_fails() {
    let rig = Rig::start(1).await;
    let unknown = TaskId::new();
    assert!(rig.server.register(unknown).await.is_err());
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_bound_post_card_writes_an_assistant_message() {
    let rig = Rig::start(1).await;
    let session_id = rig.session(rig.task(0)).await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Builder)
        .await
        .expect("grant");
    assert_eq!(grant.session_id, Some(session_id));
    let client = rig.client(&grant).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "findings",
                "bodyHtml": "<p>body</p>",
                "shape": {"kind": "note"}
            }))),
        )
        .await
        .expect("post card");
    assert_eq!(result.is_error, Some(false));
    let card: Card = serde_json::from_value(result.structured_content.expect("card")).unwrap();
    client.cancel().await.expect("cancel");

    let reader = rig.store.reader().expect("reader");
    let message = reader
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .expect("inbox")
        .expect("message");
    assert_eq!(
        message.body,
        InboxMessageBody::CardPosted {
            session_id,
            card_id: card.id,
        }
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_bound_report_status_writes_an_assistant_message() {
    let rig = Rig::start(1).await;
    let session_id = rig.session(rig.task(0)).await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Builder)
        .await
        .expect("grant");
    let client = rig.client(&grant).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "state": "running",
                "reason": "started"
            }))),
        )
        .await
        .expect("report");
    assert_eq!(result.is_error, Some(false));
    client.cancel().await.expect("cancel");

    let reader = rig.store.reader().expect("reader");
    assert_eq!(
        reader.task(rig.task(0)).unwrap().unwrap().state,
        TaskState::Running
    );
    let message = reader
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .expect("inbox")
        .expect("message");
    assert_eq!(
        message.body,
        InboxMessageBody::StatusReported {
            session_id,
            state: TaskState::Running,
            reason: "started".to_owned(),
        }
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unbound_grants_post_no_assistant_message() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let client = rig.client(&grant).await;
    for (tool, arguments) in [
        (
            "post_card",
            json!({"title":"note","bodyHtml":"body","shape":{"kind":"note"}}),
        ),
        (
            "report_status",
            json!({"state":"running","reason":"started"}),
        ),
    ] {
        let result = client
            .call_tool(CallToolRequestParams::new(tool).with_arguments(json_args(arguments)))
            .await
            .expect("tool");
        assert_eq!(result.is_error, Some(false), "{tool}");
    }
    client.cancel().await.expect("cancel");
    let reader = rig.store.reader().expect("reader");
    assert!(
        reader
            .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
            .expect("inbox")
            .is_none()
    );
    rig.stop().await;
}

struct FakeAssistantBackend {
    calls: std::sync::Mutex<Vec<crewdeck_mcp::AssistantCall>>,
    refused: bool,
}

impl FakeAssistantBackend {
    fn new(refused: bool) -> Arc<Self> {
        Arc::new(Self {
            calls: std::sync::Mutex::new(Vec::new()),
            refused,
        })
    }

    fn calls(&self) -> Vec<crewdeck_mcp::AssistantCall> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl crewdeck_mcp::AssistantBackend for FakeAssistantBackend {
    fn call(
        &self,
        call: crewdeck_mcp::AssistantCall,
    ) -> Pin<Box<dyn Future<Output = Result<Value, crewdeck_mcp::AssistantToolError>> + Send + '_>>
    {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(call);
        let refused = self.refused;
        Box::pin(async move {
            if refused {
                Err(crewdeck_mcp::AssistantToolError::Refused(
                    "the backend refuses".to_owned(),
                ))
            } else {
                Ok(json!({"ok": true}))
            }
        })
    }
}

async fn assistant_client(
    grant: &crewdeck_mcp::AssistantGrant,
) -> RunningService<rmcp::RoleClient, ()> {
    let config = StreamableHttpClientTransportConfig::with_uri(grant.url.clone())
        .auth_header(grant.key().expose());
    let transport = StreamableHttpClientTransport::from_config(config);
    ().serve(transport).await.expect("assistant client")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_route_lists_exactly_its_tools() {
    let rig = Rig::start(0).await;
    let backend = FakeAssistantBackend::new(false);
    let grant = rig
        .server
        .register_assistant(backend)
        .expect("assistant grant");
    let client = assistant_client(&grant).await;
    let tools = client.list_all_tools().await.expect("list tools");
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "change_ticket_state",
            "comment_on_ticket",
            "create_task",
            "create_ticket",
            "interrupt_crewmate",
            "link_ticket",
            "post_card",
            "read_attachment",
            "read_state",
            "read_ticket",
            "recover_crewmate",
            "save_direction",
            "settle_task",
            "spawn_crewmate",
            "steer_crewmate",
        ]
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_assistant_call_reaches_the_backend_with_typed_values() {
    let rig = Rig::start(1).await;
    let backend = FakeAssistantBackend::new(false);
    let backend_trait: Arc<dyn crewdeck_mcp::AssistantBackend> =
        Arc::<FakeAssistantBackend>::clone(&backend);
    let grant = rig
        .server
        .register_assistant(backend_trait)
        .expect("assistant grant");
    let client = assistant_client(&grant).await;
    let project = rig
        .store
        .reader()
        .expect("reader")
        .projects()
        .expect("projects")[0]
        .id;
    let result = client
        .call_tool(
            CallToolRequestParams::new("create_task").with_arguments(json_args(json!({
                "projectId": project.to_string(),
                "title": "Build it",
                "brief": "the details"
            }))),
        )
        .await
        .expect("create task");
    assert_eq!(result.is_error, Some(false));
    let calls = backend.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        matches!(
            &calls[0],
            crewdeck_mcp::AssistantCall::CreateTask { project_id, title, brief, attachments: None }
                if *project_id == Some(project) && title == "Build it" && brief == "the details"
        ),
        "{calls:?}"
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_assistant_backend_call_is_a_tool_error() {
    let rig = Rig::start(0).await;
    let backend = FakeAssistantBackend::new(true);
    let grant = rig
        .server
        .register_assistant(backend)
        .expect("assistant grant");
    let client = assistant_client(&grant).await;
    let result = client
        .call_tool(CallToolRequestParams::new("read_state").with_arguments(json_args(json!({}))))
        .await
        .expect("tool result");
    assert_eq!(result.is_error, Some(true));
    let text = result.content[0].as_text().expect("text").text.clone();
    assert!(text.contains("refuses"), "{text}");
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_assistant_input_never_reaches_the_backend() {
    let rig = Rig::start(0).await;
    let backend = FakeAssistantBackend::new(false);
    let backend_trait: Arc<dyn crewdeck_mcp::AssistantBackend> =
        Arc::<FakeAssistantBackend>::clone(&backend);
    let grant = rig
        .server
        .register_assistant(backend_trait)
        .expect("assistant grant");
    let client = assistant_client(&grant).await;
    let uuid_text = crewdeck_types::ProjectId::new().to_string();
    let calls = vec![
        (
            "create_task",
            json!({"title":"x","brief":"","surprise":true}),
        ),
        (
            "create_task",
            json!({"projectId":"not-a-uuid","title":"x","brief":""}),
        ),
        ("create_task", json!({"title":"   ","brief":""})),
        (
            "create_task",
            json!({"title":"x".repeat(crewdeck_mcp::TITLE_MAX_CHARS + 1),"brief":""}),
        ),
        ("save_direction", json!({"text":"write tests"})),
        (
            "save_direction",
            json!({"scope":"project","text":"write tests"}),
        ),
        (
            "save_direction",
            json!({"scope":"allProjects","projectId":uuid_text,"text":"write tests"}),
        ),
        ("save_direction", json!({"scope":"allProjects","text":"  "})),
    ];
    for (tool, arguments) in calls {
        let _ = client
            .call_tool(CallToolRequestParams::new(tool).with_arguments(json_args(arguments)))
            .await;
    }
    assert_eq!(backend.calls().len(), 0);
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crew_and_assistant_grants_are_confined_to_their_own_routes() {
    let rig = Rig::start(1).await;
    let backend = FakeAssistantBackend::new(false);
    let assistant = rig
        .server
        .register_assistant(backend)
        .expect("assistant grant");
    let crew = rig.server.register(rig.task(0)).await.expect("crew grant");
    let client = reqwest::Client::new();

    let crew_on_assistant = initialize_post(&client, &assistant.url)
        .header("authorization", format!("Bearer {}", crew.key().expose()))
        .send()
        .await
        .expect("response");
    assert_eq!(crew_on_assistant.status(), 401);
    let assistant_on_crew = initialize_post(&client, &crew.url)
        .header(
            "authorization",
            format!("Bearer {}", assistant.key().expose()),
        )
        .send()
        .await
        .expect("response");
    assert_eq!(assistant_on_crew.status(), 401);
    let crew_on_crew = initialize_post(&client, &crew.url)
        .header("authorization", format!("Bearer {}", crew.key().expose()))
        .send()
        .await
        .expect("response");
    assert_eq!(crew_on_crew.status(), 200);
    let assistant_on_assistant = initialize_post(&client, &assistant.url)
        .header(
            "authorization",
            format!("Bearer {}", assistant.key().expose()),
        )
        .send()
        .await
        .expect("response");
    assert_eq!(assistant_on_assistant.status(), 200);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoke_stops_an_assistant_grant() {
    let rig = Rig::start(0).await;
    let backend = FakeAssistantBackend::new(false);
    let grant = rig
        .server
        .register_assistant(backend)
        .expect("assistant grant");
    let client = reqwest::Client::new();
    let key = grant.key().expose().to_owned();
    let before = initialize_post(&client, &grant.url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("response");
    assert_eq!(before.status(), 200);
    rig.server.revoke(grant.id);
    let after = initialize_post(&client, &grant.url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("response");
    assert_eq!(after.status(), 401);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewer_report_status_records_a_review_and_assistant_message() {
    let rig = Rig::start(1).await;
    let session_id = rig.reviewer(rig.task(0), "review-acp").await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Reviewer)
        .await
        .expect("grant");
    let client = rig.client(&grant).await;

    let result = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "reason": "one issue should be fixed",
                "review": {
                    "verdict": "needsChanges",
                    "findings": [{"file":"src/lib.rs","line":7,"note":"this unwraps input"}]
                }
            }))),
        )
        .await
        .expect("report");
    assert_eq!(result.is_error, Some(false), "{result:?}");
    client.cancel().await.expect("cancel");

    let reader = rig.store.reader().expect("reader");
    let events = reader.events(rig.task(0)).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::Reviewed { session_id: id, review }
            if *id == session_id && review.verdict == ReviewVerdict::NeedsChanges
    )));
    let message = reader
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .expect("inbox")
        .expect("message");
    assert!(matches!(
        message.body,
        InboxMessageBody::ReviewReported { session_id: id, .. } if id == session_id
    ));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewer_cannot_post_cards_or_report_a_state() {
    let rig = Rig::start(1).await;
    rig.store
        .writer()
        .emit_card(
            rig.task(0),
            "board note".to_owned(),
            "<p>private board context</p>".to_owned(),
            CardShape::Note,
        )
        .await
        .expect("board card");
    let session_id = rig.reviewer(rig.task(0), "review-acp").await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Reviewer)
        .await
        .expect("grant");
    let client = rig.client(&grant).await;

    let card = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(json!({
                "title": "note",
                "bodyHtml": "<p>body</p>",
                "shape": {"kind":"note"}
            }))),
        )
        .await
        .expect("post card answer");
    assert_eq!(card.is_error, Some(true));
    assert!(
        format!("{card:?}").contains("a review crewmate cannot post cards"),
        "{card:?}"
    );
    let state = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "state": "running",
                "reason": "running",
                "review": {"verdict":"looksGood","findings":[]}
            }))),
        )
        .await
        .expect("state answer");
    assert_eq!(state.is_error, Some(true));
    let no_review = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "reason": "done"
            }))),
        )
        .await
        .expect("missing review answer");
    assert_eq!(no_review.is_error, Some(true));
    let read = client
        .call_tool(CallToolRequestParams::new("read_task"))
        .await
        .expect("read answer");
    assert_eq!(read.is_error, Some(true));
    assert!(
        format!("{read:?}").contains("cannot read the task board"),
        "{read:?}"
    );
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_builder_cannot_report_a_review_and_review_input_is_validated() {
    let rig = Rig::start(1).await;
    let session_id = rig.session(rig.task(0)).await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Builder)
        .await
        .expect("grant");
    let client = rig.client(&grant).await;
    let builder_review = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(json!({
                "reason": "done",
                "review": {"verdict":"looksGood","findings":[]}
            }))),
        )
        .await
        .expect("builder answer");
    assert_eq!(builder_review.is_error, Some(true));
    assert!(
        format!("{builder_review:?}").contains("only a review crewmate can report a review"),
        "{builder_review:?}"
    );
    client.cancel().await.expect("cancel");

    let reviewer_id = rig.reviewer(rig.task(0), "review-acp").await;
    let grant = rig
        .server
        .register_session(rig.task(0), reviewer_id, SessionRole::Reviewer)
        .await
        .expect("grant");
    let client = rig.client(&grant).await;
    for input in [
        json!({"reason":"bad","review":{"verdict":"needsChanges","findings":[]}}),
        json!({"reason":"bad","review":{"verdict":"looksGood","findings":[{"file":"","note":"x"}]}}),
        json!({"reason":"bad","review":{"verdict":"looksGood","findings":[{"file":"f","line":0,"note":"x"}]}}),
        json!({"reason":"bad","review":{"verdict":"looksGood","findings":[{"file":"f","note":""}]}}),
    ] {
        let result = client
            .call_tool(CallToolRequestParams::new("report_status").with_arguments(json_args(input)))
            .await
            .expect("validation answer");
        assert_eq!(result.is_error, Some(true), "{result:?}");
    }
    client.cancel().await.expect("cancel");
    rig.stop().await;
}

fn shell_report(folder: &std::path::Path) -> Value {
    json!({
        "session_id": "claude-session",
        "transcript_path": "/tmp/transcript.jsonl",
        "cwd": folder,
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "npm test"},
        "tool_use_id": "call-1"
    })
}

async fn send_shell_report(grant: &SessionGrant, key: &str, body: String) -> u16 {
    reqwest::Client::new()
        .post(&grant.shell_report_url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(body)
        .send()
        .await
        .expect("response")
        .status()
        .as_u16()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_report_reaches_only_the_session_whose_key_it_carries() {
    let rig = Rig::start(1).await;
    let folder = std::env::temp_dir();
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let other = rig.server.register(rig.task(0)).await.expect("grant");
    let body = shell_report(&folder).to_string();
    assert_eq!(send_shell_report(&grant, "wrong", body.clone()).await, 401);
    assert_eq!(grant.shell_folders.take("call-1"), None);

    let key = grant.key().expose().to_owned();
    assert_eq!(send_shell_report(&grant, &key, body.clone()).await, 204);
    assert_eq!(other.shell_folders.take("call-1"), None);
    assert_eq!(grant.shell_folders.take("call-1"), Some(folder));

    rig.server.revoke(grant.id);
    assert_eq!(send_shell_report(&grant, &key, body).await, 401);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_cannot_send_a_shell_report() {
    let rig = Rig::start(1).await;
    let session_id = rig.reviewer(rig.task(0), "review-acp").await;
    let grant = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Reviewer)
        .await
        .expect("grant");
    let body = shell_report(&std::env::temp_dir()).to_string();
    let key = grant.key().expose().to_owned();
    assert_eq!(send_shell_report(&grant, &key, body).await, 401);
    assert_eq!(grant.shell_folders.take("call-1"), None);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclear_shell_report_is_refused() {
    let rig = Rig::start(1).await;
    let grant = rig.server.register(rig.task(0)).await.expect("grant");
    let key = grant.key().expose().to_owned();
    let changed = |name: &str, value: Value| {
        let mut report = shell_report(&std::env::temp_dir());
        report[name] = value;
        report.to_string()
    };
    for body in [
        "not json".to_owned(),
        changed("cwd", json!("ui")),
        changed("cwd", Value::Null),
        changed("tool_use_id", Value::Null),
        changed("tool_use_id", json!("")),
        changed("tool_name", json!("Read")),
        changed("hook_event_name", json!("PostToolUse")),
    ] {
        assert_eq!(send_shell_report(&grant, &key, body.clone()).await, 400);
        assert_eq!(grant.shell_folders.take("call-1"), None, "{body}");
    }
    let oversized = changed("tool_input", json!("x".repeat(300 * 1024)));
    assert_eq!(send_shell_report(&grant, &key, oversized).await, 413);
    assert_eq!(grant.shell_folders.take("call-1"), None);
    rig.stop().await;
}

struct ScriptedTickets;

impl crewdeck_mcp::TicketReader for ScriptedTickets {
    fn read_ticket(&self, task_id: TaskId, ticket: Option<u64>) -> crewdeck_mcp::TicketReading<'_> {
        Box::pin(async move { Ok(json!({"task": task_id, "ticket": ticket})) })
    }
}

async fn read_ticket(
    rig: &Rig,
    grant: &SessionGrant,
    arguments: Value,
) -> rmcp::model::CallToolResult {
    let client = rig.client(grant).await;
    let request = CallToolRequestParams::new("read_ticket").with_arguments(json_args(arguments));
    let result = client.call_tool(request).await.expect("read ticket");
    client.cancel().await.expect("cancel");
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_reads_tickets_only_for_its_own_task_and_a_reviewer_reads_none() {
    let rig = Rig::start(2).await;
    let builder = rig.server.register(rig.task(1)).await.expect("grant");
    let early = read_ticket(&rig, &builder, json!({})).await;
    assert_eq!(early.is_error, Some(true));

    rig.server.serve_tickets(Arc::new(ScriptedTickets));
    let read = read_ticket(&rig, &builder, json!({"ticket": 4312})).await;
    assert_eq!(
        read.structured_content,
        Some(json!({"task": rig.task(1), "ticket": 4312}))
    );
    for wrong in [json!({"ticket": 0}), json!({"ticket": 1_u64 << 40})] {
        let refused = read_ticket(&rig, &builder, wrong).await;
        assert_eq!(refused.is_error, Some(true));
    }

    let session_id = rig.reviewer(rig.task(0), "review-acp").await;
    let reviewer = rig
        .server
        .register_session(rig.task(0), session_id, SessionRole::Reviewer)
        .await
        .expect("grant");
    let refused = read_ticket(&rig, &reviewer, json!({})).await;
    assert_eq!(refused.is_error, Some(true));
    rig.stop().await;
}
