#![expect(clippy::expect_used, reason = "test helpers fail fast on setup errors")]

mod support;

use crewdeck_acp::{AgentRuntime, AgentSession, SessionEvent, StopReason};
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

#[tokio::test]
async fn new_session_prompt_streams_events_and_parses_usage() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps": [
                {"type":"update","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}},
                {"type":"update","update":update_tool_call("call-1")},
                {"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"completed","rawOutput":{"exit":0}}},
                {"type":"update","update":{"sessionUpdate":"usage_update","used":12,"size":100,"cost":{"amount":0.25,"currency":"USD"},"_meta":{"cognition.ai/totalAcuCost":0.75}}}
            ],
            "response": {
                "stopReason":"end_turn",
                "usage":{"totalTokens":30,"inputTokens":20,"outputTokens":10,"cachedReadTokens":4,"thoughtTokens":2}
            }
        }
    ])));
    let runtime = fixture.runtime();
    let mut started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    assert_eq!(started.agent.name, "fake-acp");
    assert_eq!(started.agent.auth_methods[0].id, "devin-browser");

    let outcome = started.session.prompt("hello".to_owned()).await.unwrap();
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    let usage = outcome.usage.unwrap();
    assert_eq!(usage.input_tokens, 20);
    assert_eq!(usage.output_tokens, 10);
    assert_eq!(usage.total_tokens, 30);
    assert_eq!(usage.cached_read_tokens, Some(4));
    assert_eq!(usage.thought_tokens, Some(2));
    assert_eq!(usage.total_acu_cost, Some(0.75));

    let thought = next_event(&mut started.events).await;
    assert!(matches!(thought, SessionEvent::AgentThoughtChunk { text, .. } if text == "thinking"));
    let message = next_event(&mut started.events).await;
    assert!(matches!(message, SessionEvent::AgentMessageChunk { text, .. } if text == "answer"));
    let tool = next_event(&mut started.events).await;
    assert!(matches!(tool, SessionEvent::ToolCall(ref call) if call.tool_call_id == "call-1"));
    let update = next_event(&mut started.events).await;
    assert!(
        matches!(update, SessionEvent::ToolCallUpdate(ref update) if update.tool_call_id == "call-1")
    );
    let usage_event = next_event(&mut started.events).await;
    assert!(
        matches!(usage_event, SessionEvent::Usage(ref usage) if usage.used == 12 && usage.size == 100 && usage.total_acu_cost == Some(0.75) && usage.cost.as_ref().is_some_and(|cost| cost.currency == "USD"))
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn launch_uses_devin_config_model_and_exact_ask_rules() {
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

    let lines = fixture.log_lines();
    let argv = lines[0]["argv"].as_array().unwrap();
    let argv: Vec<&str> = argv.iter().map(|part| part.as_str().unwrap()).collect();
    let config = fixture.state_dir.join("devin-config.json");
    let config = config.to_string_lossy();
    let position = argv.iter().position(|part| *part == "--config").unwrap();
    assert_eq!(argv[position + 1], config.as_ref());
    assert_eq!(argv[position + 2], "--permission-mode");
    assert_eq!(argv[position + 3], "normal");
    assert_eq!(argv[position + 4], "acp");
    assert_eq!(argv[position + 5], "--model");
    assert_eq!(argv[position + 6], "swe-2-1-medium");
    assert_eq!(
        lines[0]["env"]["DEVIN_PERMISSION_MODE"].as_str(),
        Some("normal")
    );
    let config: serde_json::Value =
        serde_json::from_str(lines[0]["config"].as_str().unwrap()).unwrap();
    assert_eq!(config["version"], 1);
    let permissions = config["permissions"].as_object().unwrap();
    assert_eq!(
        permissions.keys().collect::<Vec<_>>(),
        vec!["ask"],
        "{permissions:?}"
    );
    assert_eq!(
        permissions["ask"],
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
}

#[tokio::test]
async fn devin_launch_replaces_a_preset_permission_mode() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ])));
    let runtime = fixture.runtime().env("DEVIN_PERMISSION_MODE", "dangerous");
    let started = runtime
        .new_session(fixture.start_request(decision_handler(
            crewdeck_acp::PermissionDecision::AllowOnce,
        )))
        .await
        .unwrap();
    close_session(started.session.clone()).await;

    let lines = fixture.log_lines();
    assert_eq!(
        lines[0]["env"]["DEVIN_PERMISSION_MODE"].as_str(),
        Some("normal")
    );
}
