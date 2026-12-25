#![expect(clippy::expect_used, reason = "test helpers fail fast on setup errors")]

mod support;

use crewdeck_acp::{AgentRuntime, AgentSession, Error, SessionEvent, StopReason};
use serde_json::json;
use support::{FakeFixture, base_script, close_session, decision_handler, update_tool_call};

async fn next_event(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionEvent>,
) -> SessionEvent {
    tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("event timed out")
        .expect("event channel closed")
}

fn methods(fixture: &FakeFixture) -> Vec<String> {
    fixture
        .log_lines()
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn cancel_during_a_turn_resolves_cancelled_and_streams_failed_tool_update() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps": [
                {"type":"update","update":update_tool_call("call-1")},
                {"type":"waitForCancel"},
                {"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"failed"}}
            ],
            "response":{"stopReason":"cancelled","usage":{"totalTokens":9,"inputTokens":7,"outputTokens":2}}
        }
    ])));
    let runtime = fixture.runtime();
    let mut started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    let (prompt, cancel) = tokio::join!(started.session.prompt("work".to_owned()), async {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        started.session.cancel().await
    });
    cancel.unwrap();
    let outcome = prompt.unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert!(matches!(
        next_event(&mut started.events).await,
        SessionEvent::ToolCall(_)
    ));
    let update = next_event(&mut started.events).await;
    assert!(
        matches!(update, SessionEvent::ToolCallUpdate(ref update) if update.status == Some(crewdeck_acp::ToolStatus::Failed))
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn steer_mid_turn_merges_and_both_prompts_get_the_same_outcome() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps": [{"type":"waitForSteer"}],
            "response":{"stopReason":"end_turn","usage":{"totalTokens":8,"inputTokens":5,"outputTokens":3}}
        },
        {
            "steps": [],
            "response":{"stopReason":"refusal","usage":null}
        }
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    let (first, second) = tokio::join!(started.session.prompt("first".to_owned()), async {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        started.session.steer("second".to_owned()).await
    });
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first, second);
    assert_eq!(first.stop_reason, StopReason::EndTurn);
    let prompt_count = fixture
        .log_lines()
        .iter()
        .filter(|line| line["message"]["method"] == "session/prompt")
        .count();
    assert_eq!(prompt_count, 2);
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn load_replays_history_applies_mode_and_never_calls_resume() {
    let mut script = base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ]));
    script["sessionLoad"] = json!({
        "updates": [
            {"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"earlier question"}},
            {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"earlier answer"}}
        ]
    });
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime();
    let mut request = fixture.start_request(decision_handler(
        crewdeck_acp::PermissionDecision::AllowOnce,
    ));
    request.mode = Some("ask".to_owned());
    let mut started = runtime
        .load_session(request, "old-session".to_owned())
        .await
        .unwrap();
    assert_eq!(started.session.acp_session_id(), "old-session");
    let first = next_event(&mut started.events).await;
    assert!(
        matches!(first, SessionEvent::UserMessageChunk { text, .. } if text == "earlier question")
    );
    let second = next_event(&mut started.events).await;
    assert!(
        matches!(second, SessionEvent::AgentMessageChunk { text, .. } if text == "earlier answer")
    );
    close_session(started.session.clone()).await;
    let methods = methods(&fixture);
    assert!(methods.contains(&"session/load".to_owned()));
    assert!(methods.contains(&"session/set_mode".to_owned()));
    assert!(!methods.contains(&"session/resume".to_owned()));
    let log_lines = fixture.log_lines();
    let set_mode = log_lines
        .iter()
        .find(|line| line["message"]["method"] == "session/set_mode")
        .unwrap();
    assert_eq!(set_mode["message"]["params"]["modeId"], "ask");
}

#[tokio::test]
async fn sign_in_error_maps_at_session_new_first_prompt_and_not_later() {
    let mut script = base_script(&json!([]));
    script["sessionNew"] = json!({"error":{"code":-32000,"message":"Please log in"}});
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime();
    let error = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::SignInRequired { ref message, ref auth_methods, .. } if message == "Please log in" && auth_methods[0].id == "devin-browser"),
        "{error}"
    );

    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"error":{"code":-32000,"message":"Please log in"}},
        {"steps":[],"error":{"code":-32000,"message":"Please log in"}}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    let first = started.session.prompt("one".to_owned()).await.unwrap_err();
    assert!(matches!(first, Error::SignInRequired { .. }), "{first}");
    let second = started.session.prompt("two".to_owned()).await.unwrap_err();
    assert!(
        matches!(second, Error::Rpc { code: -32000, .. }),
        "{second}"
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn rpc_errors_show_the_reason_the_agent_sends_in_error_data() {
    for data in [
        json!({"details":"install the missing helper"}),
        json!("install the missing helper"),
    ] {
        let failure = json!({"code":-32603,"message":"Internal error","data":data});
        let mut script = base_script(&json!([]));
        script["sessionNew"] = json!({"error":failure});
        let fixture = FakeFixture::new(&script);
        let startup = fixture
            .runtime()
            .new_session(fixture.start_request(decision_handler(
                crewdeck_acp::PermissionDecision::AllowOnce,
            )))
            .await
            .unwrap_err();

        let fixture = FakeFixture::new(&base_script(&json!([{"steps":[],"error":failure}])));
        let started = fixture
            .runtime()
            .new_session(fixture.start_request(decision_handler(
                crewdeck_acp::PermissionDecision::AllowOnce,
            )))
            .await
            .unwrap();
        let prompt = started.session.prompt("one".to_owned()).await.unwrap_err();
        close_session(started.session.clone()).await;

        for error in [startup, prompt] {
            assert!(
                matches!(error, Error::Rpc { code: -32603, ref message, .. } if message == "Internal error"),
                "{error}"
            );
            assert_eq!(
                error.to_string(),
                "agent RPC error -32603: Internal error: install the missing helper"
            );
        }
    }
}

#[tokio::test]
async fn agent_exit_at_initialize_is_a_startup_error() {
    let mut script = base_script(&json!([]));
    script["initialize"]["exit"] = json!(true);
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime();
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        ))),
    )
    .await
    .expect("startup hung after agent exit")
    .unwrap_err();
    assert!(
        matches!(error, Error::Spawn(ref message) if message.contains("initialize")),
        "{error:?}"
    );
    assert!(
        fixture
            .log_lines()
            .iter()
            .any(|line| line["type"] == "exit")
    );
}

#[tokio::test]
async fn missing_agent_binary_is_not_installed() {
    let fixture = FakeFixture::new(&base_script(&json!([])));
    let mut profile = crewdeck_acp::AgentProfile::devin();
    profile.launch = crewdeck_acp::Launch::new(fixture.dir.path().join("missing-devin"));
    let runtime = crewdeck_acp::AcpRuntime::new(profile);
    let error = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotInstalled { .. }), "{error:?}");
}

#[tokio::test]
async fn close_sends_session_close_and_later_calls_are_closed() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    close_session(started.session.clone()).await;
    let error = started.session.prompt("late".to_owned()).await.unwrap_err();
    assert!(matches!(error, Error::Closed), "{error}");
    let methods = methods(&fixture);
    assert!(methods.contains(&"session/close".to_owned()));

    #[cfg(unix)]
    {
        let pid = fixture.log_lines()[0]["pid"].as_u64().unwrap();
        let status = std::process::Command::new("ps")
            .arg("-p")
            .arg(pid.to_string())
            .output()
            .unwrap()
            .status;
        assert!(!status.success(), "fake pid {pid} still exists");
    }
}

#[tokio::test]
async fn agent_crash_fails_a_pending_prompt_promptly() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[{"type":"exit"}],"response":{"stopReason":"end_turn","usage":null}}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        started.session.prompt("boom".to_owned()),
    )
    .await
    .expect("prompt hung after crash");
    assert!(matches!(result, Err(Error::Closed)), "{result:?}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let later = started.session.prompt("late".to_owned()).await.unwrap_err();
    assert!(matches!(later, Error::Closed), "{later}");
}

#[tokio::test]
async fn mcp_servers_are_sent_on_new_and_load_with_their_headers() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ])));
    let make_request = || {
        let mut request = fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        ));
        request.mcp_servers = vec![crewdeck_acp::McpServerSpec {
            name: "crewdeck".to_owned(),
            url: "http://127.0.0.1:9/mcp".to_owned(),
            headers: vec![("Authorization".to_owned(), "Bearer test-key".to_owned())],
        }];
        request
    };
    let runtime = fixture.runtime();
    let started = runtime.new_session(make_request()).await.unwrap();
    close_session(started.session.clone()).await;

    let runtime = fixture.runtime();
    let loaded = runtime
        .load_session(make_request(), "fake-session".to_owned())
        .await
        .unwrap();
    close_session(loaded.session.clone()).await;

    for method in ["session/new", "session/load"] {
        let received = fixture
            .log_lines()
            .into_iter()
            .find(|line| line["message"]["method"] == method)
            .unwrap();
        let server = &received["message"]["params"]["mcpServers"][0];
        assert_eq!(server["type"], "http");
        assert_eq!(server["name"], "crewdeck");
        assert_eq!(server["url"], "http://127.0.0.1:9/mcp");
        assert_eq!(server["headers"][0]["name"], "Authorization");
        assert_eq!(server["headers"][0]["value"], "Bearer test-key");
    }
}

#[tokio::test]
async fn detach_sends_no_close_and_ends_the_process() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        started.session.clone().detach(),
    )
    .await
    .expect("detach timed out")
    .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        started.session.wait_closed(),
    )
    .await
    .expect("close watch timed out");
    let methods = methods(&fixture);
    assert!(!methods.contains(&"session/close".to_owned()));

    #[cfg(unix)]
    {
        let pid = fixture.log_lines()[0]["pid"].as_u64().unwrap();
        let status = std::process::Command::new("ps")
            .arg("-p")
            .arg(pid.to_string())
            .output()
            .unwrap()
            .status;
        assert!(!status.success(), "fake pid {pid} still exists");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_start_leaves_no_agent_process_behind() {
    let initialize = json!({"initialize":{"sleepMs":600_000}});
    let new_session = json!({"sessionNew":{"hang":true}});
    for (step, hang, wrapped) in [
        ("initialize", &initialize, false),
        ("initialize", &initialize, true),
        ("session/new", &new_session, false),
        ("session/new", &new_session, true),
    ] {
        let mut script = base_script(&json!([]));
        for (section, values) in hang.as_object().unwrap() {
            for (name, value) in values.as_object().unwrap() {
                script[section][name] = value.clone();
            }
        }
        let fixture = FakeFixture::new(&script);
        let runtime = if wrapped {
            fixture.wrapped_runtime()
        } else {
            fixture.runtime()
        };
        let request = fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        ));
        tokio::select! {
            started = runtime.new_session(request) => panic!("{step} must hang: {started:?}"),
            reached = tokio::time::timeout(std::time::Duration::from_secs(60), async {
                while !std::fs::read_to_string(&fixture.log)
                    .is_ok_and(|log| log.contains(&format!("\"method\":\"{step}\"")))
                {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }) => reached.expect("the agent reaches the step"),
        }

        runtime.dropped_agents().ended().await;

        let pid = fixture.log_lines()[0]["pid"].as_u64().unwrap().to_string();
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while support::process_running(&pid) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the agent dropped at {step} still runs (wrapped: {wrapped})"));
    }
}

#[tokio::test]
async fn wait_closed_resolves_when_the_agent_exits() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null},"exitAfterResponse":true}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    match started.session.prompt("bye".to_owned()).await {
        Ok(outcome) => assert_eq!(outcome.stop_reason, StopReason::EndTurn),
        Err(Error::Closed) => {}
        Err(error) => panic!("prompt failed before the agent exit: {error}"),
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        started.session.wait_closed(),
    )
    .await
    .expect("agent exit was not observed");
    assert!(
        fixture
            .log_lines()
            .iter()
            .any(|line| line["type"] == "exit")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fake_agent_can_call_an_mcp_tool_and_substitute_saved_values() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps":[
                {"type":"mcpCall","tool":"post_card","arguments":{
                    "title":"first",
                    "bodyHtml":"<p>one</p>",
                    "shape":{"kind":"note"}
                },"saveAs":"card"},
                {"type":"mcpCall","tool":"post_card","arguments":{
                    "title":"{{card.id}}",
                    "bodyHtml":"<p>two</p>",
                    "shape":{"kind":"note"}
                }}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])));
    let store = std::sync::Arc::new(
        crewdeck_store::Store::open(fixture.dir.path().join("crewdeck.db")).unwrap(),
    );
    let project = store
        .writer()
        .create_project("demo", "/tmp/demo")
        .await
        .unwrap();
    let task = store
        .writer()
        .create_task(project.id, "work", "brief")
        .await
        .unwrap();
    let server = crewdeck_mcp::McpServer::start(std::sync::Arc::clone(&store))
        .await
        .unwrap();
    let grant = server.register(task.id).await.unwrap();
    let mut request = fixture.start_request(decision_handler(
        crewdeck_acp::PermissionDecision::AllowOnce,
    ));
    request.mcp_servers = vec![crewdeck_acp::McpServerSpec {
        name: "crewdeck".to_owned(),
        url: grant.url.clone(),
        headers: grant.headers(),
    }];
    let runtime = fixture.runtime();
    let started = runtime.new_session(request).await.unwrap();
    started.session.prompt("work".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;

    let cards = store.reader().unwrap().cards(task.id).unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].title, "first");
    assert_eq!(cards[1].title, cards[0].id.to_string());
    let results: Vec<_> = fixture
        .log_lines()
        .into_iter()
        .filter(|line| line["type"] == "mcpResult")
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["tool"], "post_card");
    assert_eq!(results[0]["result"]["structuredContent"]["title"], "first");
    server.shutdown().await.unwrap();
    store.close().await;
}
