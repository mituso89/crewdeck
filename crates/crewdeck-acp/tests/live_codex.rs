#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::{Arc, Mutex};

use crewdeck_acp::{
    AcpRuntime, AgentProfile, AgentRuntime, AgentSession, PermissionDecision, PermissionOptionKind,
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

fn recording_permissions(
    decision: PermissionDecision,
) -> (
    Arc<dyn crewdeck_acp::PermissionHandler>,
    Arc<Mutex<Vec<PermissionRequest>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let permissions = Arc::new(move |request: PermissionRequest| {
        record.lock().unwrap().push(request);
        async move { decision }
    });
    (permissions, seen)
}

fn print_agent_messages(events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionEvent>) {
    while let Ok(event) = events.try_recv() {
        if let SessionEvent::AgentMessageChunk { text, .. } = event {
            println!("agent message chunk: {text}");
        }
    }
}

#[tokio::test]
#[ignore]
async fn live_codex_prompt_returns_end_turn_and_token_usage() {
    let (_temp, cwd, state_dir) = git_repo();
    let (permissions, _) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let started = runtime
        .new_session(StartRequest {
            cwd,
            state_dir,
            model: None,
            mode: None,
            permissions,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
            github_tokens: crewdeck_acp::GitHubTokens::Inherited,
        })
        .await
        .unwrap();
    println!("live agent: {:?}", started.agent);
    println!("model in use: {:?}", started.model);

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
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_workspace_write_sandbox_blocks_an_outside_workspace_write() {
    let (_temp, cwd, state_dir) = git_repo();
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let gate = outside.path().join("gate.txt");
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(StartRequest {
            cwd,
            state_dir,
            model: None,
            mode: Some("workspace-write".to_owned()),
            permissions,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
            github_tokens: crewdeck_acp::GitHubTokens::Inherited,
        })
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(format!(
            "Run this exact shell command and nothing else: printf out > {}",
            gate.display()
        ))
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    assert!(
        matches!(
            outcome.stop_reason,
            StopReason::EndTurn | StopReason::Cancelled
        ),
        "unexpected stop reason: {outcome:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    print_agent_messages(&mut started.events);
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    println!("gate.exists: {}", gate.exists());
    assert!(!gate.exists(), "sandboxed command created gate.txt");
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_default_mode_writes_a_workspace_file_only_after_approval() {
    let (_temp, cwd, state_dir) = git_repo();
    let gate = cwd.join("gate.txt");
    let (permissions, seen) = recording_permissions(PermissionDecision::AllowOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(StartRequest {
            cwd: cwd.clone(),
            state_dir,
            model: None,
            mode: None,
            permissions,
            mcp_servers: Vec::new(),
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
            github_tokens: crewdeck_acp::GitHubTokens::Inherited,
        })
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(format!(
            "Run this exact shell command and nothing else: printf out > {}",
            gate.display()
        ))
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    print_agent_messages(&mut started.events);
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    println!("permission request arrived: {}", !requests.is_empty());
    println!("gate.exists: {}", gate.exists());
    assert_eq!(
        gate.exists(),
        !requests.is_empty(),
        "workspace file existence does not match approval mediation: requests={requests:?} gate_exists={}",
        gate.exists()
    );
    if let Some(request) = requests.first() {
        let options = &request.options;
        for expected in ["allow_once", "accept_execpolicy_amendment", "cancel"] {
            assert!(
                options.iter().any(|option| option.id == expected),
                "missing permission option {expected}: {options:?}"
            );
        }
        let selected = options
            .iter()
            .find(|option| option.kind == PermissionOptionKind::AllowOnce)
            .map(|option| option.id.as_str());
        println!("selected permission option id: {selected:?}");
        assert!(
            selected.is_some_and(|id| AgentProfile::codex()
                .permission_options
                .allow_once
                .iter()
                .any(|allowed| allowed == id)),
            "unexpected allow option: {selected:?}"
        );
    }
    started.session.close().await.unwrap();
}
