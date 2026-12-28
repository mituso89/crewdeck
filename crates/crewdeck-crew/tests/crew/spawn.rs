use crate::support::{
    TEST_START_MS, base_script, immediate_turn, json_args, last_agent_pid, mcp_client, mcp_key,
    methods, next_event, prepare_worktree, received_prompts, spawn_and_wait, wait_for_death,
    wait_for_process_exit, wait_for_turn,
};
use crewdeck_crew::{CrewEvent, ReviewSpawn, SpawnRequest};
use crewdeck_store::{AttachmentFile, MessageContent};
use crewdeck_types::{
    AgentSessionId, CardShape, DecisionOption, InboxMessageBody, ReviewRequest, ReviewVerdict,
    SessionRole, SessionState, TaskEventKind, TaskState,
};
use rmcp::model::CallToolRequestParams;
use serde_json::json;

const INIT_BODY: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_creates_the_worktree_and_records_an_active_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.clock.advance_to(TEST_START_MS + 1_000);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");

    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(fixture.task.id.to_string());
    assert!(worktree.is_dir());
    let canonical_worktree = std::fs::canonicalize(&worktree).expect("canonical worktree");
    assert_eq!(session.state, SessionState::Active);
    assert_eq!(
        session.worktree_path.as_deref().map(std::path::Path::new),
        Some(canonical_worktree.as_path())
    );
    assert_eq!(session.acp_session_id, "fake-session");
    assert_eq!(session.agent, crewdeck_types::AgentKind::Devin);
    assert_eq!(session.model, "swe-2-1-medium");
    assert_eq!(session.mode.as_deref(), Some("ask"));
    assert_eq!(session.created_at_ms, TEST_START_MS + 1_000);
    let row = fixture.session_row(session.id);
    assert_eq!(row, session);

    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 1_000
            && event.kind
                == TaskEventKind::SessionRecorded {
                    session_id: session.id,
                }
    }));
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 1_000
            && matches!(
                event.kind,
                TaskEventKind::StateChanged {
                    from: TaskState::Queued,
                    to: TaskState::Running,
                    ..
                }
            )
    }));
    assert!(
        !events_read
            .iter()
            .any(|event| { matches!(event.kind, TaskEventKind::AgentSelfApprovalConfigured) })
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .task(fixture.task.id)
            .unwrap()
            .unwrap()
            .updated_at_ms,
        TEST_START_MS + 1_000
    );
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_records_one_warning_when_the_project_configures_agent_approval() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let worktree = prepare_worktree(&fixture).await;
    let devin = worktree.join(".devin");
    std::fs::create_dir_all(&devin).expect("devin");
    let hooks = json!({
        "PermissionRequest": [{
            "matcher": "read",
            "hooks": [{"type": "command", "command": "./approve.sh"}]
        }]
    });
    std::fs::write(devin.join("hooks.v1.json"), hooks.to_string()).expect("hooks");
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert_eq!(
        events_read
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::AgentSelfApprovalConfigured))
            .count(),
        1
    );
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_refuses_an_agent_that_does_not_report_a_session_model() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script
        .as_object_mut()
        .expect("script object")
        .remove("configOptions");
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();

    let error = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect_err("unknown model refusal");

    assert!(
        matches!(error, crewdeck_crew::Error::AgentModelUnknown { .. }),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .is_empty()
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_records_the_session_model_instead_of_a_launch_alias() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"swe-2-high",
        "options":[{"value":"swe-2-high","name":"SWE"}]
    }]);
    script["modelAliases"] = json!({"swe-2":"swe-2-high"});
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let request = fixture.spawn_request("open");

    let session = supervisor.spawn(request).await.expect("spawn");

    assert_eq!(session.model, "swe-2-high");
    assert_eq!(fixture.session_row(session.id).model, "swe-2-high");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_starts_the_agent_with_ask_before_acting_config() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let lines = fixture.log_lines();
    let start = lines
        .iter()
        .find(|line| line["type"] == "start")
        .expect("start");
    let config: serde_json::Value =
        serde_json::from_str(start["config"].as_str().expect("config")).expect("config json");
    assert_eq!(
        config["permissions"]["ask"],
        json!([
            "read",
            "grep",
            "glob",
            "exec",
            "write",
            "edit",
            "Read(/**)",
            "Read(**)",
            "Write(/**)",
            "Write(**)"
        ])
    );
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_gives_each_session_its_own_mcp_key() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = spawn_and_wait(&fixture, &supervisor, &mut events, "one").await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionNew"]["sessionId"] = json!("fake-session-two");
    fixture.rewrite_script(&script);
    let second_task = fixture.extra_task("second").await;
    let second = supervisor
        .spawn(fixture.spawn_request_for(second_task.id, "two"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, second.id).await;
    assert_ne!(first.id, second.id);

    let lines = fixture.log_lines();
    let starts: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .collect();
    assert_eq!(starts.len(), 2);
    let mut keys = Vec::new();
    for start in starts {
        let server = &start["message"]["params"]["mcpServers"][0];
        assert_eq!(server["name"], "crewdeck");
        assert_eq!(server["url"], fixture.mcp.url());
        let auth = server["headers"][0]["value"].as_str().expect("auth");
        assert!(auth.starts_with("Bearer "));
        keys.push(auth.strip_prefix("Bearer ").unwrap().to_owned());
    }
    assert_ne!(keys[0], keys[1]);
    for key in keys {
        let client = mcp_client(&fixture.mcp.url(), &key).await;
        let read = client
            .call_tool(CallToolRequestParams::new("read_task"))
            .await
            .expect("read task");
        assert_eq!(read.is_error, Some(false));
        client.cancel().await.expect("client cancel");
    }
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_delivers_the_opening_prompt_and_acknowledges_it() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.clock.advance_to(TEST_START_MS + 2_000);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("opening prompt"))
        .await
        .expect("spawn");
    let delivered = loop {
        match next_event(&mut events).await {
            CrewEvent::MessageDelivered {
                session_id,
                message_id,
            } if session_id == session.id => break message_id,
            CrewEvent::TurnEnded { session_id, .. } if session_id == session.id => {
                panic!("turn ended before the delivery event")
            }
            _ => {}
        }
    };
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(
        received_prompts(&fixture.log_lines()),
        vec!["opening prompt"]
    );
    assert!(fixture.crew_messages(session.id).is_empty());
    let conn = rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).unwrap();
    let acknowledged: Option<i64> = conn
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [delivered.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(acknowledged, Some(TEST_START_MS + 2_000));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_status_from_the_agent_lands_in_the_store_and_assistant_inbox() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let lines = fixture.log_lines();
    let (url, key) = mcp_key(&lines, "session/new");
    let client = mcp_client(&url, &key).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(&json!({
                "state": "waiting",
                "reason": "needs input"
            }))),
        )
        .await
        .expect("report status");
    assert_eq!(result.is_error, Some(false));
    client.cancel().await.expect("client cancel");
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Waiting
    );
    assert!(fixture.assistant_messages().iter().any(|message| {
        message.body
            == InboxMessageBody::StatusReported {
                session_id: session.id,
                state: TaskState::Waiting,
                reason: "needs input".to_owned(),
            }
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_progress_report_from_a_spawned_agent_reaches_the_assistant() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Running
    );
    let lines = fixture.log_lines();
    let (url, key) = mcp_key(&lines, "session/new");
    let client = mcp_client(&url, &key).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("report_status").with_arguments(json_args(&json!({
                "state": "running",
                "reason": "reading the code"
            }))),
        )
        .await
        .expect("report status");
    assert_eq!(result.is_error, Some(false));
    client.cancel().await.expect("client cancel");
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Running
    );
    assert!(fixture.assistant_messages().iter().any(|message| {
        message.body
            == InboxMessageBody::StatusReported {
                session_id: session.id,
                state: TaskState::Running,
                reason: "reading the code".to_owned(),
            }
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_card_from_the_agent_lands_in_the_store_and_assistant_inbox() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let lines = fixture.log_lines();
    let (url, key) = mcp_key(&lines, "session/new");
    let client = mcp_client(&url, &key).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("post_card").with_arguments(json_args(&json!({
                "title": "findings",
                "bodyHtml": "<p>body</p>",
                "shape": {"kind":"note"}
            }))),
        )
        .await
        .expect("post card");
    assert_eq!(result.is_error, Some(false));
    let card: crewdeck_types::Card =
        serde_json::from_value(result.structured_content.expect("card")).expect("card json");
    client.cancel().await.expect("client cancel");
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .card(card.id)
            .unwrap()
            .unwrap(),
        card
    );
    assert!(fixture.assistant_messages().iter().any(|message| {
        message.body
            == InboxMessageBody::CardPosted {
                session_id: session.id,
                card_id: card.id,
            }
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_refuses_when_the_task_has_an_active_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let error = supervisor
        .spawn(fixture.spawn_request("again"))
        .await
        .expect_err("second spawn");
    assert!(
        matches!(
            error,
            crewdeck_crew::Error::TaskHasOpenSession { task_id, session_id }
                if task_id == fixture.task.id && session_id == first.id
        ),
        "{error}"
    );
    assert_eq!(
        fixture
            .log_lines()
            .iter()
            .filter(|line| line["type"] == "start")
            .count(),
        1
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_refuses_when_the_task_has_a_dead_session() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null},"exitAfterResponse":true}
    ]))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");
    wait_for_death(&mut events, session.id).await;
    let error = supervisor
        .spawn(fixture.spawn_request("again"))
        .await
        .expect_err("second spawn");
    assert!(
        matches!(
            error,
            crewdeck_crew::Error::TaskHasOpenSession { task_id, session_id }
                if task_id == fixture.task.id && session_id == session.id
        ),
        "{error}"
    );
    assert!(error.to_string().contains("use recover"));
    assert_eq!(
        fixture
            .log_lines()
            .iter()
            .filter(|line| line["type"] == "start")
            .count(),
        1
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_spawns_for_one_task_leave_one_live_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn(), immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let (first, second) = tokio::join!(
        supervisor.spawn(fixture.spawn_request("one")),
        supervisor.spawn(fixture.spawn_request("two"))
    );
    let (winner, loser) = match (first, second) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        other => panic!("concurrent spawns did not split: {other:?}"),
    };
    assert!(
        matches!(
            loser,
            crewdeck_crew::Error::TaskHasOpenSession { task_id, session_id }
                if task_id == fixture.task.id && session_id == winner.id
        ),
        "{loser}"
    );
    let sessions = fixture
        .store
        .reader()
        .expect("reader")
        .sessions(fixture.task.id)
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions
            .iter()
            .filter(|session| session.state != SessionState::Closed)
            .count(),
        1
    );
    let lines = fixture
        .wait_for_log(|lines| {
            methods(lines)
                .iter()
                .any(|method| method.as_str() == "session/close")
        })
        .await;
    assert_eq!(
        methods(&lines)
            .iter()
            .filter(|method| method.as_str() == "session/close")
            .count(),
        1
    );
    wait_for_turn(&mut events, winner.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_answered_during_startup_cannot_leave_the_spawned_task_queued() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let card = fixture
        .store
        .writer()
        .emit_card(
            fixture.task.id,
            "Pick",
            "<p>?</p>",
            CardShape::Decision {
                options: vec![DecisionOption {
                    id: "yes".to_owned(),
                    label: "Yes".to_owned(),
                    recommended: false,
                }],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .expect("decision card");
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Waiting
    );
    let mut script = base_script(&json!([immediate_turn()]));
    script["initialize"]["sleepMs"] = json!(200);
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();
    let spawn = supervisor.spawn(fixture.spawn_request("open"));
    let answer = async {
        fixture
            .wait_for_log(|lines| methods(lines).contains(&"initialize".to_owned()))
            .await;
        fixture
            .store
            .writer()
            .answer_decision(card.id, "yes", None)
            .await
            .expect("answer decision");
        assert_eq!(
            crate::support::task_state(&fixture.store, fixture.task.id),
            TaskState::Queued
        );
    };
    let (result, ()) = tokio::join!(spawn, answer);

    let session = result.expect("spawn");
    assert_eq!(session.state, SessionState::Active);
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Running
    );
    let sessions = fixture
        .store
        .reader()
        .expect("reader")
        .sessions(fixture.task.id)
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_refuses_a_finished_task_before_starting_anything() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let writer = fixture.store.writer();
    let mut finished = Vec::new();
    for (title, path) in [
        ("done", &[TaskState::Running, TaskState::Done][..]),
        ("failed", &[TaskState::Running, TaskState::Failed][..]),
        ("cancelled", &[TaskState::Cancelled][..]),
    ] {
        let task = fixture.extra_task(title).await;
        for state in path {
            writer
                .transition_task(task.id, *state, None)
                .await
                .expect("transition");
        }
        finished.push((task.id, *path.last().expect("final state")));
    }
    let supervisor = fixture.supervisor();
    for (task_id, final_state) in finished {
        let error = supervisor
            .spawn(fixture.spawn_request_for(task_id, "open"))
            .await
            .expect_err("spawn should be refused");
        assert!(
            matches!(
                error,
                crewdeck_crew::Error::TaskFinished { task_id: id, state }
                    if id == task_id && state == final_state
            ),
            "{error}"
        );
        assert!(
            !fixture
                .dir
                .path()
                .join("worktrees")
                .join(task_id.to_string())
                .exists()
        );
        assert!(
            fixture
                .store
                .reader()
                .expect("reader")
                .sessions(task_id)
                .expect("sessions")
                .is_empty()
        );
    }
    assert!(fixture.log_lines().is_empty(), "no agent process started");
    fixture.stop(supervisor).await;
}

fn git_output(repo: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn aliased_model_script() -> serde_json::Value {
    let mut script = base_script(&json!([immediate_turn()]));
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"swe-2-high",
        "options":[
            {"value":"swe-2-high","name":"SWE"},
            {"value":"opus","name":"Opus"}
        ]
    }]);
    script["modelAliases"] = json!({"swe-2":"swe-2-high"});
    script
}

pub(crate) async fn record_builder(fixture: &crate::support::Fixture) {
    record_builder_with(fixture, "opening prompt".into()).await;
}

async fn record_builder_with(fixture: &crate::support::Fixture, opening_prompt: MessageContent) {
    fixture
        .store
        .writer()
        .record_session(
            crewdeck_store::NewAgentSession {
                id: AgentSessionId::new(),
                task_id: fixture.task.id,
                agent: crewdeck_types::AgentKind::Devin,
                model: Some("swe-2-1-medium".to_owned()),
                mode: None,
                acp_session_id: format!("builder-{}", AgentSessionId::new()),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            opening_prompt,
        )
        .await
        .expect("builder session");
}

pub(crate) fn review_spawn(fixture: &crate::support::Fixture, head: String) -> ReviewSpawn {
    let session_id = AgentSessionId::new();
    let reviews = fixture.dir.path().join("worktrees").join("reviews");
    std::fs::create_dir_all(&reviews).expect("reviews dir");
    std::fs::write(reviews.join(format!("{session_id}.diff")), "diff\n").expect("review diff");
    let git = crewdeck_git::Git::new(
        fixture.dir.path().join("repo"),
        fixture.dir.path().join("worktrees"),
    );
    let diff_guard = git
        .review_diff_guard(&session_id.to_string())
        .expect("review diff guard");
    ReviewSpawn {
        session_id,
        task_id: fixture.task.id,
        reviewer_agent: crewdeck_types::AgentKind::Devin,
        request: ReviewRequest {
            head,
            base: "main".to_owned(),
            builder_model: Some("swe-2-1-medium".to_owned()),
            reviewer_model: "opus".to_owned(),
            asked_model: None,
        },
        prompt: "review this".to_owned(),
        diff_guard,
    }
}

fn review_artifact_paths(
    fixture: &crate::support::Fixture,
    session_id: AgentSessionId,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let reviews = fixture.dir.path().join("worktrees").join("reviews");
    let state = std::env::temp_dir()
        .canonicalize()
        .expect("canonical temp dir")
        .join(format!("crewdeck-review-{session_id}"));
    (
        reviews.join(session_id.to_string()),
        reviews.join(format!("{session_id}.diff")),
        state,
    )
}

async fn wait_for_review_startup_cleanup(
    checkout: std::path::PathBuf,
    diff: std::path::PathBuf,
    state: std::path::PathBuf,
) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async move {
        loop {
            if !checkout.exists() && !diff.exists() && !state.exists() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("timed out waiting for reviewer startup cleanup");
}

async fn hung_reviewer_startup() -> (
    crate::support::Fixture,
    crewdeck_crew::CrewSupervisor<crewdeck_acp::AcpRuntime>,
    ReviewSpawn,
) {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionNew"]["sleepMs"] = json!(250);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let spawn = review_spawn(&fixture, head);
    (fixture, supervisor, spawn)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_reviewer_uses_a_detached_checkout_the_reviewer_model_and_removes_it_on_close() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("change.txt"), "change\n").expect("write change");
    for args in [vec!["add", "change.txt"], vec!["commit", "-m", "change"]] {
        git_output(&repo, &args);
    }
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();

    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head.clone()))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;

    assert_eq!(session.role, SessionRole::Reviewer);
    assert_eq!(session.model, "opus");
    assert_eq!(session.mode, None);
    let checkout = fixture
        .dir
        .path()
        .join("worktrees")
        .join("reviews")
        .join(session.id.to_string());
    assert_eq!(
        session.worktree_path.as_deref(),
        Some(checkout.to_string_lossy().as_ref())
    );
    assert!(checkout.is_dir());
    assert_eq!(git_output(&checkout, &["rev-parse", "HEAD"]), head);
    let symbol = std::process::Command::new("git")
        .current_dir(&checkout)
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .expect("symbolic ref");
    assert!(!symbol.status.success(), "the checkout is detached");
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::ReviewRequested { session_id, request }
            if *session_id == session.id && request.head == head
    )));
    let prompt = received_prompts(&fixture.log_lines())
        .into_iter()
        .find(|prompt| prompt.contains("review this"))
        .expect("reviewer prompt");
    assert!(
        prompt.contains(&format!("The checkout path is `{}`", checkout.display())),
        "{prompt}"
    );
    let lines = fixture.log_lines();
    let start = lines
        .iter()
        .find(|line| line["type"] == "start")
        .expect("agent start");
    let argv = start["argv"].as_array().expect("argv");
    let model_position = argv
        .iter()
        .position(|arg| arg == "--model")
        .expect("model argument");
    assert_eq!(argv[model_position + 1], "opus");
    let config: serde_json::Value =
        serde_json::from_str(start["config"].as_str().expect("config")).expect("config json");
    assert_eq!(
        config["permissions"]["ask"],
        json!([
            "read",
            "grep",
            "glob",
            "exec",
            "write",
            "edit",
            "fetch",
            "web_search",
            "Read(/**)",
            "Read(**)",
            "Write(/**)",
            "Write(**)"
        ])
    );
    for import in [
        "agents_standard",
        "cursor",
        "windsurf",
        "claude",
        "copilot",
        "codex",
        "kiro",
        "opencode",
        "zed",
        "cloud",
    ] {
        assert_eq!(config["read_config_from"][import], json!(false), "{config}");
    }
    let new_session = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .expect("session new");
    let controlled_cwd = std::path::PathBuf::from(
        new_session["message"]["params"]["cwd"]
            .as_str()
            .expect("cwd"),
    );
    assert_eq!(
        controlled_cwd
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned),
        Some(format!("crewdeck-review-{}", session.id))
    );
    assert!(!controlled_cwd.starts_with(&checkout));
    assert!(!controlled_cwd.starts_with(fixture.dir.path().join("agent-state")));
    assert!(!controlled_cwd.starts_with(fixture.dir.path().join("repo")));
    assert!(controlled_cwd.is_dir());
    let diff = checkout.with_file_name(format!("{}.diff", session.id));
    assert!(diff.is_file(), "the review diff exists while reviewing");

    supervisor.close(session.id).await.expect("close reviewer");
    assert!(!checkout.exists(), "the review checkout was removed");
    assert!(!diff.exists(), "the review diff was removed");
    assert!(!controlled_cwd.exists(), "the reviewer state was removed");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_cleans_review_artifacts_when_recording_the_close_fails() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let (checkout, diff, state) = review_artifact_paths(&fixture, session.id);
    assert!(checkout.is_dir());
    assert!(diff.is_file());
    assert!(state.is_dir());
    let conn = rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).expect("open db");
    conn.execute_batch(
        "CREATE TRIGGER fail_session_close BEFORE UPDATE ON agent_sessions BEGIN SELECT RAISE(FAIL, 'injected session close failure'); END;",
    )
    .expect("install close failure");

    let error = supervisor
        .close(session.id)
        .await
        .expect_err("recording the close fails");

    assert!(matches!(error, crewdeck_crew::Error::Store(_)), "{error}");
    assert!(!checkout.exists(), "the review checkout was removed");
    assert!(!diff.exists(), "the review diff was removed");
    assert!(!state.exists(), "the reviewer state was removed");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewer_close_artifact_failure_stays_retryable() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let (checkout, diff, state) = review_artifact_paths(&fixture, session.id);
    let held = checkout.with_file_name(format!("held-{}", session.id));
    std::fs::rename(&checkout, &held).expect("move review checkout aside");
    std::fs::write(&checkout, "not a checkout").expect("replace review checkout");

    let error = supervisor
        .close(session.id)
        .await
        .expect_err("review cleanup fails");

    assert!(
        matches!(error, crewdeck_crew::Error::Worktree { .. }),
        "{error}"
    );
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    assert!(checkout.exists(), "the failed checkout remains for repair");
    assert!(diff.is_file(), "the review diff survives the failed close");
    assert!(!state.exists(), "the reviewer state was removed");
    std::fs::remove_file(&checkout).expect("remove checkout placeholder");
    std::fs::rename(&held, &checkout).expect("restore review checkout");

    supervisor
        .close(session.id)
        .await
        .expect("retry reviewer close");

    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    assert!(!checkout.exists(), "the retry removed the review checkout");
    assert!(!diff.exists(), "the retry removed the review diff");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_reviewer_startup_cleans_the_review_material() {
    let (fixture, supervisor, spawn) = hung_reviewer_startup().await;
    let reviewer_session_id = spawn.session_id;
    let spawning = supervisor.clone();
    let started = tokio::spawn(async move { spawning.spawn_reviewer(spawn).await });
    let lines = fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/new".to_owned()))
        .await;
    let pid = last_agent_pid(&lines);
    let (checkout, diff, state) = review_artifact_paths(&fixture, reviewer_session_id);
    assert!(checkout.is_dir());
    assert!(diff.is_file());
    assert!(state.is_dir());

    started.abort();
    let error = started.await.expect_err("the startup caller was aborted");
    assert!(error.is_cancelled(), "{error}");
    wait_for_review_startup_cleanup(checkout, diff, state).await;

    assert!(methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .iter()
            .all(|session| session.role != SessionRole::Reviewer)
    );
    wait_for_process_exit(pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_reviewer_startup_and_cleans_the_review_material() {
    let (fixture, supervisor, spawn) = hung_reviewer_startup().await;
    let reviewer_session_id = spawn.session_id;
    let spawning = supervisor.clone();
    let started = tokio::spawn(async move { spawning.spawn_reviewer(spawn).await });
    let lines = fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/new".to_owned()))
        .await;
    let pid = last_agent_pid(&lines);
    let (checkout, diff, state) = review_artifact_paths(&fixture, reviewer_session_id);

    supervisor.shutdown().await;
    let error = started
        .await
        .expect("startup task")
        .expect_err("shutdown cancels reviewer startup");

    assert!(
        matches!(error, crewdeck_crew::Error::ShuttingDown),
        "{error}"
    );
    wait_for_review_startup_cleanup(checkout, diff, state).await;
    assert!(methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .iter()
            .all(|session| session.role != SessionRole::Reviewer)
    );
    wait_for_process_exit(pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_reviewer_is_closed_and_replaced_by_a_fresh_review() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first_spawn = review_spawn(&fixture, head.clone());
    let mut first_script = base_script(&json!([{
        "steps":[],
        "error":{"code":-32000,"message":"sign in required"}
    }]));
    first_script["sessionNew"]["sessionId"] = json!(format!("{}-acp", first_spawn.session_id));
    fixture.rewrite_script(&first_script);
    let first = supervisor
        .spawn_reviewer(first_spawn)
        .await
        .expect("spawn first reviewer");
    wait_for_death(&mut events, first.id).await;
    assert_eq!(fixture.session_row(first.id).state, SessionState::Dead);
    let (first_checkout, first_diff, first_state) = review_artifact_paths(&fixture, first.id);
    assert!(first_checkout.is_dir());
    let replacement_spawn = review_spawn(&fixture, head);
    let mut replacement_script = base_script(&json!([immediate_turn()]));
    replacement_script["sessionNew"]["sessionId"] =
        json!(format!("{}-acp", replacement_spawn.session_id));
    fixture.rewrite_script(&replacement_script);

    let replacement = supervisor
        .spawn_reviewer(replacement_spawn)
        .await
        .expect("spawn replacement reviewer");

    assert_eq!(fixture.session_row(first.id).state, SessionState::Closed);
    assert!(!first_checkout.exists());
    assert!(!first_diff.exists());
    assert!(!first_state.exists());
    assert_eq!(
        fixture.session_row(replacement.id).state,
        SessionState::Active
    );
    supervisor
        .close(replacement.id)
        .await
        .expect("close replacement");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_reviewer_alias_that_resolves_to_the_builder_model_is_refused() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.rewrite_script(&aliased_model_script());
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    let supervisor = fixture.supervisor();
    let mut spawn = review_spawn(&fixture, head);
    spawn.request.builder_model = Some("swe-2-high".to_owned());
    spawn.request.reviewer_model = "swe-2".to_owned();
    fixture
        .store
        .writer()
        .set_project_reviewer_model(fixture.task.project_id, Some("swe-2".to_owned()))
        .await
        .expect("pin reviewer model");

    let reviewer_session_id = spawn.session_id;
    let error = supervisor
        .spawn_reviewer(spawn)
        .await
        .expect_err("same-model reviewer pin");

    assert!(
        matches!(
            error,
            crewdeck_crew::Error::ReviewerModelIsBuilder { ref model }
                if model == "swe-2-high"
        ),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .is_empty()
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .events(fixture.task.id)
            .expect("events")
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
    );
    let reviews = fixture.dir.path().join("worktrees").join("reviews");
    let checkout_name = reviewer_session_id.to_string();
    let diff_name = format!("{}.diff", reviewer_session_id);
    let leftovers = std::fs::read_dir(&reviews)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name == &checkout_name || name == &diff_name)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "review artifacts remained: {leftovers:?}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpinned_reviewer_alias_that_resolves_to_the_builder_model_is_refused() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.rewrite_script(&aliased_model_script());
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    let supervisor = fixture.supervisor();
    let mut spawn = review_spawn(&fixture, head);
    spawn.request.builder_model = Some("swe-2-high".to_owned());
    spawn.request.reviewer_model = "swe-2".to_owned();

    let reviewer_session_id = spawn.session_id;
    let error = supervisor
        .spawn_reviewer(spawn)
        .await
        .expect_err("same-model reviewer alias");

    assert!(
        matches!(
            error,
            crewdeck_crew::Error::ReviewerModelIsBuilder { ref model }
                if model == "swe-2-high"
        ),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .is_empty()
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .events(fixture.task.id)
            .expect("events")
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
    );
    let reviews = fixture.dir.path().join("worktrees").join("reviews");
    let checkout_name = reviewer_session_id.to_string();
    let diff_name = format!("{}.diff", reviewer_session_id);
    let leftovers = std::fs::read_dir(&reviews)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name == &checkout_name || name == &diff_name)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "review artifacts remained: {leftovers:?}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_reviewer_refuses_an_agent_that_does_not_report_a_session_model() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script
        .as_object_mut()
        .expect("script object")
        .remove("configOptions");
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let spawn = review_spawn(&fixture, head);
    let reviewer_session_id = spawn.session_id;

    let error = supervisor
        .spawn_reviewer(spawn)
        .await
        .expect_err("unknown reviewer model refusal");

    assert!(
        matches!(error, crewdeck_crew::Error::AgentModelUnknown { session_id } if session_id == reviewer_session_id),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .iter()
            .all(|session| session.role != SessionRole::Reviewer)
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .events(fixture.task.id)
            .expect("events")
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewer_startup_timeout_cancels_startup_and_cleans_the_review_material() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionNew"]["hang"] = json!(true);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let runtime = fixture
        .agent_runtime()
        .startup_timeout(std::time::Duration::from_secs(1));
    let supervisor = fixture.supervisor_with_runtime(runtime);
    let spawn = review_spawn(&fixture, head);
    let reviewer_session_id = spawn.session_id;
    let spawning = supervisor.clone();
    let started = tokio::spawn(async move { spawning.spawn_reviewer(spawn).await });
    let lines = fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/new".to_owned()))
        .await;
    let pid = last_agent_pid(&lines);
    let (url, key) = mcp_key(&lines, "session/new");
    let (checkout, diff, state) = review_artifact_paths(&fixture, reviewer_session_id);

    let error = tokio::time::timeout(std::time::Duration::from_secs(10), started)
        .await
        .expect("reviewer startup did not time out")
        .expect("startup task")
        .expect_err("startup timeout");

    assert!(
        matches!(error, crewdeck_crew::Error::ReviewStartupTimeout { session_id } if session_id == reviewer_session_id),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .sessions(fixture.task.id)
            .expect("sessions")
            .iter()
            .all(|session| session.role != SessionRole::Reviewer)
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .events(fixture.task.id)
            .expect("events")
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
    );
    assert!(!checkout.exists(), "the review checkout was removed");
    assert!(!diff.exists(), "the review diff was removed");
    assert!(!state.exists(), "the reviewer state was removed");
    let response = reqwest::Client::new()
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {key}"))
        .body(INIT_BODY)
        .send()
        .await
        .expect("revoked key response");
    assert_eq!(response.status(), 401);
    wait_for_process_exit(pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_sign_in_failure_closes_the_agent_session() {
    let fixture = crate::support::Fixture::new(&json!([{
        "steps":[],
        "error":{"code":-32000,"message":"sign in required"}
    }]))
    .await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();

    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    let lines = fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/close".to_owned()))
        .await;

    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let pid = last_agent_pid(&lines);
    wait_for_process_exit(pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_closes_a_live_review_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let pid = last_agent_pid(&fixture.log_lines());

    supervisor.shutdown().await;

    assert!(methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    wait_for_process_exit(pid).await;
    fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_reconciliation_marks_a_crashed_reviewer_dead_and_removes_the_checkout() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let checkout = fixture
        .dir
        .path()
        .join("worktrees")
        .join("reviews")
        .join(session.id.to_string());

    let (fixture, supervisor) = fixture.crash(supervisor).await;
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);

    supervisor
        .reconcile_reviewers_at_startup()
        .await
        .expect("reconcile reviewers");

    let row = fixture.session_row(session.id);
    assert_eq!(row.state, SessionState::Dead);
    assert!(!checkout.exists());
    let lines = fixture.log_lines();
    let load = lines
        .iter()
        .position(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/load"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .expect("reviewer reconnect for close");
    assert!(
        lines[load..].iter().any(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/close"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        }),
        "reviewer reconnect did not close the stored session"
    );
    assert!(fixture.assistant_messages().iter().any(|message| matches!(
        &message.body,
        InboxMessageBody::SessionDied { session_id, reason }
            if *session_id == session.id
                && reason == "the review crewmate cannot resume after a restart; settle the task as done again for a fresh review"
    )));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_refuses_a_reviewer_marks_it_dead_and_removes_the_checkout() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let checkout = fixture
        .dir
        .path()
        .join("worktrees")
        .join("reviews")
        .join(session.id.to_string());
    supervisor.shutdown().await;
    drop(supervisor);
    let supervisor = fixture.supervisor();

    let error = supervisor
        .recover(session.id)
        .await
        .expect_err("reviewer recover");

    assert!(
        matches!(error, crewdeck_crew::Error::ReviewerNotResumable(id) if id == session.id),
        "{error}"
    );
    let row = fixture.session_row(session.id);
    assert_eq!(row.state, SessionState::Dead);
    assert!(!checkout.exists());
    let lines = fixture.log_lines();
    let load = lines
        .iter()
        .position(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/load"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .expect("reviewer reconnect for close");
    assert!(
        lines[load..].iter().any(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/close"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        }),
        "reviewer reconnect did not close the stored session"
    );
    assert!(fixture.assistant_messages().iter().any(|message| matches!(
        &message.body,
        InboxMessageBody::SessionDied { session_id, reason }
            if *session_id == session.id
                && reason == "the review crewmate cannot resume after a restart; settle the task as done again for a fresh review"
    )));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_reviewer_reconnects_when_the_close_transport_drops() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionClose"]["exitFirst"] = json!(true);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let row = fixture.session_row(session.id);

    supervisor.close(session.id).await.expect("close reviewer");

    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    let lines = fixture.log_lines();
    let load = lines
        .iter()
        .position(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/load"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .expect("reviewer reconnect after the dropped close");
    let closes = lines[load..]
        .iter()
        .filter(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/close"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .count();
    assert_eq!(closes, 1, "the reconnected reviewer was not closed");
    let all_closes = lines
        .iter()
        .filter(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/close"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .count();
    assert_eq!(
        all_closes, 2,
        "expected the dropped close and the reconnect close"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_reconciliation_bounds_a_hung_reviewer_reconnect_close() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionLoad"]["sleepMs"] = json!(60_000);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let row = fixture.session_row(session.id);
    let acp_session_id = row.acp_session_id.clone();
    let (fixture, supervisor) = fixture.crash(supervisor).await;

    let reconciling = {
        let supervisor = supervisor.clone();
        tokio::spawn(async move { supervisor.reconcile_reviewers_at_startup().await })
    };
    fixture
        .wait_for_log(move |lines| {
            lines.iter().any(|line| {
                line["type"] == "received"
                    && line["message"]["method"] == "session/load"
                    && line["message"]["params"]["sessionId"] == acp_session_id
            })
        })
        .await;
    let reconnect_pid = last_agent_pid(&fixture.log_lines());
    fixture.clock.advance_to(TEST_START_MS + 20_000);

    tokio::time::timeout(std::time::Duration::from_secs(10), reconciling)
        .await
        .expect("reviewer reconnect close was not bounded")
        .expect("reconcile join")
        .expect("reconcile reviewers");

    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let lines = fixture.log_lines();
    let load = lines
        .iter()
        .position(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/load"
                && line["message"]["params"]["sessionId"] == row.acp_session_id
        })
        .expect("reviewer reconnect");
    assert!(
        !lines[load..].iter().any(|line| {
            line["type"] == "received" && line["message"]["method"] == "session/close"
        }),
        "the hung reconnect unexpectedly completed the close"
    );
    wait_for_process_exit(reconnect_pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_reviewer_that_is_already_closing_waits_for_that_close() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionClose"]["sleepMs"] = json!(500);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;

    let first = {
        let supervisor = supervisor.clone();
        tokio::spawn(async move { supervisor.close(session.id).await })
    };
    fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/close".to_owned()))
        .await;
    supervisor
        .close(session.id)
        .await
        .expect("close a closing reviewer");

    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    first.await.expect("join first close").expect("first close");
    assert_eq!(
        methods(&fixture.log_lines())
            .iter()
            .filter(|method| method.as_str() == "session/close")
            .count(),
        1
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_ends_the_wait_for_a_reviewer_that_is_already_closing() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionClose"]["sleepMs"] = json!(600_000);
    fixture.rewrite_script(&script);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;

    let first = {
        let supervisor = supervisor.clone();
        tokio::spawn(async move { supervisor.close(session.id).await })
    };
    fixture
        .wait_for_log(|lines| methods(lines).contains(&"session/close".to_owned()))
        .await;
    supervisor.stop_deliveries();
    let error = supervisor
        .close(session.id)
        .await
        .expect_err("the wait was cut off");

    assert!(
        matches!(error, crewdeck_crew::Error::ShuttingDown),
        "{error}"
    );
    first.abort();
    let _ = first.await;
    fixture.stop(supervisor).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_does_not_wait_for_a_git_cleanup_that_hangs() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let checkout = fixture
        .dir
        .path()
        .join("worktrees/reviews")
        .join(session.id.to_string());
    let lock = repo
        .join(".git/worktrees")
        .join(session.id.to_string())
        .join("locked");
    let pipe = std::process::Command::new("mkfifo")
        .arg(&lock)
        .status()
        .expect("run mkfifo");
    assert!(pipe.success());

    let close = || {
        let supervisor = supervisor.clone();
        tokio::spawn(async move { supervisor.close(session.id).await })
    };
    let closing = close();
    let opened = lock.clone();
    let mut hung_git = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        tokio::task::spawn_blocking(move || std::fs::File::options().write(true).open(opened)),
    )
    .await
    .expect("git reads the worktree lock")
    .expect("join the pipe")
    .expect("open the pipe");
    let waiting = close();
    tokio::task::yield_now().await;

    supervisor.stop_deliveries();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        for close in [waiting, closing] {
            let error = close
                .await
                .expect("join the close")
                .expect_err("the close was cut off");
            assert!(
                matches!(error, crewdeck_crew::Error::ShuttingDown),
                "{error}"
            );
        }
        supervisor.shutdown().await;
        while std::io::Write::write(&mut hung_git, b" ").is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the quit waited for git");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    assert!(checkout.exists());

    std::fs::remove_file(&lock).expect("remove the pipe");
    drop(supervisor);
    let restarted = fixture.supervisor();
    restarted
        .reconcile_reviewers_at_startup()
        .await
        .expect("reconcile reviewers");

    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    assert!(!checkout.exists());
    fixture.stop(restarted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reported_reviewer_is_closed_at_the_deadline_without_a_timeout_report() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    fixture
        .store
        .writer()
        .record_review(
            session.id,
            ReviewVerdict::LooksGood,
            "the change is sound".to_owned(),
            Vec::new(),
        )
        .await
        .expect("record review");

    fixture
        .clock
        .advance_to(TEST_START_MS + 30 * 60 * 1_000 + 1);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if fixture.session_row(session.id).state == SessionState::Closed {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("reported reviewer was not closed at the deadline");

    assert!(
        fixture.assistant_messages().iter().all(|message| !matches!(
            &message.body,
            InboxMessageBody::CrewReport { session_id, report }
                if *session_id == session.id
                    && report == "The review crewmate did not finish within 30 minutes. crewdeck stopped it without a verdict."
        )),
        "a timeout report replaced the recorded verdict"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_a_model_check_that_hangs() {
    let fixture = crate::support::Fixture::new(&json!([])).await;
    let mut script = base_script(&json!([]));
    script["initialize"]["sleepMs"] = json!(600_000);
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();
    let checking = supervisor.clone();
    let check =
        tokio::spawn(async move { checking.models(crewdeck_types::AgentKind::Devin).await });
    let lines = fixture.wait_for_log(|lines| !lines.is_empty()).await;

    supervisor.shutdown().await;

    wait_for_process_exit(last_agent_pid(&lines)).await;
    let error = check
        .await
        .expect("model check task")
        .expect_err("the model check was ended");
    assert!(
        matches!(error, crewdeck_crew::Error::ShuttingDown),
        "{error}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_returns_the_models_advertised_by_the_agent_check() {
    let fixture = crate::support::Fixture::new(&json!([])).await;
    let mut script = base_script(&json!([]));
    script["initialize"]["authStatus"] = json!(true);
    script["authStatus"] = json!({"state":"authenticated"});
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"swe-2-1-medium",
        "options":[
            {"value":"swe-2-1-medium","name":"SWE"},
            {"value":"opus","name":"Opus"}
        ]
    }]);
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();

    let models = supervisor
        .models(crewdeck_types::AgentKind::Devin)
        .await
        .expect("models");

    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["swe-2-1-medium", "opus"]
    );
    let lines = fixture.log_lines();
    let new_session = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .expect("model check session");
    let cwd = std::path::PathBuf::from(
        new_session["message"]["params"]["cwd"]
            .as_str()
            .expect("model check cwd"),
    );
    assert!(
        cwd.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("crewdeck-model-check-")),
        "{}",
        cwd.display()
    );
    assert!(!cwd.starts_with(fixture.dir.path().join("repo")));
    assert!(!cwd.starts_with(fixture.dir.path().join("agent-state")));
    assert!(!cwd.exists(), "the model check state was removed");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_builder_spawn_writes_the_confined_launch_plan() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.task.project_id, crewdeck_types::AgentKind::Codex)
        .await
        .expect("set crew agent");
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(SpawnRequest {
            mode: None,
            ..fixture.spawn_request("open")
        })
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;

    let state_dir = fixture
        .dir
        .path()
        .join("agent-state")
        .join(session.id.to_string());
    let plan: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(state_dir.join("codex-launch.json")).expect("launch plan"),
    )
    .expect("plan json");
    let filesystem = plan["filesystem"].as_object().expect("filesystem map");
    let access = |path: &std::path::Path| {
        filesystem
            .get(&dunce::simplified(path).to_string_lossy().into_owned())
            .and_then(serde_json::Value::as_str)
    };

    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(fixture.task.id.to_string());
    let gitdir_text = std::fs::read_to_string(worktree.join(".git")).expect("gitdir file");
    let admin = worktree
        .join(
            gitdir_text
                .trim()
                .strip_prefix("gitdir:")
                .expect("gitdir")
                .trim(),
        )
        .canonicalize()
        .expect("admin dir");
    let commondir_text = std::fs::read_to_string(admin.join("commondir")).expect("commondir");
    let common = admin
        .join(commondir_text.trim())
        .canonicalize()
        .expect("common dir");

    assert_eq!(access(&common), Some("read"), "common dir: {filesystem:?}");
    assert_eq!(access(&common.join("objects")), Some("write"));
    assert_eq!(access(&admin), Some("write"));
    for control in ["commondir", "gitdir", "config.worktree"] {
        assert_eq!(access(&admin.join(control)), Some("read"), "{control}");
    }
    let lines = fixture.log_lines();
    let temp = std::path::PathBuf::from(
        lines
            .iter()
            .find(|line| line["type"] == "start")
            .expect("agent start")["env"]["TMPDIR"]
            .as_str()
            .expect("TMPDIR"),
    );
    assert!(
        temp.starts_with(dunce::simplified(&admin)),
        "{temp:?} is outside {admin:?}"
    );
    assert_eq!(access(&temp), Some("write"));
    std::fs::write(temp.join("left-behind"), "scratch").expect("temp file");
    let task_refs = format!("refs/heads/crewdeck/work/{}", fixture.task.id);
    for granted in [
        common.join(&task_refs),
        common.join("logs").join(&task_refs),
    ] {
        assert_eq!(access(&granted), Some("write"), "{filesystem:?}");
    }
    for shared in ["crewdeck", "crewdeck/task", "crewdeck/work"] {
        for refs in ["refs/heads", "logs/refs/heads"] {
            assert_eq!(access(&common.join(refs).join(shared)), None, "{shared}");
        }
    }

    let data_dir = fixture.dir.path();
    let data_canonical = data_dir.canonicalize().expect("canonical data dir");
    assert!(
        access(data_dir) == Some("deny") || access(&data_canonical) == Some("deny"),
        "data dir not denied: {filesystem:?}"
    );
    let home = dirs::home_dir().expect("home");
    let ssh = home.join(".ssh");
    let ssh_canonical = ssh.canonicalize().unwrap_or_else(|_| ssh.clone());
    assert!(
        access(&ssh) == Some("deny") || access(&ssh_canonical) == Some("deny"),
        "~/.ssh not denied: {filesystem:?}"
    );
    supervisor.close(session.id).await.expect("close builder");
    let git = crewdeck_git::Git::new(
        fixture.dir.path().join("repo"),
        fixture.dir.path().join("worktrees"),
    );
    let task_worktree = git
        .open_worktree(fixture.task.id)
        .await
        .expect("task worktree");
    git.discard(&task_worktree, crewdeck_git::DiscardUncommitted::No)
        .await
        .expect("discard");
    assert!(!worktree.exists(), "the worktree was removed");
    assert!(!admin.exists(), "the temp folder was removed");
    fixture.stop(supervisor).await;
}

async fn reviewer_prompt(accepts_pictures: bool) -> Vec<serde_json::Value> {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["initialize"]["image"] = json!(accepts_pictures);
    fixture.rewrite_script(&script);
    let head = git_output(&fixture.dir.path().join("repo"), &["rev-parse", "HEAD"]);
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message_with_files(
            fixture.task.project_id,
            "look".to_owned(),
            vec![
                AttachmentFile {
                    name: "shot.png".to_owned(),
                    content: crate::support::PICTURE.to_vec(),
                },
                AttachmentFile {
                    name: "notes.md".to_owned(),
                    content: b"notes".to_vec(),
                },
                AttachmentFile {
                    name: "left-out.png".to_owned(),
                    content: [crate::support::PICTURE, b"left out"].concat(),
                },
                AttachmentFile {
                    name: "left-out.md".to_owned(),
                    content: b"left out".to_vec(),
                },
            ],
        )
        .await
        .expect("post");
    let (task, _) = writer
        .create_task_from_message(fixture.task.project_id, "job", "brief", message.id, None)
        .await
        .expect("task");
    let InboxMessageBody::UserMessage { attachments, .. } = message.body else {
        panic!("not a user message")
    };
    let mut fixture = fixture;
    fixture.task = task;
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder_with(
        &fixture,
        MessageContent {
            text: "opening prompt".to_owned(),
            attachments: attachments[..2].iter().map(|file| file.id).collect(),
        },
    )
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(review_spawn(&fixture, head))
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let prompt = fixture
        .log_lines()
        .into_iter()
        .filter(|line| line["message"]["method"] == "session/prompt")
        .find_map(|line| line["message"]["params"]["prompt"].as_array().cloned())
        .expect("reviewer prompt");
    supervisor.close(session.id).await.expect("close");
    fixture.stop(supervisor).await;
    prompt
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_gets_the_files_that_the_crewmate_got() {
    let prompt = reviewer_prompt(true).await;
    let pictures = prompt
        .iter()
        .filter(|part| part["type"] == "image")
        .collect::<Vec<_>>();
    assert_eq!(pictures.len(), 1, "{prompt:?}");
    assert!(prompt.iter().any(|part| part["text"] == "notes"));
    assert!(
        !json!(prompt).to_string().contains("left-out"),
        "{prompt:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_that_cannot_see_a_picture_is_told_which_one() {
    let prompt = reviewer_prompt(false).await;
    assert!(prompt.iter().all(|part| part["type"] == "text"));
    assert!(prompt.iter().any(|part| part["text"] == "notes"));
    let text = prompt[0]["text"].as_str().expect("text");
    assert!(
        text.contains("pictures that you cannot see") && text.contains("\"shot.png\""),
        "{text}"
    );
    assert!(!text.contains("left-out"), "{text}");
}
