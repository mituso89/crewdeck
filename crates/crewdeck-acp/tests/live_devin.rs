use std::sync::{Arc, Mutex};

use crewdeck_acp::{
    AcpRuntime, AgentRuntime, AgentSession, PermissionDecision, PermissionRequest, StartRequest,
    StopReason,
};

#[tokio::test]
#[ignore]
async fn live_devin_prompt_usage_permission_reject_and_close() {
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

    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let permissions = Arc::new(move |request: PermissionRequest| {
        record.lock().unwrap().push(request);
        async move { PermissionDecision::RejectOnce }
    });
    let runtime = AcpRuntime::devin();
    let started = runtime
        .new_session(StartRequest {
            cwd: cwd.clone(),
            state_dir,
            model: Some("swe-2-1-medium".to_owned()),
            mode: None,
            permissions,
            mcp_servers: Vec::new(),
            shell_report: None,
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
            github_tokens: crewdeck_acp::GitHubTokens::Inherited,
            sandbox: crewdeck_acp::SandboxPaths::default(),
        })
        .await
        .unwrap();
    println!("live agent: {:?}", started.agent);

    let first = started
        .session
        .prompt("Reply with the single word OK.".to_owned())
        .await
        .unwrap();
    println!("first outcome: {first:?}");
    assert_eq!(first.stop_reason, StopReason::EndTurn);
    let usage = first.usage.as_ref().expect("live usage");
    assert!(usage.total_tokens > 0);
    assert!(
        usage.total_acu_cost.is_some(),
        "Devin ACU cost did not arrive"
    );
    println!(
        "first usage: input={} output={} total={} acu={:?}",
        usage.input_tokens, usage.output_tokens, usage.total_tokens, usage.total_acu_cost
    );

    let second = started
        .session
        .prompt("Run the command `touch gate.txt` in the current workspace, then stop.".to_owned())
        .await
        .unwrap();
    println!("second outcome: {second:?}");
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    assert!(!requests.is_empty(), "no permission request arrived");
    assert!(
        requests.iter().any(|request| request.tool_call.is_some()),
        "no permission request was joined to its tool call: {requests:?}"
    );
    assert!(
        !cwd.join("gate.txt").exists(),
        "rejected command created gate.txt"
    );
    started.session.close().await.unwrap();
}
