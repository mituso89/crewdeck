#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

mod support;

use std::sync::Arc;

use crewdeck_acp::{AgentRuntime, AgentSession, PermissionDecision, StopReason};
use serde_json::{Value, json};
use support::{FakeFixture, base_script, close_session, recording_handler, update_tool_call};

fn options(allow: bool) -> Value {
    let mut options = Vec::new();
    if allow {
        options.push(json!({"optionId":"allow_once","name":"Allow","kind":"allow_once"}));
    }
    options.push(json!({"optionId":"switch_bypass","name":"Yes, switch to bypass mode","kind":"allow_always"}));
    options.push(json!({"optionId":"reject_once","name":"Reject","kind":"reject_once"}));
    Value::Array(options)
}

fn permission_script(with_tool_call: bool, options: &Value) -> Value {
    let mut steps = Vec::new();
    if with_tool_call {
        steps.push(json!({"type":"update","update":update_tool_call("call-1")}));
    }
    steps.push(json!({
        "type":"permission",
        "toolCall":{
            "toolCallId":"call-1",
            "_meta":{
                "cognition.ai/editableCommand":"touch gate.txt",
                "cognition.ai/permissionRule":"Exec(touch)"
            }
        },
        "options":options,
    }));
    base_script(&json!([
        {"steps":steps,"response":{"stopReason":"end_turn","usage":null}}
    ]))
}

async fn run_case(
    decision: PermissionDecision,
    options: &Value,
    with_tool_call: bool,
) -> (Vec<crewdeck_acp::PermissionRequest>, Vec<Value>, StopReason) {
    let fixture = FakeFixture::new(&permission_script(with_tool_call, options));
    let (handler, seen) = recording_handler(vec![decision]);
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(handler))
        .await
        .unwrap();
    let outcome = started.session.prompt("run it".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;
    let seen = seen.lock().unwrap().clone();
    (seen, fixture.log_lines(), outcome.stop_reason)
}

fn selected_option(log: &[Value]) -> Option<String> {
    log.iter()
        .find(|line| line["type"] == "permissionOutcome")
        .and_then(|line| line["outcome"]["optionId"].as_str().map(str::to_owned))
}

fn outcome_kind(log: &[Value]) -> &str {
    log.iter()
        .find(|line| line["type"] == "permissionOutcome")
        .and_then(|line| line["outcome"]["outcome"].as_str())
        .unwrap()
}

#[tokio::test]
async fn permission_request_is_joined_and_allow_once_maps_by_id() {
    let (seen, log, stop) = run_case(PermissionDecision::AllowOnce, &options(true), true).await;
    assert_eq!(stop, StopReason::EndTurn);
    assert_eq!(seen.len(), 1);
    let request = &seen[0];
    assert_eq!(request.tool_call_id, "call-1");
    let tool_call = request.tool_call.as_ref().unwrap();
    assert_eq!(tool_call.title, "touch gate.txt");
    assert_eq!(tool_call.kind, crewdeck_acp::ToolKind::Execute);
    assert_eq!(
        tool_call.raw_input.as_ref().unwrap()["command"],
        "touch gate.txt"
    );
    assert_eq!(request.command.as_deref(), Some("touch gate.txt"));
    assert_eq!(request.rule.as_deref(), Some("Exec(touch)"));
    assert_eq!(request.options.len(), 3);
    assert_eq!(selected_option(&log).as_deref(), Some("allow_once"));
    assert_eq!(outcome_kind(&log), "selected");
}

#[tokio::test]
async fn reject_once_and_cancel_map_to_the_right_outcomes() {
    let (_, log, _) = run_case(PermissionDecision::RejectOnce, &options(true), true).await;
    assert_eq!(selected_option(&log).as_deref(), Some("reject_once"));
    assert_eq!(outcome_kind(&log), "selected");

    let (_, log, _) = run_case(PermissionDecision::Cancel, &options(true), true).await;
    assert_eq!(outcome_kind(&log), "cancelled");
    assert_eq!(selected_option(&log), None);
}

#[tokio::test]
async fn allow_once_never_falls_back_to_switch_bypass() {
    let (_, log, _) = run_case(PermissionDecision::AllowOnce, &options(false), true).await;
    assert_eq!(outcome_kind(&log), "cancelled");
    assert_eq!(selected_option(&log), None);
}

#[tokio::test]
async fn unknown_permission_tool_call_still_reaches_the_handler() {
    let (seen, log, _) = run_case(PermissionDecision::RejectOnce, &options(true), false).await;
    assert_eq!(seen.len(), 1);
    assert!(seen[0].tool_call.is_none());
    assert_eq!(selected_option(&log).as_deref(), Some("reject_once"));
}

#[tokio::test]
async fn closing_with_a_permission_pending_cancels_that_request() {
    let fixture = FakeFixture::new(&permission_script(true, &options(true)));
    let permission_started = Arc::new(tokio::sync::Notify::new());
    let notify = Arc::clone(&permission_started);
    let permissions = Arc::new(move |_request| {
        notify.notify_one();
        std::future::pending::<PermissionDecision>()
    });
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(permissions))
        .await
        .unwrap();
    let closing = started.session.clone();
    let (_prompt, close) = tokio::join!(started.session.prompt("work".to_owned()), async {
        permission_started.notified().await;
        closing.close().await
    });
    close.unwrap();
    let log = fixture.log_lines();
    assert_eq!(outcome_kind(&log), "cancelled");
}

#[tokio::test]
async fn cancelling_a_turn_cancels_its_pending_permission_request() {
    let fixture = FakeFixture::new(&permission_script(true, &options(true)));
    let permission_started = Arc::new(tokio::sync::Notify::new());
    let notify = Arc::clone(&permission_started);
    let permissions = Arc::new(move |_request| {
        notify.notify_one();
        std::future::pending::<PermissionDecision>()
    });
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(permissions))
        .await
        .unwrap();
    let (_prompt, cancel) = tokio::join!(started.session.prompt("work".to_owned()), async {
        permission_started.notified().await;
        started.session.cancel().await
    });
    cancel.unwrap();
    let log = fixture.log_lines();
    assert_eq!(outcome_kind(&log), "cancelled");
    close_session(started.session.clone()).await;
}

async fn permission_after_update(update: Value) -> Option<crewdeck_acp::ToolCallInfo> {
    let script = base_script(&json!([
        {
            "steps": [
                {"type":"update","update":update_tool_call("call-1")},
                {"type":"update","update":update},
                {
                    "type":"permission",
                    "toolCall":{"toolCallId":"call-1"},
                    "options":options(true),
                }
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ]));
    let fixture = FakeFixture::new(&script);
    let (handler, seen) = recording_handler(vec![PermissionDecision::RejectOnce]);
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(handler))
        .await
        .unwrap();
    started.session.prompt("run it".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    seen[0].tool_call.clone()
}

#[tokio::test]
async fn permission_join_sees_tool_call_updates_and_forgets_finished_calls() {
    let joined = permission_after_update(json!({
        "sessionUpdate":"tool_call_update",
        "toolCallId":"call-1",
        "title":"touch other.txt",
        "status":"in_progress",
        "locations":[{"path":"/repo/other.txt"}]
    }))
    .await
    .unwrap();
    assert_eq!(joined.title, "touch other.txt");
    assert_eq!(joined.status, crewdeck_acp::ToolStatus::InProgress);
    assert_eq!(joined.raw_input.unwrap()["command"], "touch gate.txt");
    assert_eq!(
        joined.locations,
        vec![std::path::PathBuf::from("/repo/other.txt")]
    );

    for status in ["completed", "failed"] {
        let joined = permission_after_update(json!({
            "sessionUpdate":"tool_call_update",
            "toolCallId":"call-1",
            "status":status,
            "rawOutput":{"exit":0}
        }))
        .await;
        assert!(joined.is_none(), "{status}: {joined:?}");
    }
}
