use crate::support::{base_script, immediate_turn, wait_for_turn};
use crewdeck_crew::{CrewConfig, CrewRuntime, CrewRuntimes, CrewSupervisor, ReviewSpawn};
use crewdeck_types::{
    AgentKind, AgentSessionId, InboxMessageBody, ReviewRequest, SessionRole, SessionState,
    TaskState,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn options(values: &[(&str, &str)]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|(id, kind)| json!({"optionId":id,"name":id,"kind":kind}))
            .collect(),
    )
}

fn permission_script(options: &Value) -> Value {
    json!([
        {
            "steps":[
                {"type":"update","update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"call-1",
                    "name":"Bash",
                    "title":"touch gate.txt",
                    "kind":"execute",
                    "status":"pending",
                    "rawInput":{"command":"touch gate.txt"},
                    "_meta":{"claudeCode":{"toolName":"Bash"}}
                }},
                {
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "name":"Bash",
                        "status":"pending",
                        "rawInput":{"command":"touch gate.txt"},
                        "title":"touch gate.txt",
                        "kind":"execute"
                    },
                    "options":options,
                }
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])
}

fn script_with_model_choices(turns: &Value, current: &str, choices: &[&str]) -> Value {
    let mut script = base_script(turns);
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":current,
        "options":choices.iter().map(|choice| json!({"value":choice,"name":choice})).collect::<Vec<_>>()
    }]);
    script
}

fn script_with_model(turns: &Value, current: &str) -> Value {
    script_with_model_choices(turns, current, &[current])
}

async fn set_crew_agent(fixture: &crate::support::Fixture, agent: AgentKind) {
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.task.project_id, agent)
        .await
        .expect("set crew agent");
}

async fn permission_message(fixture: &crate::support::Fixture) -> crewdeck_types::CardId {
    let message = fixture
        .wait_for_assistant(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
        .await;
    let InboxMessageBody::PermissionRequested { card_id, .. } = message.body else {
        panic!("not a permission message")
    };
    card_id
}

fn permission_outcome(lines: &[Value]) -> Value {
    lines
        .iter()
        .find(|line| line["type"] == "permissionOutcome")
        .expect("permission outcome")["outcome"]
        .clone()
}

fn start_marker(lines: &[Value], marker: &str) -> bool {
    lines.iter().any(|line| {
        line["type"] == "start"
            && line["argv"]
                .as_array()
                .is_some_and(|argv| argv.iter().any(|arg| arg.as_str() == Some(marker)))
    })
}

fn last_start_marker(lines: &[Value]) -> Option<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "start")
        .filter_map(|line| line["argv"].as_array())
        .next_back()
        .and_then(|argv| {
            argv.iter().find_map(|arg| {
                arg.as_str()
                    .and_then(|arg| arg.strip_prefix("--fake-agent-"))
                    .map(str::to_owned)
            })
        })
}

async fn agent_permission_case(
    agent: AgentKind,
    wire_options: &[(&str, &str)],
    model: &str,
    expected_wire_allow: &str,
) {
    let turns = permission_script(&options(wire_options));
    let fixture = crate::support::Fixture::new(&turns).await;
    fixture.rewrite_script(&script_with_model(&turns, model));
    set_crew_agent(&fixture, agent).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();

    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");

    assert_eq!(session.agent, agent);
    assert_eq!(session.model, model);
    assert!(start_marker(
        &fixture.log_lines(),
        &format!("--fake-agent-{agent}")
    ));
    let card_id = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer permission");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    assert_eq!(permission_outcome(&lines)["optionId"], expected_wire_allow);
}

#[derive(Debug)]
struct FailingCredentials;

impl crewdeck_crew::CredentialSource for FailingCredentials {
    fn credentials(&self, agent: AgentKind) -> Result<crewdeck_acp::Credentials, String> {
        Err(format!("no saved key for {agent}"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_credentials_error_fails_the_spawn_before_an_agent_starts() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    set_crew_agent(&fixture, AgentKind::Claude).await;
    let supervisor = CrewSupervisor::new(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        CrewRuntimes::new([CrewRuntime {
            runtime: fixture.agent_runtime_for(AgentKind::Claude),
            builder_model: Some("opus".to_owned()),
        }]),
        CrewConfig {
            worktrees_dir: fixture.dir.path().join("worktrees"),
            state_dir: fixture.dir.path().join("agent-state"),
            data_dir: fixture.dir.path().to_path_buf(),
            credentials: Arc::new(FailingCredentials),
        },
    );

    let error = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect_err("spawn must fail");

    assert!(
        error
            .to_string()
            .contains("could not prepare claude credentials: no saved key for claude"),
        "{error}"
    );
    assert!(!start_marker(&fixture.log_lines(), "--fake-agent-claude"));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_project_builds_with_opus_and_claude_permission_ids() {
    agent_permission_case(
        AgentKind::Claude,
        &[("allow-once", "allow_once"), ("reject", "reject_once")],
        "opus",
        "allow-once",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_project_builds_with_its_default_model_and_codex_permission_ids() {
    agent_permission_case(
        AgentKind::Codex,
        &[("allow_once", "allow_once"), ("cancel", "reject_once")],
        "gpt-6-luna",
        "allow_once",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_keeps_its_first_builders_agent_for_later_builders() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let turns = json!([immediate_turn()]);
    let mut script = script_with_model_choices(&turns, "opus", &["opus", "gpt-6-luna"]);
    script["sessionNew"]["sessionId"] = json!("fake-session-{pid}");
    fixture.rewrite_script(&script);
    set_crew_agent(&fixture, AgentKind::Claude).await;
    let supervisor = fixture.supervisor();

    let first = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("first spawn");
    assert_eq!(first.agent, AgentKind::Claude);
    assert_eq!(first.model, "opus");
    supervisor
        .close(first.id)
        .await
        .expect("close first builder");
    set_crew_agent(&fixture, AgentKind::Codex).await;

    let second = supervisor
        .spawn(fixture.spawn_request("more work"))
        .await
        .expect("second spawn");
    assert_eq!(second.agent, AgentKind::Claude);
    assert_eq!(second.model, "opus");
    assert_eq!(
        last_start_marker(&fixture.log_lines()).as_deref(),
        Some("claude")
    );

    let new_task = fixture.extra_task("new work").await;
    let third = supervisor
        .spawn(fixture.spawn_request_for(new_task.id, "new work"))
        .await
        .expect("new task spawn");
    assert_eq!(third.agent, AgentKind::Codex);
    assert_eq!(third.model, "gpt-6-luna");
    assert_eq!(
        last_start_marker(&fixture.log_lines()).as_deref(),
        Some("codex")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_uses_the_agent_recorded_at_spawn_after_the_project_agent_changes() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let turns = json!([immediate_turn()]);
    fixture.rewrite_script(&script_with_model(&turns, "opus"));
    set_crew_agent(&fixture, AgentKind::Claude).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(session.agent, AgentKind::Claude);
    set_crew_agent(&fixture, AgentKind::Codex).await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let recovered = supervisor.recover(session.id).await.expect("recover");

    assert_eq!(recovered.agent, AgentKind::Claude);
    assert_eq!(recovered.state, SessionState::Active);
    let lines = fixture.log_lines();
    assert_eq!(last_start_marker(&lines).as_deref(), Some("claude"));
    assert!(!start_marker(&lines, "--fake-agent-codex"));
    fixture.stop(supervisor).await;
}

async fn reviewer_agent_case(
    builder_agent: AgentKind,
    builder_model: &str,
    reviewer_model: &str,
    expected_agent: AgentKind,
) {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let turns = json!([immediate_turn()]);
    fixture.rewrite_script(&script_with_model(&turns, reviewer_model));
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    fixture
        .store
        .writer()
        .record_session(
            crewdeck_store::NewAgentSession {
                id: AgentSessionId::new(),
                task_id: fixture.task.id,
                agent: builder_agent,
                model: builder_model.to_owned(),
                mode: None,
                acp_session_id: format!("builder-{}", AgentSessionId::new()),
                worktree_path: None,
                role: SessionRole::Builder,
            },
            "opening prompt".to_owned(),
        )
        .await
        .expect("builder session");
    let supervisor = fixture.supervisor();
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
    let head = std::process::Command::new("git")
        .current_dir(fixture.dir.path().join("repo"))
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse");
    assert!(head.status.success());
    let head = String::from_utf8(head.stdout)
        .expect("head utf8")
        .trim()
        .to_owned();

    let reviewer = supervisor
        .spawn_reviewer(ReviewSpawn {
            session_id,
            task_id: fixture.task.id,
            builder_agent,
            request: ReviewRequest {
                head,
                base: "main".to_owned(),
                builder_model: builder_model.to_owned(),
                reviewer_model: reviewer_model.to_owned(),
            },
            prompt: "review this".to_owned(),
            diff_guard,
        })
        .await
        .expect("reviewer");

    assert_eq!(reviewer.agent, expected_agent);
    let lines = fixture.log_lines();
    assert!(start_marker(
        &lines,
        &format!("--fake-agent-{expected_agent}")
    ));
    if builder_agent != expected_agent {
        assert!(!start_marker(
            &lines,
            &format!("--fake-agent-{builder_agent}")
        ));
    }
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_runs_on_the_builders_agent_when_it_can_be_confined() {
    reviewer_agent_case(AgentKind::Claude, "opus", "fable", AgentKind::Claude).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_builders_reviewer_runs_on_devin() {
    reviewer_agent_case(AgentKind::Codex, "gpt-6-luna", "swe-2", AgentKind::Devin).await;
}
