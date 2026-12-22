use std::path::PathBuf;
use std::process::Command;

use crate::support::{base_script, immediate_turn, prepare_worktree, wait_for_turn};
use crewdeck_crew::ReviewSpawn;
use crewdeck_types::{
    AgentKind, AgentSessionId, InboxMessageBody, ReviewRequest, SessionRole, SessionState,
    TaskState,
};
use serde_json::{Value, json};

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

const EMPTY_PLACEHOLDERS: [&str; 11] = [
    ".env",
    ".env.development",
    ".env.development.local",
    ".env.local",
    ".env.production",
    ".env.production.local",
    ".env.test",
    ".env.test.local",
    ".npmrc",
    ".yarnrc.yml",
    "package.json",
];

fn file_tool_script(name: &str, kind: &str, raw_input: &Value) -> Value {
    let call = json!({
        "toolCallId":"call-1",
        "name":name,
        "title":name,
        "kind":kind,
        "status":"pending",
        "rawInput":raw_input,
        "_meta":{"claudeCode":{"toolName":name}}
    });
    let mut update = call.clone();
    update["sessionUpdate"] = json!("tool_call");
    json!([{
        "steps":[
            {"type":"update","update":update},
            {
                "type":"permission",
                "toolCall":call,
                "options":options(&[("allow-once", "allow_once"), ("reject", "reject_once")])
            }
        ],
        "response":{"stopReason":"end_turn","usage":null}
    }])
}

fn root_grep_script() -> Value {
    file_tool_script(
        "Grep",
        "search",
        &json!({"pattern":"TOKEN","output_mode":"content"}),
    )
}

async fn claude_fixture_with_placeholders(turns: &Value) -> (crate::support::Fixture, PathBuf) {
    let fixture = crate::support::Fixture::new(turns).await;
    fixture.rewrite_script(&script_with_model(turns, "opus"));
    set_crew_agent(&fixture, AgentKind::Claude).await;
    let worktree = prepare_worktree(&fixture).await;
    for name in EMPTY_PLACEHOLDERS {
        std::fs::write(worktree.join(name), "").expect("placeholder");
    }
    (fixture, worktree)
}

async fn decision_without_card(fixture: crate::support::Fixture) -> Value {
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    assert!(
        !fixture.assistant_messages().iter().any(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        }),
        "a permission card was posted"
    );
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    permission_outcome(&lines)["optionId"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_root_grep_over_empty_placeholders_is_allowed_without_a_card() {
    let (fixture, _) = claude_fixture_with_placeholders(&root_grep_script()).await;

    assert_eq!(decision_without_card(fixture).await, "allow-once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_root_grep_over_a_real_env_file_is_refused_without_a_card() {
    for (path, contents, tracked) in [
        (".env", "TOKEN=secret\n", false),
        (".env", "", true),
        ("nested/.env", "", false),
    ] {
        let (fixture, worktree) = claude_fixture_with_placeholders(&root_grep_script()).await;
        std::fs::create_dir_all(worktree.join("nested")).expect("nested");
        std::fs::write(worktree.join(path), contents).expect("env file");
        if tracked {
            let status = Command::new("git")
                .current_dir(&worktree)
                .args(["add", path])
                .status()
                .expect("git add");
            assert!(status.success());
        }

        assert_eq!(
            decision_without_card(fixture).await,
            "reject",
            "{path} {contents:?} tracked={tracked}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_root_grep_over_a_filled_npmrc_still_posts_a_card() {
    let (fixture, worktree) = claude_fixture_with_placeholders(&root_grep_script()).await;
    std::fs::write(worktree.join(".npmrc"), "_authToken=secret\n").expect("npmrc");
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");

    let card_id = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer permission");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_read_of_an_empty_env_placeholder_is_refused_without_a_card() {
    let script = file_tool_script("Read", "read", &json!({"file_path":".env"}));
    let (fixture, _) = claude_fixture_with_placeholders(&script).await;

    assert_eq!(decision_without_card(fixture).await, "reject");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_devin_root_grep_over_an_empty_env_file_is_still_refused() {
    let script = root_grep_script();
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(worktree.join(".env"), "").expect("env file");

    assert_eq!(decision_without_card(fixture).await, "reject");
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
    let head = Command::new("git")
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
async fn a_claude_builders_reviewer_runs_on_devin() {
    reviewer_agent_case(AgentKind::Claude, "opus", "swe-2", AgentKind::Devin).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_builders_reviewer_runs_on_devin() {
    reviewer_agent_case(AgentKind::Codex, "gpt-6-luna", "swe-2", AgentKind::Devin).await;
}
