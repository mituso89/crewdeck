use crate::support::{
    TEST_START_MS, base_script, immediate_turn, json_args, mcp_client, mcp_key, methods,
    next_event, received_prompts, spawn_and_wait, wait_for_turn,
};
use crewdeck_crew::CrewEvent;
use crewdeck_types::{
    CardShape, DecisionOption, InboxMessageBody, SessionState, TaskEventKind, TaskState,
};
use rmcp::model::CallToolRequestParams;
use serde_json::json;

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
        json!(["exec", "write", "edit", "Write(/**)", "Write(**)"])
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
async fn report_status_from_the_agent_lands_in_the_store_and_first_mate_inbox() {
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
    assert!(fixture.first_mate_messages().iter().any(|message| {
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
async fn a_running_progress_report_from_a_spawned_agent_reaches_the_first_mate() {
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
    assert!(fixture.first_mate_messages().iter().any(|message| {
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
async fn post_card_from_the_agent_lands_in_the_store_and_first_mate_inbox() {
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
    assert!(fixture.first_mate_messages().iter().any(|message| {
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
    crate::support::wait_for_death(&mut events, session.id).await;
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
    assert_eq!(
        methods(&fixture.log_lines())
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
