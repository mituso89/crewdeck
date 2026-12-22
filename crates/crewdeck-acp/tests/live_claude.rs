#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::{Arc, Mutex};

use crewdeck_acp::{
    AcpRuntime, AgentRuntime, AgentSession, ApiKey, Credentials, PermissionDecision,
    PermissionRequest, SessionEvent, StartRequest, StopReason,
};

fn git_repo() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("repo");
    let state_dir = temp.path().join("state");
    std::fs::create_dir_all(&cwd).unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg(&cwd)
        .output()
        .unwrap();
    assert!(git.status.success(), "git init failed: {git:?}");
    (temp, cwd, state_dir)
}

fn rejecting_permissions() -> (
    Arc<dyn crewdeck_acp::PermissionHandler>,
    Arc<Mutex<Vec<PermissionRequest>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let permissions = Arc::new(move |request: PermissionRequest| {
        record.lock().unwrap().push(request);
        async move { PermissionDecision::RejectOnce }
    });
    (permissions, seen)
}

fn print_costs(events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionEvent>) {
    while let Ok(event) = events.try_recv() {
        if let SessionEvent::Usage(usage) = event
            && let Some(cost) = usage.cost
        {
            println!("usage cost: {} {}", cost.amount, cost.currency);
        }
    }
}

#[tokio::test]
#[ignore]
async fn live_claude_prompt_returns_end_turn_and_token_usage() {
    let (_temp, cwd, state_dir) = git_repo();
    let (permissions, _) = rejecting_permissions();
    let runtime = AcpRuntime::claude();
    let mut started = runtime
        .new_session(StartRequest {
            cwd,
            state_dir,
            model: None,
            mode: None,
            permissions,
            credentials: Credentials::AgentLogin,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
        })
        .await
        .unwrap();
    println!("live agent: {:?}", started.agent);

    let outcome = started
        .session
        .prompt("Reply with the single word OK.".to_owned())
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    let usage = outcome.usage.as_ref().expect("live usage");
    assert!(usage.total_tokens > 0);
    println!(
        "usage: input={} output={} total={}",
        usage.input_tokens, usage.output_tokens, usage.total_tokens
    );
    print_costs(&mut started.events);
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_claude_rejecting_permission_prevents_the_gate_file() {
    let (_temp, cwd, state_dir) = git_repo();
    let (permissions, seen) = rejecting_permissions();
    let runtime = AcpRuntime::claude();
    let started = runtime
        .new_session(StartRequest {
            cwd: cwd.clone(),
            state_dir,
            model: None,
            mode: None,
            permissions,
            credentials: Credentials::AgentLogin,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
        })
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt("Run the command `touch gate.txt` in the current workspace, then stop.".to_owned())
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    assert!(
        !cwd.join("gate.txt").exists(),
        "rejected command created gate.txt"
    );
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_claude_read_inside_the_worktree_requests_permission() {
    let (_temp, cwd, state_dir) = git_repo();
    let note = cwd.join("visible.txt");
    std::fs::write(&note, "visible\n").unwrap();
    let (permissions, seen) = rejecting_permissions();
    let runtime = AcpRuntime::claude();
    let started = runtime
        .new_session(StartRequest {
            cwd,
            state_dir,
            model: None,
            mode: None,
            permissions,
            credentials: Credentials::AgentLogin,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
        })
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(format!(
            "Use the Read tool, not a shell command, to read the file at {}, then stop.",
            note.display()
        ))
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    assert!(
        requests.iter().any(|request| request
            .tool_call
            .as_ref()
            .is_some_and(|call| call.kind == crewdeck_acp::ToolKind::Read)),
        "read inside the worktree did not request permission: {requests:?}"
    );
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_claude_fake_api_key_never_leaks() {
    let key = "sk-ant-test-fake-0000";
    let (_temp, cwd, state_dir) = git_repo();
    let (permissions, _) = rejecting_permissions();
    let runtime = AcpRuntime::claude();
    let started = runtime
        .new_session(StartRequest {
            cwd,
            state_dir,
            model: None,
            mode: None,
            permissions,
            credentials: Credentials::AnthropicApiKey(ApiKey::new(key)),
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
        })
        .await;
    match started {
        Ok(mut started) => {
            match started.session.prompt("Reply OK".to_owned()).await {
                Ok(outcome) => {
                    println!("fake key outcome: {outcome:?}");
                    assert!(!format!("{outcome:?}").contains(key));
                }
                Err(error) => {
                    println!("fake key error: {error}");
                    assert!(!format!("{error}").contains(key));
                    assert!(!format!("{error:?}").contains(key));
                }
            }
            while let Ok(event) = started.events.try_recv() {
                let serialized = serde_json::to_string(&event).unwrap();
                assert!(!serialized.contains(key), "{serialized}");
            }
            started.session.close().await.unwrap();
        }
        Err(error) => {
            println!("fake key startup error: {error}");
            assert!(!format!("{error}").contains(key));
            assert!(!format!("{error:?}").contains(key));
        }
    }
}
