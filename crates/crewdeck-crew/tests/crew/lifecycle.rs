use crate::support::{
    TEST_START_MS, base_script, immediate_turn, last_agent_pid, mcp_client, mcp_key, methods,
    next_event, received_prompts, spawn_and_wait, task_state, wait_for_death,
    wait_for_process_exit, wait_for_turn,
};
use crewdeck_crew::{CrewEvent, ResumeOutcome};
use crewdeck_types::{
    AgentKind, AgentSessionId, InboxMessageBody, MoveStart, SessionRole, SessionState,
    TaskEventKind, TaskState,
};
use rmcp::model::CallToolRequestParams;
use serde_json::json;

const INIT_BODY: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#;

fn aliased_model_script() -> serde_json::Value {
    let mut script = base_script(&json!([immediate_turn()]));
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"swe-2-high",
        "options":[{"value":"swe-2-high","name":"SWE"}]
    }]);
    script["modelAliases"] = json!({"swe-2":"swe-2-high"});
    script
}

async fn record_unprompted_builder(
    fixture: &crate::support::Fixture,
    agent: AgentKind,
    model: &str,
) -> AgentSessionId {
    let git = crewdeck_git::Git::new(
        fixture.dir.path().join("repo"),
        fixture.dir.path().join("worktrees"),
    );
    let worktree = git
        .create_worktree(fixture.task.id, "main")
        .await
        .expect("worktree");
    let session_id = AgentSessionId::new();
    fixture
        .store
        .writer()
        .record_session(
            crewdeck_store::NewAgentSession {
                id: session_id,
                task_id: fixture.task.id,
                agent,
                model: Some(model.to_owned()),
                mode: Some("ask".to_owned()),
                acp_session_id: "missing-session".to_owned(),
                worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .expect("builder session");
    session_id
}

fn model_identity(fixture: &crate::support::Fixture, session_id: AgentSessionId) -> Option<String> {
    fixture
        .store
        .reader()
        .expect("reader")
        .session_model_identities(fixture.task.id)
        .expect("model identities")
        .get(&session_id)
        .cloned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_after_restart_loads_the_session_and_reapplies_the_mode() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (_, old_key) = mcp_key(&fixture.log_lines(), "session/new");
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    let (resumed_id, result) = results.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session.id);
    let row = crate::support::resumed(result);
    assert_eq!(row.state, SessionState::Active);

    let lines = fixture.log_lines();
    let starts: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "start")
        .collect();
    assert_eq!(starts.len(), 2, "a new agent process started");
    for start in starts {
        let config: serde_json::Value =
            serde_json::from_str(start["config"].as_str().expect("config")).expect("config json");
        assert!(config["permissions"]["ask"].is_array());
    }
    let load = lines
        .iter()
        .position(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .expect("session load");
    let set_mode = load
        + lines[load..]
            .iter()
            .position(|line| {
                line["type"] == "received" && line["message"]["method"] == "session/set_mode"
            })
            .expect("set mode");
    assert!(load < set_mode);
    assert_eq!(
        lines[load]["message"]["params"]["sessionId"],
        "fake-session"
    );
    assert_eq!(lines[set_mode]["message"]["params"]["modeId"], "ask");
    assert!(!methods(&lines).contains(&"session/resume".to_owned()));

    let (url, new_key) = mcp_key(&lines, "session/load");
    assert_ne!(old_key, new_key);
    let client = mcp_client(&url, &new_key).await;
    let read = client
        .call_tool(CallToolRequestParams::new("read_task"))
        .await
        .expect("read task");
    assert_eq!(read.is_error, Some(false));
    client.cancel().await.expect("client cancel");

    let response = reqwest::Client::new()
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {old_key}"))
        .body(INIT_BODY)
        .send()
        .await
        .expect("old key response");
    assert_eq!(response.status(), 401);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_after_restart_accepts_an_equivalent_worktree_path_spelling() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    supervisor.shutdown().await;
    drop(supervisor);
    let supervisor =
        fixture.supervisor_with_worktrees_dir(fixture.dir.path().join(".").join("worktrees"));
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));

    let results = supervisor.resume_all().await.expect("resume all");

    assert_eq!(results.len(), 1);
    let (session_id, outcome) = results.into_iter().next().expect("resume result");
    assert_eq!(session_id, session.id);
    assert_eq!(crate::support::resumed(outcome).state, SessionState::Active);
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_records_the_model_reported_by_a_loaded_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.rewrite_script(&aliased_model_script());
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let request = fixture.spawn_request("open");
    let session = supervisor.spawn(request).await.expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(session.model, "swe-2-high");
    fixture
        .store
        .writer()
        .update_session_settings(session.id, "swe-2", session.mode.clone())
        .await
        .expect("legacy launch model");
    fixture
        .store
        .writer()
        .replace_acp_session(session.id, session.acp_session_id.clone(), None)
        .await
        .expect("legacy unresolved model");
    assert_eq!(fixture.session_row(session.id).model, "swe-2");
    assert_eq!(model_identity(&fixture, session.id), None);

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let results = supervisor.resume_all().await.expect("resume all");

    assert_eq!(results.len(), 1);
    let (resumed_id, result) = results.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session.id);
    crate::support::resumed(result);
    assert_eq!(
        model_identity(&fixture, session.id).as_deref(),
        Some("swe-2-high")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_recovery_session_records_the_reported_model() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.rewrite_script(&aliased_model_script());
    let session_id = record_unprompted_builder(&fixture, AgentKind::Devin, "swe-2").await;
    fixture
        .store
        .writer()
        .replace_acp_session(session_id, "missing-session", None)
        .await
        .expect("legacy unresolved model");
    assert_eq!(model_identity(&fixture, session_id), None);
    let supervisor = fixture.supervisor();

    let row = supervisor.recover(session_id).await.expect("recover");

    assert_eq!(row.acp_session_id, "fake-session");
    assert_eq!(
        model_identity(&fixture, session_id).as_deref(),
        Some("swe-2-high")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_recovery_keeps_the_exact_model_stored_before_it() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"opus",
        "options":[{"value":"opus","name":"Opus"}]
    }]);
    script["turnInit"] = json!(false);
    fixture.rewrite_script(&script);
    let session_id = record_unprompted_builder(&fixture, AgentKind::Claude, "opus").await;
    fixture
        .store
        .writer()
        .record_session_model_identity(session_id, "claude-sonnet-5-5")
        .await
        .expect("exact model");
    let supervisor = fixture.supervisor();

    let row = supervisor.recover(session_id).await.expect("recover");

    assert_eq!(row.acp_session_id, "fake-session");
    assert_eq!(
        model_identity(&fixture, session_id).as_deref(),
        Some("claude-sonnet-5-5")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_devin_reload_that_reports_another_model_updates_the_identity() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    fixture.rewrite_script(&aliased_model_script());
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    assert_eq!(session.agent, AgentKind::Devin);
    assert_eq!(
        model_identity(&fixture, session.id).as_deref(),
        Some("swe-2-high")
    );
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let mut script = aliased_model_script();
    script["configOptions"][0]["options"][0]["_meta"] = json!({"behavesAs":"claude-opus-5-5"});
    fixture.rewrite_script(&script);

    let row = supervisor.recover(session.id).await.expect("recover");

    assert_eq!(row.acp_session_id, session.acp_session_id);
    assert_eq!(
        model_identity(&fixture, session.id).as_deref(),
        Some("claude-opus-5-5")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_recovery_without_a_reported_model_clears_the_stored_identity() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script
        .as_object_mut()
        .expect("script object")
        .remove("configOptions");
    fixture.rewrite_script(&script);
    let session_id = record_unprompted_builder(&fixture, AgentKind::Devin, "swe-2").await;
    assert_eq!(
        model_identity(&fixture, session_id).as_deref(),
        Some("swe-2")
    );
    let supervisor = fixture.supervisor();

    supervisor.recover(session_id).await.expect("recover");

    assert_eq!(model_identity(&fixture, session_id), None);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_marks_the_session_dead_when_session_load_fails() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.shutdown().await;
    drop(supervisor);
    let supervisor = fixture.supervisor();
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionLoad"]["error"] = json!({"code":-32603,"message":"load failed"});
    fixture.rewrite_script(&script);
    let error = supervisor
        .recover(session.id)
        .await
        .expect_err("recover fails");
    assert!(error.to_string().contains("agent error"), "{error}");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::SessionStateChanged {
                session_id,
                from: SessionState::Active,
                to: SessionState::Dead,
                reason,
            } if *session_id == session.id && reason.as_deref().is_some_and(|text| text.contains("load failed"))
        )
    }));
    assert!(fixture.assistant_messages().iter().any(|message| {
        matches!(
            &message.body,
            InboxMessageBody::SessionDied { session_id, reason }
                if *session_id == session.id && reason.contains("load failed")
        )
    }));
    let lines = fixture.log_lines();
    assert_eq!(
        methods(&lines)
            .iter()
            .filter(|method| *method == "session/load")
            .count(),
        3,
        "transient load failures are retried before the crewmate is stopped"
    );
    assert_eq!(
        methods(&lines)
            .iter()
            .filter(|method| *method == "session/new")
            .count(),
        1,
        "the failed load must not be replaced with a fresh session"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_marks_the_session_dead_when_its_worktree_is_missing() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.shutdown().await;
    drop(supervisor);
    let supervisor = fixture.supervisor();
    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(fixture.task.id.to_string());
    std::fs::remove_dir_all(worktree).expect("remove worktree");
    fixture.clock.advance_to(TEST_START_MS + 5_000);

    let error = supervisor
        .recover(session.id)
        .await
        .expect_err("recover fails");
    assert!(error.to_string().contains("worktree error"), "{error}");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 5_000
            && matches!(
                event.kind,
                TaskEventKind::SessionStateChanged {
                    session_id,
                    from: SessionState::Active,
                    to: SessionState::Dead,
                    ..
                } if session_id == session.id
            )
    }));
    let death_message = fixture
        .assistant_messages()
        .into_iter()
        .find(|message| {
            matches!(
                &message.body,
                InboxMessageBody::SessionDied { session_id, .. } if *session_id == session.id
            )
        })
        .expect("death message");
    assert_eq!(death_message.created_at_ms, TEST_START_MS + 5_000);
    fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_detaches_without_closing_the_agent_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.shutdown().await;
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    assert!(!methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_marks_the_session_closed_and_sends_session_close() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(session.id).await.expect("close");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    assert!(methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        matches!(
            event.kind,
            TaskEventKind::SessionStateChanged {
                to: SessionState::Closed,
                ..
            }
        )
    }));
    fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_recovers_of_a_dead_session_start_one_live_agent() {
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
    supervisor
        .steer(session.id, "after death")
        .await
        .expect("steer");
    fixture.rewrite_script(&base_script(&json!([
        {"steps":[{"type":"waitForCancel"}],"response":{"stopReason":"cancelled","usage":null}}
    ])));
    let starts =
        |lines: &[serde_json::Value]| lines.iter().filter(|line| line["type"] == "start").count();
    let starts_before = starts(&fixture.log_lines());

    let (first, second) = tokio::join!(
        supervisor.recover(session.id),
        supervisor.recover(session.id)
    );
    let results = [first, second];
    let recovered: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().ok())
        .collect();
    assert_eq!(recovered.len(), 1, "{results:?}");
    assert_eq!(recovered[0].state, SessionState::Active);
    assert!(results.iter().any(|result| matches!(
        result,
        Err(crewdeck_crew::Error::SessionStarting(id)) if *id == session.id
    )));

    fixture
        .wait_for_log(|lines| received_prompts(lines).contains(&"after death".to_owned()))
        .await;
    supervisor
        .interrupt(session.id)
        .await
        .expect("interrupt the recovered session");
    loop {
        if let CrewEvent::TurnEnded { session_id, .. } = next_event(&mut events).await
            && session_id == session.id
        {
            break;
        }
    }
    let lines = fixture.log_lines();
    assert_eq!(
        starts(&lines) - starts_before,
        1,
        "one agent process started"
    );
    assert_eq!(
        methods(&lines)
            .iter()
            .filter(|method| *method == "session/load")
            .count(),
        1
    );
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_racing_recover_never_leaves_a_live_agent_on_a_closed_session() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));

    let closer = supervisor.clone();
    let recoverer = supervisor.clone();
    let session_id = session.id;
    let close = tokio::spawn(async move { closer.close(session_id).await });
    let recover = tokio::spawn(async move { recoverer.recover(session_id).await });
    let close = close.await.expect("close task");
    let recover = recover.await.expect("recover task");

    let state = fixture.session_row(session.id).state;
    match state {
        SessionState::Closed => {
            assert!(close.is_ok(), "{close:?}");
            assert!(
                matches!(
                    recover,
                    Ok(_)
                        | Err(crewdeck_crew::Error::SessionStarting(_)
                            | crewdeck_crew::Error::SessionClosed(_))
                ),
                "{recover:?}"
            );
            assert!(matches!(
                supervisor.interrupt(session.id).await,
                Err(crewdeck_crew::Error::SessionNotLive(_))
            ));
        }
        SessionState::Active => {
            assert!(
                matches!(close, Err(crewdeck_crew::Error::SessionStarting(_))),
                "{close:?}"
            );
            assert_eq!(recover.expect("recover").state, SessionState::Active);
            supervisor
                .interrupt(session.id)
                .await
                .expect("recovered session is live");
            supervisor
                .close(session.id)
                .await
                .expect("close after recover");
            assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
        }
        SessionState::Dead => panic!("session unexpectedly dead"),
    }
    fixture.stop(supervisor).await;
}

fn agent_starts(lines: &[serde_json::Value]) -> usize {
    lines.iter().filter(|line| line["type"] == "start").count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_all_closes_a_session_whose_task_finished_and_resumes_the_rest() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let other_task = fixture.extra_task("other").await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let done = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let mut other_script = base_script(&json!([immediate_turn()]));
    other_script["sessionNew"]["sessionId"] = json!("fake-session-two");
    fixture.rewrite_script(&other_script);
    let other = supervisor
        .spawn(fixture.spawn_request_for(other_task.id, "other"))
        .await
        .expect("spawn other");
    wait_for_turn(&mut events, other.id).await;
    fixture
        .store
        .writer()
        .transition_task(
            fixture.task.id,
            TaskState::Done,
            Some("finished".to_owned()),
        )
        .await
        .expect("finish task");

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    fixture.clock.advance_to(TEST_START_MS + 5_000);
    let starts_before = agent_starts(&fixture.log_lines());
    let results = supervisor.resume_all().await.expect("resume all");

    assert_eq!(results.len(), 2);
    for (session_id, outcome) in results {
        if session_id == done.id {
            assert!(
                matches!(
                    outcome,
                    ResumeOutcome::ClosedTaskFinished {
                        task_id,
                        state: TaskState::Done,
                    } if task_id == fixture.task.id
                ),
                "{outcome:?}"
            );
        } else {
            assert_eq!(session_id, other.id);
            assert_eq!(crate::support::resumed(outcome).state, SessionState::Active);
        }
    }
    assert_eq!(
        agent_starts(&fixture.log_lines()) - starts_before,
        1,
        "only the unfinished task got an agent"
    );
    assert_eq!(fixture.session_row(done.id).state, SessionState::Closed);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 5_000
            && matches!(
                &event.kind,
                TaskEventKind::SessionStateChanged {
                    session_id,
                    to: SessionState::Closed,
                    reason: Some(reason),
                    ..
                } if *session_id == done.id && reason == "the task is already done"
            )
    }));
    assert!(matches!(
        supervisor.recover(done.id).await,
        Err(crewdeck_crew::Error::SessionClosed(id)) if id == done.id
    ));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_closes_a_dead_session_whose_task_was_cancelled() {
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
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Cancelled, None)
        .await
        .expect("cancel task");
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let starts_before = agent_starts(&fixture.log_lines());

    let error = supervisor
        .recover(session.id)
        .await
        .expect_err("recover should refuse");
    assert!(
        matches!(
            error,
            crewdeck_crew::Error::TaskFinished {
                task_id,
                state: TaskState::Cancelled,
            } if task_id == fixture.task.id
        ),
        "{error}"
    );
    assert_eq!(agent_starts(&fixture.log_lines()), starts_before);
    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_sessions()
            .expect("open sessions")
            .is_empty()
    );
    fixture.stop(supervisor).await;
}

async fn dead_session_with_slow_initialize(
    sleep_ms: u64,
) -> (
    crate::support::Fixture,
    crewdeck_crew::CrewSupervisor<crewdeck_acp::AcpRuntime>,
    AgentSessionId,
    usize,
) {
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
    let mut script = base_script(&json!([immediate_turn()]));
    script["initialize"]["sleepMs"] = json!(sleep_ms);
    fixture.rewrite_script(&script);
    let starts_before = agent_starts(&fixture.log_lines());
    (fixture, supervisor, session.id, starts_before)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_waits_for_a_starting_recover_and_stops_its_agent() {
    let (fixture, supervisor, session_id, starts_before) =
        dead_session_with_slow_initialize(300).await;
    let recoverer = supervisor.clone();
    let recover = tokio::spawn(async move { recoverer.recover(session_id).await });
    let lines = fixture
        .wait_for_log(move |lines| agent_starts(lines) > starts_before)
        .await;
    let pid = last_agent_pid(&lines);
    supervisor.shutdown().await;
    let recovered = recover.await.expect("recover task");

    assert!(
        matches!(recovered, Err(crewdeck_crew::Error::ShuttingDown)),
        "{recovered:?}"
    );
    assert!(matches!(
        supervisor.interrupt(session_id).await,
        Err(crewdeck_crew::Error::SessionNotLive(_))
    ));
    assert!(!methods(&fixture.log_lines()).contains(&"session/close".to_owned()));
    assert!(matches!(
        supervisor.recover(session_id).await,
        Err(crewdeck_crew::Error::ShuttingDown)
    ));
    wait_for_process_exit(pid).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_that_overlaps_a_move_ends_without_a_running_crewmate() {
    let (fixture, supervisor, session_id, starts_before) =
        dead_session_with_slow_initialize(1_500).await;
    let recoverer = supervisor.clone();
    let recover = tokio::spawn(async move { recoverer.recover(session_id).await });
    let lines = fixture
        .wait_for_log(move |lines| agent_starts(lines) > starts_before)
        .await;
    let pid = last_agent_pid(&lines);
    let writer = fixture.store.writer();
    writer
        .start_move(
            fixture.task.id,
            MoveStart {
                base: "main".to_owned(),
                head: "a".repeat(40),
                start: "a".repeat(40),
                commit: "b".repeat(40),
                to: None,
            },
        )
        .await
        .expect("start the move");

    let recovered = recover.await.expect("recover task");

    assert!(
        matches!(
            recovered,
            Err(crewdeck_crew::Error::Store(
                crewdeck_store::Error::TaskMoving(_)
            ))
        ),
        "{recovered:?}"
    );
    wait_for_process_exit(pid).await;
    assert_eq!(fixture.session_row(session_id).state, SessionState::Dead);
    assert!(matches!(
        supervisor.interrupt(session_id).await,
        Err(crewdeck_crew::Error::SessionNotLive(_))
    ));

    writer
        .stop_move(fixture.task.id, "not sent")
        .await
        .expect("stop the move");
    supervisor.recover(session_id).await.expect("recover later");
    assert_eq!(fixture.session_row(session_id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_does_not_hang_on_an_agent_that_never_answers_initialize() {
    let (fixture, supervisor, session_id, starts_before) =
        dead_session_with_slow_initialize(8_000).await;
    let recoverer = supervisor.clone();
    let recover = tokio::spawn(async move { recoverer.recover(session_id).await });
    let lines = fixture
        .wait_for_log(move |lines| agent_starts(lines) > starts_before)
        .await;
    let pid = last_agent_pid(&lines);

    let began = std::time::Instant::now();
    supervisor.shutdown().await;
    let waited = began.elapsed();
    assert!(waited < std::time::Duration::from_secs(7), "{waited:?}");
    assert!(
        !recover.is_finished(),
        "the agent start was still in flight"
    );

    let recovered = recover.await.expect("recover task");
    assert!(
        matches!(recovered, Err(crewdeck_crew::Error::ShuttingDown)),
        "{recovered:?}"
    );
    assert!(matches!(
        supervisor.interrupt(session_id).await,
        Err(crewdeck_crew::Error::SessionNotLive(_))
    ));
    let (url, key) = mcp_key(&fixture.log_lines(), "session/load");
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

async fn spawn_refused_by_shutdown_is_reported_stopped_when_never_prompted(
    initialize_sleep_ms: u64,
) {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["initialize"]["sleepMs"] = json!(initialize_sleep_ms);
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();
    let spawner = supervisor.clone();
    let request = fixture.spawn_request("open");
    let spawn = tokio::spawn(async move { spawner.spawn(request).await });
    let lines = fixture.wait_for_log(|lines| agent_starts(lines) > 0).await;
    let pid = last_agent_pid(&lines);
    supervisor.shutdown().await;
    let spawned = spawn.await.expect("spawn task");

    assert!(
        matches!(spawned, Err(crewdeck_crew::Error::ShuttingDown)),
        "{spawned:?}"
    );
    wait_for_process_exit(pid).await;
    let lines = fixture.log_lines();
    assert!(!methods(&lines).contains(&"session/close".to_owned()));
    assert!(received_prompts(&lines).is_empty());
    let sessions = fixture
        .store
        .reader()
        .expect("reader")
        .sessions(fixture.task.id)
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    let session_id = sessions[0].id;
    assert_eq!(sessions[0].state, SessionState::Dead);
    assert_eq!(
        task_state(&fixture.store, fixture.task.id),
        TaskState::Running
    );
    assert!(fixture.assistant_messages().iter().any(|message| matches!(
        message.body,
        InboxMessageBody::SessionDied { session_id: id, .. } if id == session_id
    )));

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let resumed = supervisor.resume_all().await.expect("resume all");
    assert_eq!(resumed.len(), 1, "{resumed:?}");
    let (resumed_id, outcome) = resumed.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session_id);
    assert!(matches!(outcome, ResumeOutcome::Failed(_)), "{outcome:?}");
    assert_eq!(fixture.session_row(session_id).state, SessionState::Dead);
    assert_eq!(
        fixture.session_row(session_id).acp_session_id,
        "fake-session"
    );
    let lines = fixture.log_lines();
    assert!(received_prompts(&lines).is_empty());
    assert_eq!(
        methods(&lines)
            .iter()
            .filter(|method| *method == "session/new")
            .count(),
        1,
        "a crewmate that cannot be loaded must not start fresh"
    );
    assert_eq!(
        task_state(&fixture.store, fixture.task.id),
        TaskState::Running
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_refused_by_shutdown_is_reported_stopped_when_never_prompted() {
    spawn_refused_by_shutdown_is_reported_stopped_when_never_prompted(300).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_finishing_after_the_shutdown_wait_is_reported_stopped_when_never_prompted() {
    spawn_refused_by_shutdown_is_reported_stopped_when_never_prompted(6_000).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_restart_resumes_active_sessions_and_records_the_event() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    let (session_id, task_id, outcome) = results.into_iter().next().expect("recovery");
    assert_eq!(session_id, session.id);
    assert_eq!(task_id, fixture.task.id);
    let row = crate::support::resumed(outcome);
    assert_eq!(row.state, SessionState::Active);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(
        events_read.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::SessionResumed { session_id: id } if *id == session.id
        )),
        "events: {events_read:?}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_restart_leaves_dead_sessions_alone() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    fixture
        .store
        .writer()
        .set_session_state(session.id, SessionState::Dead, Some("stopped".to_owned()))
        .await
        .expect("mark dead");
    fixture
        .store
        .writer()
        .acknowledge_inbox_message(
            fixture
                .assistant_messages()
                .iter()
                .find(|message| matches!(&message.body, InboxMessageBody::SessionDied { .. }))
                .expect("session died message")
                .id,
        )
        .await
        .expect("ack died message");
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert!(results.is_empty(), "{results:?}");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    assert!(
        !fixture
            .assistant_messages()
            .iter()
            .any(|message| matches!(&message.body, InboxMessageBody::SessionDied { .. })),
        "the assistant must not be told again"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_restart_marks_sessions_of_other_agents_dead() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let other = fixture.extra_task("other agent work").await;
    let foreign = fixture
        .store
        .writer()
        .record_session(
            crewdeck_store::NewAgentSession {
                id: AgentSessionId::new(),
                task_id: other.id,
                agent: AgentKind::Claude,
                model: Some("opus".to_owned()),
                mode: None,
                acp_session_id: "claude-acp".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening".to_owned(),
        )
        .await
        .expect("record foreign session");
    let supervisor = fixture.supervisor_with_devin_only();
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    let (session_id, _, outcome) = &results[0];
    assert_eq!(*session_id, foreign.id);
    assert!(matches!(outcome, ResumeOutcome::Failed(_)), "{outcome:?}");
    assert_eq!(fixture.session_row(foreign.id).state, SessionState::Dead);
    let died = fixture
        .assistant_messages()
        .iter()
        .find_map(|message| match &message.body {
            InboxMessageBody::SessionDied { session_id, reason } if *session_id == foreign.id => {
                Some(reason.clone())
            }
            _ => None,
        })
        .expect("session died message");
    assert!(
        died.contains("crewdeck restarted without a claude crew runtime"),
        "{died}"
    );
    let state = task_state(&fixture.store, other.id);
    assert_eq!(state, TaskState::Running, "task state must not change");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_restart_reports_unloadable_sessions_as_stopped_with_the_restart_reason() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionLoad"]["error"] = json!({"code":-32603,"message":"load failed"});
    fixture.rewrite_script(&script);
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    let (session_id, _, outcome) = &results[0];
    assert_eq!(*session_id, session.id);
    assert!(matches!(outcome, ResumeOutcome::Failed(_)), "{outcome:?}");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let died = fixture
        .assistant_messages()
        .iter()
        .find_map(|message| match &message.body {
            InboxMessageBody::SessionDied { session_id, reason } if *session_id == session.id => {
                Some(reason.clone())
            }
            _ => None,
        })
        .expect("session died message");
    assert!(
        died.contains("could not be resumed after crewdeck restarted"),
        "{died}"
    );
    assert!(died.contains("load failed"), "{died}");
    let state = task_state(&fixture.store, fixture.task.id);
    assert_eq!(state, TaskState::Running, "task state must not change");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_restart_drops_replayed_history_from_the_reply() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let mut script = base_script(&json!([immediate_turn(), immediate_turn()]));
    script["sessionLoad"]["updates"] = json!([
        {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old history chunk"}}
    ]);
    fixture.rewrite_script(&script);
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    crate::support::resumed(results.into_iter().next().expect("recovery").2);
    fixture
        .store
        .writer()
        .steer_session(session.id, "continue")
        .await
        .expect("steer");
    fixture.wait_for_crew_empty(session.id).await;
    let reports: Vec<_> = fixture
        .assistant_messages()
        .into_iter()
        .filter_map(|message| match &message.body {
            InboxMessageBody::CrewReport { report, .. } => Some(report.clone()),
            _ => None,
        })
        .collect();
    assert!(
        reports
            .iter()
            .all(|report| !report.contains("old history chunk")),
        "reports: {reports:?}"
    );
    fixture.stop(supervisor).await;
}

struct SilentOrigin {
    listener: std::net::TcpListener,
    base: String,
}

impl SilentOrigin {
    fn of(fixture: &crate::support::Fixture) -> Self {
        let repo = fixture.dir.path().join("repo");
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let silent = format!("git://{}/r.git", listener.local_addr().expect("address"));
        std::fs::write(repo.join("missing.txt"), "missing\n").expect("write");
        run(&["add", "missing.txt"]);
        let tree = run(&["write-tree"]);
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let commit = [
            &author[..],
            &["commit-tree", "-p", "HEAD", "-m", "next", &tree],
        ]
        .concat();
        let next = run(&commit);
        let base = format!("crewdeck/task/{}", crewdeck_types::TaskId::new());
        run(&["branch", &base, &next]);
        let blob = run(&["rev-parse", ":missing.txt"]);
        run(&["rm", "-q", "--cached", "missing.txt"]);
        for (key, value) in [
            ("remote.origin.url", silent.as_str()),
            ("remote.origin.promisor", "true"),
            ("remote.origin.partialclonefilter", "blob:none"),
        ] {
            run(&["config", key, value]);
        }
        let object = repo.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
        std::fs::rename(object, fixture.dir.path().join("object")).expect("remove object");
        Self { listener, base }
    }

    fn start_task(&self, fixture: &crate::support::Fixture) -> NewFolder {
        let git = crewdeck_git::Git::new(
            fixture.dir.path().join("repo"),
            fixture.dir.path().join("worktrees"),
        );
        let base = self.base.clone();
        tokio::spawn(async move {
            git.create_worktree(crewdeck_types::TaskId::new(), &base)
                .await
        })
    }

    async fn connection(&self) -> std::net::TcpStream {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                match self.listener.accept() {
                    Ok((connection, _)) => return connection,
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
                }
            }
        })
        .await
        .expect("a fetch started")
    }
}

type NewFolder = tokio::task::JoinHandle<crewdeck_git::Result<crewdeck_git::TaskWorktree>>;

async fn assert_stopped(task: NewFolder) {
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("the fetch ended")
        .expect("join")
        .expect_err("stopped");
    assert!(
        matches!(error, crewdeck_git::Error::MissingFilesStopped),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_a_running_fetch_of_missing_files() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let origin = SilentOrigin::of(&fixture);
    let task = origin.start_task(&fixture);
    let mut connection = origin.connection().await;

    supervisor.shutdown().await;

    assert_stopped(task).await;
    if cfg!(unix) {
        let ended = tokio::task::spawn_blocking(move || {
            connection.set_nonblocking(false)?;
            connection.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
            std::io::copy(&mut connection, &mut std::io::sink())
        });
        ended.await.expect("join").expect("the fetch let go");
    }
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_that_waited_for_another_fetch_does_not_start_its_own_after_the_shutdown() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let origin = SilentOrigin::of(&fixture);
    let first = origin.start_task(&fixture);
    let _connection = origin.connection().await;
    let second = origin.start_task(&fixture);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!second.is_finished());

    supervisor.shutdown().await;

    assert_stopped(first).await;
    assert_stopped(second).await;
    assert_stopped(origin.start_task(&fixture)).await;
    assert!(origin.listener.accept().is_err(), "another fetch started");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_supervisor_for_the_same_folder_can_fetch_missing_files_again() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let origin = SilentOrigin::of(&fixture);
    fixture.supervisor().shutdown().await;
    assert_stopped(origin.start_task(&fixture)).await;

    let supervisor = fixture.supervisor();
    let task = origin.start_task(&fixture);

    origin.connection().await;
    supervisor.shutdown().await;
    assert_stopped(task).await;
    fixture.stop(supervisor).await;
}
